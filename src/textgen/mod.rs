//! Text Completion support (llama.cpp, KoboldCpp, Ooba, TabbyAPI, vLLM, ...).
//!
//! Mirrors SillyTavern's own pipeline for `main_api = "textgenerationwebui"`:
//! context template (story string), instruct template, example dialogue,
//! stop strings and the sampler parameters from the active preset. All of it
//! is assembled as a typed `PromptConfig` from tarpi's own domain types
//! (persona, system prompt, formatting, preset and API connection).
//!
//! The implementation is split into focused modules: `template` (story string
//! handlebars), `instruct` (instruct mode, examples, guards), `classic` (the
//! classic story-string prompt and shared prompt types), `preset` (the RP
//! preset builder), `chat` (chat-completion messages) and `summary` (the
//! summarize prompt).

mod chat_format;
mod classic;
mod instruct;
mod preset;
mod summary;
mod template;

pub use self::classic::{
    build_prompt, build_prompt_owned, trim_to_end_sentence, PromptInputs, TgArgs, TgPrompt,
    POST_MESSAGES,
};
#[cfg(test)]
pub use self::summary::build_summary_prompt;
#[cfg(test)]
pub use self::summary::build_summary_prompt_with;
pub use self::summary::build_summary_prompt_with_vars;
pub use self::template::{check_template, replace_ci};

#[cfg(test)]
use self::chat_format::*;
#[cfg(test)]
use self::instruct::*;

#[cfg(test)]
use serde_json::Value;

/// A `chars_per_token` that keeps the history from being trimmed (the status
/// row counts the whole prompt with it).
pub const NO_TRIM: f32 = 1.0e6;

/// The `textgenerationwebui_settings.type` of a connection that takes chat
/// `messages` instead of one text prompt (`conn::chatcompletion`). The story
/// string becomes the system message and every message keeps its role, so
/// tarpi's instruct template is not used for it.
pub const CHAT_TYPE: &str = "chat";

/// Whether `textgenerationwebui_settings.type` is a chat-completion kind.
pub fn is_chat_type(ty: &str) -> bool {
    ty == CHAT_TYPE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat;
    use crate::note::{self, Note};
    use crate::posedit::{BOTTOM_NOTE, TOP_NOTE};
    use crate::settings::PromptConfig;
    use serde_json::json;

    fn settings(story: &str) -> Value {
        json!({
            "main_api": "textgenerationwebui",
            "max_context": 100000,
            "amount_gen": 100,
            "power_user": { "context": { "story_string": story } },
        })
    }

    #[test]
    fn guard_has_the_role_words_of_a_template_whose_tokens_are_hidden() {
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|start_header_id|>user<|end_header_id|>\n\n",
            "output_sequence": "<|start_header_id|>assistant<|end_header_id|>\n\n",
            "system_sequence": "<|start_header_id|>system<|end_header_id|>\n\n",
            "input_suffix": "<|eot_id|>",
            "output_suffix": "<|eot_id|>",
            "stop_sequence": "<|eot_id|>",
        }));
        let g = guard_markers(&ins, "Bob", "Tarpi");
        for want in [
            "\nassistant\n",
            "\nuser\n",
            "\nsystem\n",
            "\nBob:",
            "<|eot_id|>",
        ] {
            assert!(g.iter().any(|m| m == want), "missing {want:?} in {g:?}");
        }
        // Names the user or the card goes by are ordinary text.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|im_start|>Bob",
            "output_sequence": "<|im_start|>Tarpi",
        }));
        let g = guard_markers(&ins, "Bob", "Tarpi");
        assert!(
            !g.iter().any(|m| m == "\nBob\n" || m == "\nTarpi\n"),
            "{g:?}"
        );
        // Tokens with no word beside them leave nothing to catch.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "[INST] ",
            "output_sequence": "<|assistant|>",
        }));
        let g = guard_markers(&ins, "Bob", "Tarpi");
        assert!(
            !g.iter().any(|m| m.starts_with('\n') && m.ends_with('\n')),
            "{g:?}"
        );
    }

    #[test]
    fn control_residue_keeps_only_the_words() {
        assert_eq!(control_residue("<|im_start|>assistant"), "assistant");
        assert_eq!(
            control_residue("<|start_header_id|>user<|end_header_id|>"),
            "user"
        );
        assert_eq!(control_residue("[INST] "), "");
        assert_eq!(control_residue("<start_of_turn>model"), "model");
        assert_eq!(control_residue("<|broken"), "");
    }

    fn card() -> Character {
        Character {
            name: "Tarpi".into(),
            description: "A baker.".into(),
            ..Character::default()
        }
    }

    fn history() -> Vec<chat::Message> {
        vec![
            chat::user_message("Bob", "Hi"),
            chat::assistant_message("Tarpi", "Hello", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ]
    }

    fn note(text: &str, position: i64, depth: usize) -> Note {
        Note {
            text: text.into(),
            position,
            depth,
            role: 0,
            interval: 1,
        }
    }

    fn build(
        story: &str,
        note: &Note,
        persona: &str,
        persona_position: i64,
        history: &[chat::Message],
    ) -> String {
        let settings = settings(story);
        let ch = card();
        build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona,
            persona_position,
            note,
            history,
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
        })
        .prompt
    }

    fn alternating(n: usize) -> Vec<chat::Message> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    chat::user_message("Bob", &format!("m{}", i))
                } else {
                    chat::assistant_message("Tarpi", &format!("m{}", i), "m", "t", "t")
                }
            })
            .collect()
    }

    fn pages(h: &[chat::Message]) -> (String, String, usize) {
        let settings = settings("{{description}}");
        let ch = card();
        let tp = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: h,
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
        });
        (
            tp.prompt[..tp.split].to_string(),
            tp.prompt[tp.view..].to_string(),
            tp.hidden,
        )
    }

    #[test]
    fn thinking_display_setting_does_not_change_the_prompt() {
        // /formatting's Thinking blocks is display-only: hidden vs
        // expanded must produce byte-identical prompts (and messages)
        // — the setting never reaches the request.
        let base = settings("S {{description}}");
        let ch = card();
        let history = alternating(4);
        let mut hidden = base.clone();
        hidden["power_user"]["thinking_display"] = json!("hidden");
        let mut expanded = base.clone();
        expanded["power_user"]["thinking_display"] = json!("expanded");
        let build = |st: &Value| {
            build_prompt_owned(&PromptInputs {
                config: PromptConfig::from_settings(st),
                ch: ch.clone(),
                user_name: "Bob".to_string(),
                persona: "a tester".to_string(),
                persona_position: 0,
                note: Note::default(),
                history: history.clone(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: Some("be brief".to_string()),
                avatar: "Tarpi.png".to_string(),
                preset: None,
                impersonate: false,
                regex_engine: None,
                local_variables: Vec::new(),
                global_variables: Vec::new(),
                dry_run: false,
                gen_type: "normal".to_string(),
                media: std::collections::HashMap::new(),
                vision: true,
                lore_state: crate::lorebook::LoreState::default().into(),
                empty_send: false,
                tool_schema_chars: 0,
                embedding_config: None,
                semantic: None,
                semantic_memory: None,
            })
        };
        let a = build(&hidden);
        let b = build(&expanded);
        assert_eq!(
            a.prompt, b.prompt,
            "thinking_display must not change the prompt"
        );
        assert_eq!(a.messages.len(), b.messages.len());
        for (x, y) in a.messages.iter().zip(b.messages.iter()) {
            assert_eq!(
                (&x.role, &x.content, &x.name),
                (&y.role, &y.content, &y.name)
            );
        }
    }

    #[test]
    fn owned_inputs_build_identically_to_borrowed() {
        // the lane-built owned path must be byte-identical
        // to the borrowed path that ran on the UI task.
        let settings = settings("S {{description}}");
        let ch = card();
        let history = alternating(4);
        let standalone = crate::lorestore::active_books("Tarpi.png");
        let card_copied = crate::lorestore::replaces_card_book("Tarpi.png");
        let borrowed = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "a tester",
            persona_position: 0,
            note: &Note::default(),
            history: &history,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("be brief"),
            standalone: standalone.clone(),
            card_copied,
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
        });
        let owned = build_prompt_owned(&PromptInputs {
            config: PromptConfig::from_settings(&settings),
            ch: ch.clone(),
            user_name: "Bob".to_string(),
            persona: "a tester".to_string(),
            persona_position: 0,
            note: Note::default(),
            history: history.clone(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("be brief".to_string()),
            avatar: "Tarpi.png".to_string(),
            preset: None,
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal".to_string(),
            media: std::collections::HashMap::new(),
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
            embedding_config: None,
            semantic: None,
            semantic_memory: None,
        });
        assert_eq!(borrowed.prompt, owned.prompt);
        assert_eq!(borrowed.stop, owned.stop);
        assert_eq!(borrowed.messages.len(), owned.messages.len());
        for (a, b) in borrowed.messages.iter().zip(owned.messages.iter()) {
            assert_eq!(
                (&a.role, &a.content, &a.name),
                (&b.role, &b.content, &b.name)
            );
        }
    }

    #[test]
    fn the_pre_prompt_has_no_messages_and_the_post_prompt_has_them_all() {
        let (pre, post, hidden) = pages(&alternating(7));
        assert_eq!(pre, "A baker.\n");
        assert!(post.starts_with("Bob: m0\n"), "{}", post);
        assert!(post.ends_with("Bob: m6\nTarpi:"), "{}", post);
        assert_eq!(hidden, 0);
    }

    #[test]
    fn the_post_prompt_shows_only_the_latest_twenty_messages() {
        let (pre, post, hidden) = pages(&alternating(23));
        assert_eq!(pre, "A baker.\n");
        assert_eq!(hidden, 3);
        assert!(post.starts_with("Tarpi: m3\n"), "{}", post);
        assert!(!post.contains("m2\n"), "{}", post);
        assert!(
            post.ends_with("m22\nTarpi:") || post.contains("m22\n"),
            "{}",
            post
        );
    }

    #[test]
    fn no_note_adds_nothing() {
        let p = build("{{description}}", &Note::default(), "", 0, &history());
        assert!(p.starts_with("A baker.\n"));
        assert!(p.ends_with("Bob: Go on\nTarpi:"));
    }

    #[test]
    fn the_note_goes_into_the_chat_at_its_depth() {
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(
            p.contains("Tarpi: Hello\nKeep it slow.\nBob: Go on\nTarpi:"),
            "{}",
            p
        );
        let n = note("Keep it slow.", note::IN_CHAT, 0);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.ends_with("Bob: Go on\nKeep it slow.\nTarpi:"), "{}", p);
    }

    #[test]
    fn the_note_goes_before_or_after_the_story_string() {
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.starts_with("Keep it slow.\nA baker."), "{}", p);
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.starts_with("A baker.\nKeep it slow.\n"), "{}", p);
    }

    #[test]
    fn a_template_with_its_own_anchor_gets_the_note_once() {
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = build("{{description}}\n{{anchorAfter}}", &n, "", 0, &history());
        assert_eq!(p.matches("Keep it slow.").count(), 1, "{}", p);
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = build("{{anchorBefore}}\n{{description}}", &n, "", 0, &history());
        assert_eq!(p.matches("Keep it slow.").count(), 1, "{}", p);
        assert!(p.starts_with("Keep it slow.\nA baker."), "{}", p);
    }

    #[test]
    fn the_interval_counts_your_messages() {
        let mut n = note("Keep it slow.", note::IN_CHAT, 1);
        n.interval = 2;
        // Two messages of yours: due.
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.contains("Keep it slow."), "{}", p);
        // One message of yours: not due.
        let h = history();
        let p = build("{{description}}", &n, "", 0, &h[..1]);
        assert!(!p.contains("Keep it slow."), "{}", p);
        // Interval 0: never.
        n.interval = 0;
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(!p.contains("Keep it slow."), "{}", p);
    }

    #[test]
    fn the_persona_joins_the_note_above_or_below_its_text() {
        let story = "{{description}}{{#if persona}}\n{{persona}}{{/if}}";
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = build(story, &n, "Bob is tall.", TOP_NOTE, &history());
        assert!(
            p.contains("Hello\nBob is tall.\nKeep it slow.\nBob: Go on"),
            "{}",
            p
        );
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
        let p = build(story, &n, "Bob is tall.", BOTTOM_NOTE, &history());
        assert!(
            p.contains("Hello\nKeep it slow.\nBob is tall.\nBob: Go on"),
            "{}",
            p
        );
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
    }

    #[test]
    fn a_persona_in_the_note_is_sent_even_without_note_text() {
        let n = note("", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "Bob is tall.", TOP_NOTE, &history());
        assert!(p.contains("Hello\nBob is tall.\nBob: Go on"), "{}", p);
    }

    #[test]
    fn persona_after_character_follows_the_description_without_reordering_the_story() {
        let story = "{{description}}|{{personality}}|{{scenario}}|{{persona}}";
        let p = build(story, &Note::default(), "Bob is tall.", 1, &history());
        assert!(
            p.starts_with("A baker.\nBob is tall.|||"),
            "persona must land right after description: {p:?}"
        );
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{p:?}");
        // Position 0 keeps persona in its template slot at the end.
        let p = build(story, &Note::default(), "Bob is tall.", 0, &history());
        assert!(p.starts_with("A baker.|||Bob is tall."), "{p:?}");
    }

    #[test]
    fn persona_after_character_emits_when_char_description_trigger_skips() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"personaDescription","name":"Persona Description","marker":true
        }));
        // charDescription only fires on continue; current mode is normal.
        for b in v["prompts"].as_array_mut().unwrap() {
            if b["identifier"] == "charDescription" {
                b["injection_trigger"] = json!(["continue"]);
            }
        }
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"personaDescription","enabled":true}));
        let preset = preset_of(v);
        let s = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &card(),
            user_name: "Bob",
            persona: "PERSONA_FALLBACK",
            persona_position: 1,
            note: &Note::default(),
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset),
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
        });
        assert_eq!(
            p.prompt.matches("PERSONA_FALLBACK").count(),
            1,
            "persona must still appear once via personaDescription: {}",
            p.prompt
        );
        assert!(
            !p.prompt.contains("A baker."),
            "charDescription skipped by trigger"
        );
    }

    #[test]
    fn preset_persona_after_character_lands_after_char_description_only() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"personaDescription","name":"Persona Description","marker":true
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"personaDescription","enabled":true}));
        let preset = preset_of(v);
        let s = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &card(),
            user_name: "Bob",
            persona: "Bob is tall.",
            persona_position: 1,
            note: &Note::default(),
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset),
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
        });
        let idx = p.prompt.find("A baker.").expect("description");
        let after = &p.prompt[idx..];
        assert!(
            after.starts_with("A baker.\nBob is tall."),
            "persona must follow description: {:?}",
            &after[..after.len().min(80)]
        );
        assert_eq!(p.prompt.matches("Bob is tall.").count(), 1, "{}", p.prompt);
    }

    // ---- lorebook

    fn lore_prompt(entries: Value, story: &str, history: &[chat::Message]) -> String {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(
            &json!({ "character_book": { "entries": entries } }),
        );
        let settings = settings(story);
        let n = note("", note::IN_CHAT, 1);
        build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history,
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
        })
        .prompt
    }

    #[test]
    fn an_embedded_book_nobody_copied_is_used_as_it_is() {
        // The card's own book, no copy in /lore and nothing standalone: it is
        // used without any setup (only a copy that is on for the character
        // takes its place, see `card_copied`).
        let entries = json!([
            { "keys": ["dragon"], "content": "Embedded secret lore.", "position": "before_char" },
        ]);
        let story = "{{wiBefore}}|{{description}}";
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = lore_prompt(entries, story, &h);
        assert!(p.contains("Embedded secret lore.|A baker."), "{}", p);
    }

    #[test]
    fn timed_lore_state_uses_generation_triggers_and_does_not_mutate_inputs() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["x"], "content": "STICKY_LORE", "sticky": 2, "cooldown": 1 },
                { "keys": ["x"], "content": "CONTINUE_ONLY", "triggers": ["continue"] }
            ] }
        }));
        let settings = settings("{{wiBefore}}");
        let history = vec![
            chat::user_message("Bob", "x"),
            chat::assistant_message("Tarpi", "reply", "m", "t", "t"),
        ];
        let build = |gen_type: &str| {
            build_prompt_owned(&PromptInputs {
                config: PromptConfig::from_settings(&settings),
                ch: ch.clone(),
                user_name: "Bob".to_string(),
                persona: String::new(),
                persona_position: 0,
                note: Note::default(),
                history: history.clone(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                avatar: "Tarpi.png".to_string(),
                preset: None,
                impersonate: false,
                regex_engine: None,
                local_variables: Vec::new(),
                global_variables: Vec::new(),
                dry_run: true,
                gen_type: gen_type.to_string(),
                media: std::collections::HashMap::new(),
                vision: true,
                lore_state: crate::lorebook::LoreState::default(),
                empty_send: false,
                tool_schema_chars: 0,
                embedding_config: None,
                semantic: None,
                semantic_memory: None,
            })
        };
        let normal = build("normal");
        assert!(normal.prompt.contains("STICKY_LORE"));
        assert!(!normal.prompt.contains("CONTINUE_ONLY"));
        assert!(!normal.lore_state.is_empty());
        let cont = build("continue");
        assert!(cont.prompt.contains("STICKY_LORE"));
        assert!(cont.prompt.contains("CONTINUE_ONLY"));
    }

    #[test]
    fn a_lore_entry_fills_its_story_string_slot_when_its_key_is_said() {
        let entries = json!([
            { "keys": ["dragon"], "content": "Dragons hoard gold.", "position": "before_char" },
            { "keys": ["dragon"], "content": "Tarpi fears them.", "position": "after_char" },
            { "keys": ["unicorn"], "content": "Never shown." },
        ]);
        let story = "{{wiBefore}}|{{description}}|{{wiAfter}}";
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = lore_prompt(entries, story, &h);
        assert!(
            p.contains("Dragons hoard gold.|A baker.|Tarpi fears them."),
            "{}",
            p
        );
        assert!(!p.contains("Never shown."), "{}", p);
    }

    #[test]
    fn lore_stays_out_until_a_key_shows_up() {
        let entries = json!([{ "keys": ["dragon"], "content": "Dragons hoard gold." }]);
        let story = "{{wiBefore}}|{{description}}";
        let p = lore_prompt(entries, story, &history());
        assert!(!p.contains("Dragons hoard gold."), "{}", p);
    }

    #[test]
    fn a_lore_entry_at_a_depth_goes_into_the_chat() {
        let entries = json!([{ "keys": ["hello"], "content": "The oven is magic.",
            "extensions": { "position": 4, "depth": 1, "role": 0 } }]);
        let p = lore_prompt(entries, "{{description}}", &history());
        assert!(p.contains("Hello\nThe oven is magic.\nBob: Go on"), "{}", p);
    }

    #[test]
    fn lore_text_gets_its_macros_filled_in() {
        let entries =
            json!([{ "keys": [], "constant": true, "content": "{{char}} knows {{user}}." }]);
        let p = lore_prompt(entries, "{{wiBefore}}", &history());
        assert!(p.contains("Tarpi knows Bob."), "{}", p);
    }

    #[test]
    fn a_copy_of_the_card_book_is_sent_once_through_build_prompt() {
        let card_book = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Card dragons hoard gold.", "position": "before_char" }] } }))
        .unwrap();
        let copy = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Copy dragons hoard gold.", "position": "before_char" }] } }))
        .unwrap();
        let mut ch = card();
        ch.lorebook = Some(card_book);
        let settings = settings("{{wiBefore}}|{{description}}");
        let n = note("", note::IN_CHAT, 1);
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let prompt_with = |standalone: Vec<crate::lorebook::Lorebook>, card_copied: bool| {
            build_prompt(&TgArgs {
                config: &PromptConfig::from_settings(&settings),
                ch: &ch,
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &n,
                history: &h,
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone,
                card_copied,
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
            })
            .prompt
        };
        // The copy replaces the card's book: only the copy's text is sent.
        let p = prompt_with(vec![copy.clone()], true);
        assert!(p.contains("Copy dragons hoard gold."), "{}", p);
        assert!(!p.contains("Card dragons hoard gold."), "{}", p);
        // Not a copy: both books contribute, each text once.
        let p = prompt_with(vec![copy], false);
        assert_eq!(p.matches("Copy dragons hoard gold.").count(), 1, "{}", p);
        assert_eq!(p.matches("Card dragons hoard gold.").count(), 1, "{}", p);
    }

    #[test]
    fn a_repaired_copy_reaches_the_prompt_once() {
        use crate::lorestore;
        let root = std::env::temp_dir().join(format!("tarpi-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let card_json = json!({ "name": "Tarpi", "avatar": "Tarpi.png", "data": { "name": "Tarpi",
            "character_book": { "entries": [
                { "keys": ["dragon"], "content": "Copy dragons hoard gold.", "position": "before_char" }] } } });
        // A copy made by the old code: its source names the file, and it is on for Tarpi.
        let typed_card = crate::character::Card::from_raw(&card_json, "Tarpi.png");
        let mut copy = lorestore::from_card(&typed_card, "Tarpi.png", "Tarpi.png")
            .unwrap()
            .book;
        copy.id = "tarpi-copy".into();
        copy.source = "card".into();
        copy.characters = vec!["Tarpi".into()];
        lorestore::save_in(&root, &copy).unwrap();
        let books = || lorestore::list_in(&root).0;
        assert!(!lorestore::replaces_from(books().iter(), "Tarpi.png"));
        assert_eq!(
            lorestore::repair_sources_in(&root, std::slice::from_ref(&typed_card)),
            1
        );
        let after = books();
        assert!(lorestore::replaces_from(after.iter(), "Tarpi.png"));
        let mut ch = card();
        ch.avatar = "Tarpi.png".into();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(
            &json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Card dragons hoard gold.", "position": "before_char" }] } }),
        );
        let settings = settings("{{wiBefore}}|{{description}}");
        let n = note("", note::IN_CHAT, 1);
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon")];
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history: &h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: lorestore::active_from(after.iter(), "Tarpi.png"),
            card_copied: lorestore::replaces_from(after.iter(), "Tarpi.png"),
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
        })
        .prompt;
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(p.matches("Copy dragons hoard gold.").count(), 1, "{}", p);
        assert!(!p.contains("Card dragons hoard gold."), "{}", p);
    }

    // ---- chat completions

    fn chat_settings(story: &str) -> Value {
        let mut s = settings(story);
        s["textgenerationwebui_settings"] = json!({ "type": "chat" });
        s
    }

    fn chat_prompt(settings: &Value, ch: &Character, h: &[chat::Message], note: &Note) -> TgPrompt {
        chat_prompt_with(settings, ch, h, note, false)
    }

    fn chat_prompt_with(
        settings: &Value,
        ch: &Character,
        h: &[chat::Message],
        note: &Note,
        empty_send: bool,
    ) -> TgPrompt {
        build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(settings),
            ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note,
            history: h,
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
            empty_send,
            tool_schema_chars: 0,
        })
    }

    fn roles(p: &TgPrompt) -> Vec<(&str, &str)> {
        p.messages
            .iter()
            .map(|m| (m.role.as_str(), m.content.as_str()))
            .collect()
    }

    #[test]
    fn a_chat_request_is_messages_with_roles() {
        let s = chat_settings("{{description}}");
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("user", "Go on"),
            ]
        );
        // `/prompt` shows the same messages with their roles.
        assert!(p.prompt.starts_with("[system]\nA baker."), "{}", p.prompt);
        assert!(!p.prompt.contains("Tarpi:"), "{}", p.prompt);
    }

    #[test]
    fn the_instruct_template_is_not_used_in_a_chat_request() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["instruct"] = json!({
            "enabled": true,
            "input_sequence": "<|im_start|>user\n",
            "output_sequence": "<|im_start|>assistant\n",
            "stop_sequence": "<|im_end|>",
        });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert!(!p.messages.iter().any(|m| m.content.contains("<|im_start|")));
        assert!(p.stop.iter().all(|x| x != "<|im_end|>"), "{:?}", p.stop);
    }

    #[test]
    fn the_system_prompt_is_the_first_system_message() {
        let mut s = chat_settings("{{#if system}}{{system}}\n{{/if}}{{description}}");
        s["power_user"]["sysprompt"] = json!({ "enabled": true, "content": "Stay in character." });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert_eq!(p.messages[0].role, "system");
        assert_eq!(p.messages[0].content, "Stay in character.\nA baker.");
    }

    #[test]
    fn lore_entries_keep_their_place_in_a_chat_request() {
        let entries = json!([
            { "keys": ["dragon"], "content": "Dragons hoard gold.", "position": "before_char" },
            { "keys": ["hello"], "content": "The oven is magic.",
              "extensions": { "position": 4, "depth": 1, "role": 0 } },
        ]);
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(
            &json!({ "character_book": { "entries": entries } }),
        );
        let s = chat_settings("{{wiBefore}}|{{description}}");
        let h: Vec<chat::Message> = vec![
            chat::user_message("Bob", "Tell me about the dragon"),
            chat::assistant_message("Tarpi", "Hello", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ];
        let p = chat_prompt(&s, &ch, &h, &Note::default());
        assert_eq!(p.messages[0].content, "Dragons hoard gold.|A baker.");
        // A lore entry at depth 1 is a system message before the last one.
        assert_eq!(
            roles(&p),
            vec![
                ("system", "Dragons hoard gold.|A baker."),
                ("user", "Tell me about the dragon"),
                ("assistant", "Hello"),
                ("system", "The oven is magic."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn the_authors_note_is_a_system_message_at_its_depth() {
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("system", "Keep it slow."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn the_note_before_or_after_the_prompt_joins_the_system_message() {
        let n = note("Keep it slow.", note::BEFORE_PROMPT, 4);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(p.messages[0].content, "Keep it slow.\nA baker.");
        let n = note("Keep it slow.", note::IN_PROMPT, 4);
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &history(), &n);
        assert_eq!(p.messages[0].content, "A baker.\nKeep it slow.");
    }

    #[test]
    fn example_dialogue_becomes_turns() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &ch,
            &history(),
            &Note::default(),
        );
        let got: Vec<(&str, Option<&str>, &str)> = p
            .messages
            .iter()
            .map(|m| (m.role.as_str(), m.name.as_deref(), m.content.as_str()))
            .collect();
        assert_eq!(
            &got[..5],
            &[
                ("system", None, "A baker."),
                ("system", None, "[Example Chat]"),
                ("system", Some("example_user"), "Hi"),
                ("system", Some("example_assistant"), "Hello there"),
                ("user", None, "Hi"),
            ]
        );
    }

    #[test]
    fn a_continued_reply_is_assistant_turn_then_continue_instruction() {
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi")];
        let ch = card();
        let settings = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &h,
            chars_per_token: 3.2,
            continue_text: Some("Hello there."),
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
        });
        // ST sends the continued message as an assistant turn followed by a
        // system continue-nudge control message.
        let n = p.messages.len();
        assert_eq!(p.messages[n - 2].role, "assistant");
        assert_eq!(p.messages[n - 2].content, "Hello there.");
        assert_eq!(p.messages[n - 1].role, "system");
        assert!(
            p.messages[n - 1].content.contains("without repeating"),
            "{}",
            p.messages[n - 1].content
        );
    }

    #[test]
    fn a_nudge_is_the_last_system_message() {
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi")];
        let ch = card();
        let settings = chat_settings("{{description}}");
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: Some("make it funny"),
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
        });
        assert_eq!(p.messages.last().unwrap().role, "system");
        assert!(p.messages.last().unwrap().content.contains("make it funny"));
    }

    #[test]
    fn a_long_chat_drops_its_oldest_messages_first() {
        let mut s = chat_settings("{{description}}");
        s["max_context"] = json!(300);
        s["amount_gen"] = json!(250);
        let h = alternating(40);
        let p = chat_prompt(&s, &card(), &h, &Note::default());
        assert!(p.messages.len() < h.len() + 2, "{}", p.messages.len());
        assert_eq!(p.messages[0].role, "system");
        // Previewing a chat ending on the character's reply adds no cue.
        assert_eq!(p.messages.last().unwrap().content, "m39");
        // An actual empty send appends the cue after the newest kept reply.
        let sent = chat_prompt_with(&s, &card(), &h, &Note::default(), true);
        let n = sent.messages.len();
        assert_eq!(
            sent.messages[n - 1].content,
            crate::preset::DEFAULT_SEND_IF_EMPTY
        );
        assert_eq!(sent.messages[n - 2].content, "m39");
    }

    #[test]
    fn a_chat_request_is_not_guarded_by_the_instruct_templates_markers() {
        // The server writes its own template; tarpi's configured one (for a
        // text backend) must not cut a chat reply for containing its words.
        let mut s = chat_settings("{{description}}");
        s["power_user"]["instruct"] = json!({
            "enabled": true,
            "input_sequence": "<|start_header_id|>user<|end_header_id|>\n\n",
            "output_sequence": "<|start_header_id|>assistant<|end_header_id|>\n\n",
        });
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        assert!(
            !p.guard.iter().any(|g| g == "\nassistant\n"),
            "{:?}",
            p.guard
        );
        assert!(
            !p.guard.iter().any(|g| g.contains("start_header_id")),
            "{:?}",
            p.guard
        );
        // The user's own name line still is guarded.
        assert!(p.guard.iter().any(|g| g == "\nBob:"), "{:?}", p.guard);
    }

    #[test]
    fn a_speaker_who_is_neither_side_keeps_their_name() {
        let h: Vec<chat::Message> = vec![
            chat::assistant_message("The Narrator", "Once upon a time.", "m", "t", "t"),
            chat::user_message("Bob", "Go on"),
        ];
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &Note::default(),
        );
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("assistant", "Once upon a time."),
                ("user", "Go on"),
            ]
        );
        // A force_avatar/send-as turn gets the ST DEFAULT name prefix.
        let m = {
            let mut m = chat::assistant_message("The Narrator", "Once upon a time.", "m", "t", "t");
            m["force_avatar"] = json!(true);
            m
        };
        let h: Vec<chat::Message> = vec![m, chat::user_message("Bob", "Go on")];
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &Note::default(),
        );
        assert_eq!(
            roles(&p)[1],
            ("assistant", "The Narrator: Once upon a time.")
        );
    }

    #[test]
    fn lines_before_the_first_example_turn_are_not_a_speakers_words() {
        let mut ch = card();
        ch.mes_example =
            "<START>\n*The bakery opens at dawn.*\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &ch,
            &history(),
            &Note::default(),
        );
        let got: Vec<(&str, Option<&str>, &str)> = p
            .messages
            .iter()
            .map(|m| (m.role.as_str(), m.name.as_deref(), m.content.as_str()))
            .collect();
        assert_eq!(
            &got[..4],
            &[
                ("system", None, "A baker."),
                ("system", None, "[Example Chat]"),
                (
                    "system",
                    Some("example_user"),
                    "*The bakery opens at dawn.*\n Hi"
                ),
                ("system", Some("example_assistant"), "Hello there"),
            ]
        );
    }

    #[test]
    fn mes_examples_raw_also_counts_as_examples_in_the_story() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        // Only the raw form is placed: the examples travel inside the system
        // message and must not be sent again as turns.
        let p = chat_prompt(
            &chat_settings("{{mesExamplesRaw}}"),
            &ch,
            &history(),
            &Note::default(),
        );
        assert!(
            p.messages[0].content.contains("Bob: Hi"),
            "{}",
            p.messages[0].content
        );
        // Examples traveled in the story string only (no example turns were added).
        assert!(!p.messages.iter().any(|m| m.name.is_some()));
        assert_eq!(roles(&p).iter().filter(|(r, _)| *r == "user").count(), 2);
    }

    #[test]
    fn the_word_mes_examples_in_prose_does_not_swallow_the_examples() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(
            &chat_settings("About the mesExamples field.\n{{description}}"),
            &ch,
            &history(),
            &Note::default(),
        );
        // The example dialogue is sent as ST system example messages...
        assert!(
            p.messages.iter().any(|m| m.role == "system"
                && m.name.as_deref() == Some("example_assistant")
                && m.content == "Hello there"),
            "{:?}",
            roles(&p)
        );
        // ...and only the prose mention is in the system message.
        assert!(p.messages[0]
            .content
            .starts_with("About the mesExamples field."));
        assert!(
            !p.messages[0].content.contains("Hello there"),
            "{}",
            p.messages[0].content
        );
    }

    #[test]
    fn trimming_drops_whole_example_blocks_not_half_an_exchange() {
        let hmsg = |role: &'static str, mes: &str| HMsg {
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
        };
        // Sizes (content + role + 4): each ST example block (heading +
        // example_user + example_assistant) is 53 chars, the history message
        // 13. A budget of 21 * 3.2 = 67.2 fits the first block plus history
        // (68) and not both blocks (123).
        let raw_examples =
            "<START>\nBob: one\nTarpi: reply-one\n<START>\nBob: two\nTarpi: reply-two";
        let (msgs, _) = build_chat_messages(
            "",
            raw_examples,
            false,
            &[hmsg("user", "Go on")],
            "Bob",
            "Tarpi",
            false,
            false,
            "",
            22,
            3.2,
            0,
        );
        let got: Vec<(&str, Option<&str>, &str)> = msgs
            .iter()
            .map(|m| (m.role.as_str(), m.name.as_deref(), m.content.as_str()))
            .collect();
        // ST example shape (system + names) and history after it.
        assert!(got.contains(&("system", None, "[Example Chat]")), "{got:?}");
        assert!(
            got.contains(&("system", Some("example_user"), "one")),
            "{got:?}"
        );
        assert!(
            got.contains(&("system", Some("example_assistant"), "reply-one")),
            "{got:?}"
        );
        assert_eq!(
            got.last().copied(),
            Some(("user", None, "Go on")),
            "{got:?}"
        );
        // With this tiny budget the pinned-off example blocks are trimmed
        // first, leaving the history intact.
        assert!(!got.iter().any(|(_, _, c)| *c == "two"), "{got:?}");
    }

    #[test]
    fn long_history_trimming_keeps_the_newest_suffix() {
        // Regression for the O(n^2) trimming loop: with a small context
        // and a long history the build must still finish promptly and
        // keep exactly the newest suffix that fits.
        let mut s = settings("{{description}}");
        s["max_context"] = json!(300);
        let preset = preset_of(mini_voyage());
        let ch = card();
        let mut h: Vec<chat::Message> = Vec::new();
        for i in 0..1500 {
            if i % 2 == 0 {
                h.push(chat::user_message("Bob", &format!("message-{i}")));
            } else {
                h.push(chat::assistant_message(
                    "Tarpi",
                    &format!("message-{i}"),
                    "m",
                    "t",
                    "t",
                ));
            }
        }
        let t0 = std::time::Instant::now();
        let p = preset_build(&s, &ch, &h, &preset, None);
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "trimming a 1500-message history took {:?}",
            t0.elapsed()
        );
        assert!(p.prompt.contains("message-1499"), "newest message kept");
        assert!(!p.prompt.contains("message-0\n"), "oldest message trimmed");
        assert!(
            p.hidden > 0,
            "some history was trimmed (hidden={})",
            p.hidden
        );
    }

    #[test]
    fn a_story_string_positioned_in_the_chat_is_one_message_there() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"]["story_string_position"] = json!(1);
        s["power_user"]["context"]["story_string_depth"] = json!(1);
        s["power_user"]["context"]["story_string_role"] = json!(0);
        let p = chat_prompt(&s, &card(), &history(), &Note::default());
        // Not a leading system message, not duplicated: one system message
        // at its depth, before the last message.
        assert_eq!(
            roles(&p),
            vec![
                ("user", "Hi"),
                ("assistant", "Hello"),
                ("system", "A baker."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn summary_quiet_mode_includes_only_quiet_triggered_preset_blocks() {
        let v = json!({
            "prompts": [
                {"identifier":"main","name":"Main","role":"system","content":"","marker":true},
                {"identifier":"quiet-rule","name":"Quiet rule","role":"system","content":"QUIET_SUMMARY_RULE {{user}}","marker":false,"injection_trigger":["quiet"]},
                {"identifier":"normal-rule","name":"Normal rule","role":"system","content":"NORMAL_ONLY_RULE","marker":false,"injection_trigger":["normal"]}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"main","enabled":true},
                {"identifier":"quiet-rule","enabled":true},
                {"identifier":"normal-rule","enabled":true}
            ]}]
        });
        let preset = crate::preset::Preset::from_value(&v, "Q");
        let ch = Character {
            name: "Tarpi".into(),
            ..Character::default()
        };
        let s = chat_settings("{{description}}");
        let p = build_summary_prompt_with(
            &PromptConfig::from_settings(&s),
            "Bob",
            "Tarpi",
            "Digest this chat.",
            Some(&preset),
            Some(&ch),
            "A tester",
        );
        let got = roles(&p);
        assert_eq!(got[0], ("system", "QUIET_SUMMARY_RULE Bob"), "{got:?}");
        assert_eq!(got[1], ("user", "Digest this chat."), "{got:?}");
        assert!(!got.iter().any(|(_, c)| c.contains("NORMAL_ONLY_RULE")));
        // Persisted preset variables seed quiet-block macros too.
        let mut v2 = v.clone();
        v2["prompts"][1]["content"] = json!("QUIET_X={{getvar::x}}/{{$g}}");
        let p2 = build_summary_prompt_with_vars(
            &PromptConfig::from_settings(&s),
            "Bob",
            "Tarpi",
            "Digest this chat.",
            Some(&crate::preset::Preset::from_value(&v2, "Q")),
            Some(&ch),
            "A tester",
            &[("x".into(), "42".into())],
            &[("g".into(), "G".into())],
        );
        assert_eq!(
            roles(&p2)[0],
            ("system", "QUIET_X=42/G"),
            "{:?}",
            roles(&p2)
        );
        // Card field macros in quiet blocks resolve and card comments are cut.
        let mut ch2 = ch.clone();
        ch2.description = "A baker. // hidden".into();
        let mut v3 = v;
        v3["prompts"][1]["content"] = json!("DESC={{description}}");
        let p3 = build_summary_prompt_with(
            &PromptConfig::from_settings(&s),
            "Bob",
            "Tarpi",
            "Digest this chat.",
            Some(&crate::preset::Preset::from_value(&v3, "Q")),
            Some(&ch2),
            "A tester",
        );
        assert_eq!(
            roles(&p3)[0],
            ("system", "DESC=A baker."),
            "{:?}",
            roles(&p3)
        );
        // Without a quiet-triggered block the summary stays a single user turn.
        let plain = build_summary_prompt(
            &PromptConfig::from_settings(&s),
            "Bob",
            "Tarpi",
            "Digest this chat.",
        );
        assert_eq!(roles(&plain), vec![("user", "Digest this chat.")]);
    }

    #[test]
    fn a_summary_for_a_chat_connection_is_one_user_message() {
        let s = chat_settings("{{description}}");
        let p = build_summary_prompt(
            &PromptConfig::from_settings(&s),
            "Bob",
            "Tarpi",
            "Digest this chat.",
        );
        assert_eq!(roles(&p), vec![("user", "Digest this chat.")]);
        assert_eq!(p.prompt, "Digest this chat.");
        assert!(p.stop.is_empty(), "{:?}", p.stop);
    }

    #[test]
    fn the_prompt_window_shows_the_system_prompt_separately() {
        let p = chat_prompt(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &Note::default(),
        );
        assert_eq!(p.prompt[..p.split].trim_end(), "[system]\nA baker.");
        assert_eq!(p.hidden, 0);
        assert!(p.prompt[p.view..].starts_with("[user]\nHi"), "{}", p.prompt);
    }

    // ---- RP presets

    fn preset_of(v: Value) -> crate::preset::Preset {
        crate::preset::Preset::from_value(&v, "T")
    }

    fn preset_build(
        settings: &Value,
        ch: &Character,
        h: &[chat::Message],
        preset: &crate::preset::Preset,
        continue_text: Option<&str>,
    ) -> TgPrompt {
        preset_build_with(settings, ch, h, preset, continue_text, false)
    }

    fn preset_build_with(
        settings: &Value,
        ch: &Character,
        h: &[chat::Message],
        preset: &crate::preset::Preset,
        continue_text: Option<&str>,
        empty_send: bool,
    ) -> TgPrompt {
        build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(settings),
            ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: h,
            chars_per_token: 3.2,
            continue_text,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(preset),
            impersonate: false,
            regex_engine: None,
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            dry_run: false,
            gen_type: "normal",
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send,
            tool_schema_chars: 0,
        })
    }

    fn mini_voyage() -> Value {
        json!({
            "scenario_format": "<scenario>\n{{scenario}}\n</scenario>",
            "wi_format": "<lorebook>\n{0}\n</lorebook>",
            "prompts": [
                {"identifier":"vars","name":"Variables","role":"system","content":"{{ .setting_scene = 0 }}{{ .setting_adult = 0 }}","marker":false},
                {"identifier":"opt-scene","name":"Option scene","role":"system","content":"{{ .setting_scene = 1 }}","marker":false},
                {"identifier":"rule-scene","name":"Scene rule","role":"system","content":"{{ if .setting_scene }}RULE_SCENE{{ /if }}","marker":false},
                {"identifier":"rule-adult","name":"Adult rule","role":"system","content":"{{ if .setting_adult }}RULE_ADULT{{ /if }}","marker":false},
                {"identifier":"main","name":"Main Prompt","role":"system","content":"","system_prompt":true,"marker":true},
                {"identifier":"charDescription","name":"Char Description","marker":true},
                {"identifier":"scenario","name":"Scenario","marker":true},
                {"identifier":"worldInfoBefore","name":"World Info (before)","marker":true},
                {"identifier":"chatHistory","name":"Chat History","marker":true},
                {"identifier":"jailbreak","name":"Post-History Instructions","role":"system","content":"POST_RULE","system_prompt":true,"marker":true},
                {"identifier":"recall","name":"Rules recall","role":"system","content":"RECALL_RULE","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"vars","enabled":true},
                {"identifier":"opt-scene","enabled":true},
                {"identifier":"rule-scene","enabled":true},
                {"identifier":"rule-adult","enabled":true},
                {"identifier":"main","enabled":true},
                {"identifier":"worldInfoBefore","enabled":true},
                {"identifier":"charDescription","enabled":true},
                {"identifier":"scenario","enabled":true},
                {"identifier":"chatHistory","enabled":true},
                {"identifier":"jailbreak","enabled":true},
                {"identifier":"recall","enabled":true}
            ]}]
        })
    }

    #[test]
    fn preset_text_path_order_macros_and_fallbacks() {
        let mut s = settings("{{description}}");
        s["power_user"]["sysprompt"] =
            json!({"enabled": true, "content": "SYS_MAIN", "post_history": "SYS_POST"});
        let mut ch = card();
        ch.scenario = "A castle.".into();
        ch.system_prompt = "CARD_MAIN".into();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE_TEXT", "position": "before_char"}]}
        }));
        let preset = preset_of(mini_voyage());
        let p = preset_build(&s, &ch, &history(), &preset, None);
        let t = &p.prompt;
        let at = |needle: &str| {
            t.find(needle)
                .unwrap_or_else(|| panic!("missing {needle} in {t}"))
        };
        // Conditional taken/dropped, no macro residue anywhere.
        assert!(!t.contains("RULE_ADULT"), "{t}");
        assert!(!t.contains("{{"), "{t}");
        // Non-none presets do not fall back to power_user.sysprompt; the
        // card's system prompt overrides main (prefer_character_prompt).
        assert!(!t.contains("SYS_MAIN"), "{t}");
        assert!(
            at("CARD_MAIN") < at("<lorebook>\nLORE_TEXT\n</lorebook>"),
            "{t}"
        );
        assert!(at("LORE_TEXT") < at("A baker."), "{t}");
        assert!(
            at("A baker.") < at("<scenario>\nA castle.\n</scenario>"),
            "{t}"
        );
        assert!(at("A castle.") < at("[Start a new Chat]"), "{t}");
        assert!(at("[Start a new Chat]") < at("Bob: Hi"), "{t}");
        assert!(at("Bob: Go on") < at("POST_RULE"), "{t}");
        assert!(at("POST_RULE") < at("RECALL_RULE"), "{t}");
        assert!(
            t.trim_end().ends_with("RECALL_RULE\nTarpi:"),
            "the reply cue must not be glued to the last line: {t}"
        );
        assert!(p.warn.is_none(), "{:?}", p.warn);
    }

    #[test]
    fn preset_chat_path_roles_and_names_modes() {
        let s = chat_settings("{{description}}");
        let preset = preset_of(mini_voyage());
        let p = preset_build(&s, &card(), &history(), &preset, None);
        let r = roles(&p);
        // Separate system messages (no squash), then the history turns.
        assert_eq!(r[0], ("system", "RULE_SCENE"));
        assert!(r.iter().any(|(role, c)| *role == "user" && *c == "Hi"));
        assert!(r
            .iter()
            .any(|(role, c)| *role == "assistant" && *c == "Hello"));
        let last = r.last().unwrap();
        assert_eq!(*last, ("system", "RECALL_RULE"));

        // names_behavior 2 prefixes every turn; 1 sets the name field.
        let mut nb2 = mini_voyage();
        nb2["names_behavior"] = json!(2);
        let p2 = preset_build(&s, &card(), &history(), &preset_of(nb2), None);
        assert!(
            roles(&p2).iter().any(|(_, c)| *c == "Bob: Hi"),
            "{:?}",
            roles(&p2)
        );
        let mut nb1 = mini_voyage();
        nb1["names_behavior"] = json!(1);
        let p1 = preset_build(&s, &card(), &history(), &preset_of(nb1), None);
        let named = p1.messages.iter().find(|m| m.content == "Hi").unwrap();
        assert_eq!(named.name.as_deref(), Some("Bob"));
    }

    #[test]
    fn preset_squash_merges_consecutive_system_blocks() {
        let s = chat_settings("{{description}}");
        let mut v = mini_voyage();
        v["squash_system_messages"] = json!(true);
        let p = preset_build(&s, &card(), &history(), &preset_of(v), None);
        let systems: Vec<&str> = roles(&p)
            .iter()
            .filter(|(r, _)| *r == "system")
            .map(|(_, c)| *c)
            .collect();
        // Consecutive system blocks merge; the history between the pre- and
        // post-history blocks keeps them as two groups; new_chat_prompt is
        // exempt from squashing (ST excludes newMainChat).
        assert_eq!(systems.len(), 3, "{systems:?}");
        assert!(
            systems[0].contains("RULE_SCENE") && systems[0].contains("A baker."),
            "{systems:?}"
        );
        assert_eq!(systems[1], "[Start a new Chat]");
        assert!(
            systems[2].contains("POST_RULE") && systems[2].contains("RECALL_RULE"),
            "{systems:?}"
        );
    }

    #[test]
    fn preset_per_character_order_selects_matching_character_group() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"char-order","name":"Char order","role":"system",
            "content":"CHARACTER_ORDER_MARKER","marker":false
        }));
        v["prompt_order"].as_array_mut().unwrap().push(json!({
            "character_id": 7,
            "order": [
                {"identifier":"char-order","enabled":true},
                {"identifier":"main","enabled":true},
                {"identifier":"charDescription","enabled":true},
                {"identifier":"chatHistory","enabled":true}
            ]
        }));
        let preset = preset_of(v);
        let h = vec![chat::user_message("Bob", "Hi")];
        let s = settings("{{description}}");
        let mut ch = card();
        ch.character_id = Some(7);
        let p = preset_build(&s, &ch, &h, &preset, None);
        assert!(p.prompt.contains("CHARACTER_ORDER_MARKER"), "{}", p.prompt);
        assert!(!p.prompt.contains("POST_RULE"), "{}", p.prompt);
        ch.character_id = Some(8);
        let p = preset_build(&s, &ch, &h, &preset, None);
        assert!(!p.prompt.contains("CHARACTER_ORDER_MARKER"), "{}", p.prompt);
        assert!(p.prompt.contains("POST_RULE"), "{}", p.prompt);
    }

    #[test]
    fn preset_depth_block_and_trigger_skip() {
        let s = settings("{{description}}");
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"deep","name":"Deep","role":"system",
            "content":"DEPTH_ONE","marker":false,
            "injection_position":1,"injection_depth":1,"injection_order":100,"injection_trigger":[]
        }));
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"trig","name":"Triggered","role":"system",
            "content":"TRIGGERED_TEXT","marker":false,
            "injection_position":0,"injection_trigger":["first"]
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"deep","enabled":true}));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"trig","enabled":true}));
        let p = preset_build(&s, &card(), &history(), &preset_of(v), None);
        assert!(
            p.prompt.contains("Hello\nDEPTH_ONE\nBob: Go on"),
            "{}",
            p.prompt
        );
        assert!(!p.prompt.contains("TRIGGERED_TEXT"), "{}", p.prompt);
    }

    #[test]
    fn preset_budget_keeps_static_blocks_and_warns() {
        let mut s = settings("{{description}}");
        s["max_context"] = json!(300);
        s["amount_gen"] = json!(250);
        let mut v = mini_voyage();
        // A long static rule that alone busts the tiny budget.
        v["prompts"][2]["content"] = json!(format!(
            "{{{{ if .setting_scene }}}}RULE_SCENE {}",
            "x".repeat(200)
        ));
        let preset = preset_of(v);
        let p = preset_build(&s, &card(), &alternating(10), &preset, None);
        assert!(p.prompt.contains("RULE_SCENE"), "{}", p.prompt);
        // ST can drop the history entirely when mandatory prompts already
        // exceed the budget; tarpi warns and still sends.
        assert!(!p.prompt.contains("m9"), "{}", p.prompt);
        assert!(p.warn.is_some(), "expected a budget warning");
    }

    #[test]
    fn preset_continue_nudge_prefill_modes() {
        let mut v = mini_voyage();
        v["continue_nudge_prompt"] = json!("[Continue it.]");
        let s = settings("{{description}}");
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi")];
        let p = preset_build(&s, &card(), &h, &preset_of(v.clone()), Some("Hello there."));
        assert!(p.prompt.contains("[Continue it.]"), "{}", p.prompt);
        assert!(
            p.prompt.trim_end().ends_with("Hello there."),
            "{}",
            p.prompt
        );
        // Prefill on: no nudge text.
        v["continue_prefill"] = json!(true);
        let p2 = preset_build(&s, &card(), &h, &preset_of(v), Some("Hello there."));
        assert!(!p2.prompt.contains("[Continue it.]"), "{}", p2.prompt);
        // Chat path without prefill: the partial is an assistant turn and
        // the preset's nudge is the final user message asking for its
        // continuation (hosted gateways drop a trailing assistant prefill).
        let cs = chat_settings("{{description}}");
        let mut v2 = mini_voyage();
        v2["continue_nudge_prompt"] = json!("[Continue it.]");
        let pc = preset_build(&cs, &card(), &h, &preset_of(v2), Some("Hello there."));
        let r = roles(&pc);
        assert_eq!(r[r.len() - 2], ("assistant", "Hello there."));
        assert_eq!(r[r.len() - 1], ("system", "[Continue it.]"));
        // Chat path with prefill on: native trailing assistant turn, no nudge.
        let mut v3 = mini_voyage();
        v3["continue_nudge_prompt"] = json!("[Continue it.]");
        v3["continue_prefill"] = json!(true);
        let pc = preset_build(&cs, &card(), &h, &preset_of(v3), Some("Hello there."));
        let r = roles(&pc);
        assert_eq!(r[r.len() - 1], ("assistant", "Hello there."));
        assert!(!r.iter().any(|(_, c)| *c == "[Continue it.]"));
    }

    #[test]
    fn preset_new_chat_and_send_if_empty() {
        let s = settings("{{description}}");
        let mut v = mini_voyage();
        v["new_chat_prompt"] = json!("[Start a new Chat]");
        v["send_if_empty"] = json!("IF_EMPTY_TEXT");
        let preset = preset_of(v);
        // Empty history → the new-chat marker is sent.
        let p = preset_build(&s, &card(), &[], &preset, None);
        assert!(p.prompt.contains("[Start a new Chat]"), "{}", p.prompt);
        // History ending with the character only gets send_if_empty when the
        // user actually sent an empty input; `/prompt` preview does not.
        let h: Vec<chat::Message> = vec![chat::assistant_message("Tarpi", "Hello!", "m", "t", "t")];
        let preview = preset_build(&s, &card(), &h, &preset, None);
        assert!(
            !preview.prompt.contains("IF_EMPTY_TEXT"),
            "{}",
            preview.prompt
        );
        let p2 = preset_build_with(&s, &card(), &h, &preset, None, true);
        assert!(p2.prompt.contains("IF_EMPTY_TEXT"), "{}", p2.prompt);
        // History ending with the user → not sent.
        let p3 = preset_build(&s, &card(), &history(), &preset, None);
        assert!(!p3.prompt.contains("IF_EMPTY_TEXT"), "{}", p3.prompt);
        // Chat completion with a blank send_if_empty falls back to a user cue
        // instead of ending the request on the character's assistant turn.
        let cs = chat_settings("{{description}}");
        let mut blank = mini_voyage();
        blank["send_if_empty"] = json!("");
        let h_char: Vec<chat::Message> =
            vec![chat::assistant_message("Tarpi", "Hello!", "m", "t", "t")];
        let pc_preview = preset_build(&cs, &card(), &h_char, &preset_of(blank.clone()), None);
        assert!(!roles(&pc_preview)
            .iter()
            .any(|(_, c)| *c == crate::preset::DEFAULT_SEND_IF_EMPTY));
        let pc = preset_build_with(&cs, &card(), &h_char, &preset_of(blank), None, true);
        let r = roles(&pc);
        let cue = r
            .iter()
            .position(|&(role, content)| {
                role == "user" && content == crate::preset::DEFAULT_SEND_IF_EMPTY
            })
            .expect("empty-send continuation cue");
        let hello = r
            .iter()
            .position(|&(role, content)| role == "assistant" && content == "Hello!")
            .expect("character history turn");
        assert!(hello < cue, "cue must follow the character turn: {r:?}");
        assert!(
            r[cue + 1..].iter().all(|&(role, _)| role == "system"),
            "only the preset's post-history system blocks follow: {r:?}"
        );
        // Text completion with the same blank setting keeps the old shape (no
        // extra message appended after the character turn).
        let pt = preset_build_with(&s, &card(), &h_char, &preset_of(mini_voyage()), None, true);
        assert!(!pt.prompt.contains(crate::preset::DEFAULT_SEND_IF_EMPTY));
    }

    #[test]
    fn a_classic_chat_empty_send_gets_a_user_continuation_cue() {
        let s = chat_settings("{{description}}");
        let ch = card();
        let h = vec![chat::assistant_message("Tarpi", "Hello!", "m", "t", "t")];
        // A `/prompt` preview (not an empty send) with history ending on the
        // character does not pretend the user sent an empty message.
        let preview = chat_prompt(&s, &ch, &h, &Note::default());
        assert!(!roles(&preview)
            .iter()
            .any(|(_, c)| *c == crate::preset::DEFAULT_SEND_IF_EMPTY));
        // An actual empty send gets the synthetic continuation cue last.
        let p = chat_prompt_with(&s, &ch, &h, &Note::default(), true);
        let r = roles(&p);
        assert_eq!(
            r[r.len() - 1],
            ("user", crate::preset::DEFAULT_SEND_IF_EMPTY)
        );
        // A normal chat ending on the user's message is unchanged, and `/continue`
        // still uses its own assistant-prefill + nudge shape.
        let normal = chat_prompt(&s, &ch, &history(), &Note::default());
        assert_eq!(roles(&normal).last(), Some(&("user", "Go on")));
        let cont = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &[chat::user_message("Bob", "Hi")],
            chars_per_token: 3.2,
            continue_text: Some("Hello there."),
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
        });
        assert!(!roles(&cont)
            .iter()
            .any(|(_, c)| *c == crate::preset::DEFAULT_SEND_IF_EMPTY));
    }

    #[test]
    fn empty_send_cue_does_not_shift_classic_depth_injections() {
        let s = chat_settings("{{description}}");
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["sister"], "content": "Luna is the younger sister.",
                  "extensions": { "position": 4, "depth": 1, "role": 2 } },
            ] }
        }));
        let h = vec![
            chat::user_message("Bob", "sister"),
            chat::assistant_message("Tarpi", "Who?", "m", "t", "t"),
        ];
        let preview = chat_prompt(&s, &ch, &h, &Note::default());
        assert_eq!(
            roles(&preview),
            vec![
                ("system", "A baker."),
                ("user", "sister"),
                ("assistant", "Luna is the younger sister."),
                ("assistant", "Who?"),
            ]
        );
        let sent = chat_prompt_with(&s, &ch, &h, &Note::default(), true);
        assert_eq!(
            roles(&sent),
            vec![
                ("system", "A baker."),
                ("user", "sister"),
                ("assistant", "Luna is the younger sister."),
                ("assistant", "Who?"),
                ("user", crate::preset::DEFAULT_SEND_IF_EMPTY),
            ]
        );
    }

    #[test]
    fn empty_send_cue_does_not_shift_preset_depth_injections() {
        let cs = chat_settings("{{description}}");
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": { "entries": [
                { "keys": ["sister"], "content": "Luna is the younger sister.",
                  "extensions": { "position": 4, "depth": 1, "role": 2 } },
            ] }
        }));
        let h = vec![
            chat::user_message("Bob", "sister"),
            chat::assistant_message("Tarpi", "Who?", "m", "t", "t"),
        ];
        let preview = preset_build(&cs, &ch, &h, &preset_of(mini_voyage()), None);
        let r = roles(&preview);
        let luna = r
            .iter()
            .position(|(_, c)| *c == "Luna is the younger sister.")
            .expect("depth lore present");
        let who = r.iter().position(|(_, c)| *c == "Who?").expect("reply");
        assert!(luna < who, "depth 1 stays before newest real turn: {r:?}");
        assert!(!r
            .iter()
            .any(|(_, c)| *c == crate::preset::DEFAULT_SEND_IF_EMPTY));
        let sent = preset_build_with(&cs, &ch, &h, &preset_of(mini_voyage()), None, true);
        let r = roles(&sent);
        let luna = r
            .iter()
            .position(|(_, c)| *c == "Luna is the younger sister.")
            .expect("depth lore present");
        let who = r.iter().position(|(_, c)| *c == "Who?").expect("reply");
        let cue = r
            .iter()
            .position(|(_, c)| *c == crate::preset::DEFAULT_SEND_IF_EMPTY)
            .expect("empty-send cue");
        assert!(
            luna < who && who < cue,
            "lore stays put and cue is last: {r:?}"
        );
    }

    #[test]
    fn preset_impersonate_ends_with_user_cue() {
        let mut v = mini_voyage();
        v["impersonation_prompt"] = json!("[Write as {{user}}.]");
        let preset = preset_of(v);
        let build = |settings: &Value| {
            build_prompt(&TgArgs {
                config: &PromptConfig::from_settings(settings),
                ch: &card(),
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: &history(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone: Vec::new(),
                card_copied: false,
                preset: Some(&preset),
                impersonate: true,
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
            })
        };
        // Plain text path: impersonation segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(p.prompt.contains("[Write as Bob.]"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        assert!(!p.prompt.trim_end().ends_with("Tarpi:"), "{}", p.prompt);
        // Chat path: final message is a system impersonation control prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap(), &("system", "[Write as Bob.]"));
        assert!(!r.iter().any(|(_, c)| c.ends_with("Tarpi:")));
    }

    #[test]
    fn preset_assistant_prefill_chat_and_text() {
        let mut v = mini_voyage();
        v["assistant_prefill"] = json!("PREFILLED_START");
        let preset = preset_of(v);
        // Chat on a non-Claude endpoint: ST sends no prefill field/message.
        let pc = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert!(!roles(&pc).iter().any(|(_, c)| *c == "PREFILLED_START"));
        assert!(pc.extra_fields.is_empty(), "{:?}", pc.extra_fields);
        // Claude-like chat: separate request field `assistant_prefill`.
        let mut cs2 = chat_settings("{{description}}");
        cs2["textgenerationwebui_settings"]["server_urls"] =
            json!({"chat": "https://anthropic.example"});
        let pcl = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&cs2),
            ch: &card(),
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset),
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
        });
        assert!(!roles(&pcl).iter().any(|(_, c)| *c == "PREFILLED_START"));
        assert!(
            pcl.extra_fields
                .iter()
                .any(|(k, v)| k == "assistant_prefill" && v == &json!("PREFILLED_START")),
            "{:?}",
            pcl.extra_fields
        );
        // Text: appended right after the cue.
        let p = preset_build(
            &settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert!(
            p.prompt.trim_end().ends_with("PREFILLED_START"),
            "{}",
            p.prompt
        );
        // Continuing: no prefill (the continued text is the prefill).
        let pc2 = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            Some("Hello there."),
        );
        assert!(!roles(&pc2).iter().any(|(_, c)| *c == "PREFILLED_START"));
    }

    #[test]
    fn impersonate_without_preset_uses_the_default_prompt() {
        let build = |settings: &Value| {
            build_prompt(&TgArgs {
                config: &PromptConfig::from_settings(settings),
                ch: &card(),
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: &history(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone: Vec::new(),
                card_copied: false,
                preset: None,
                impersonate: true,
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
            })
        };
        // Text path: default prompt segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(p.prompt.contains("point of view of Bob"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        // Chat path: final user message is the default prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap().0, "user");
        assert!(r.last().unwrap().1.contains("point of view of Bob"));

        // merged: preset_impersonate_with_empty_prompt_uses_the_default

        // mini_voyage carries no impersonation_prompt: the default applies.
        let preset = preset_of(mini_voyage());
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&settings("{{description}}")),
            ch: &card(),
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset),
            impersonate: true,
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
        });
        assert!(p.prompt.contains("point of view of Bob"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
    }

    #[test]
    fn preset_reasoning_never_enters_the_prompt_history() {
        // A stored reply's reasoning is display-only: build_prompt reads
        // `mes`, never `extra.reasoning`.
        let mut s = settings("{{description}}");
        let preset = preset_of(mini_voyage());
        let mut greeted = chat::assistant_message("Tarpi", "Hello!", "m", "t", "t");
        chat::set_reasoning(&mut greeted, Some("SECRET_THOUGHT"));
        let h: Vec<chat::Message> = vec![greeted, chat::user_message("Bob", "Hi")];
        for st in [&s, &chat_settings("{{description}}")] {
            let p = preset_build(st, &card(), &h, &preset, None);
            assert!(!p.prompt.contains("SECRET_THOUGHT"), "{}", p.prompt);
            assert!(!p
                .messages
                .iter()
                .any(|m| m.content.contains("SECRET_THOUGHT")));
        }
        let _ = &mut s;
    }

    #[test]
    fn preset_prompt_regex_transforms_history_not_display_scripts() {
        let mut v = mini_voyage();
        v["extensions"] = json!({"regex_scripts": [
            {"id":"p1","scriptName":"prompt","findRegex":"/Hi/g","replaceString":"Hey","placement":[1],"disabled":false,"markdownOnly":false,"promptOnly":true},
            {"id":"d1","scriptName":"display","findRegex":"/Hello/g","replaceString":"Howdy","placement":[2],"disabled":false,"markdownOnly":true,"promptOnly":false}
        ]});
        let preset = preset_of(v);
        let p = preset_build(
            &settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        // Prompt-side script ran on the user's message…
        assert!(p.prompt.contains("Bob: Hey"), "{}", p.prompt);
        // …the display script did not touch the prompt text.
        assert!(p.prompt.contains("Tarpi: Hello"), "{}", p.prompt);
        assert!(!p.prompt.contains("Howdy"), "{}", p.prompt);
    }

    #[test]
    fn preset_empty_main_falls_back_to_card_system_prompt() {
        // D1: the card fills an empty main (Voyage's own expectation). The
        // app always writes an enabled sysprompt (possibly empty) into the
        // settings, so mirror that here.
        let mut s = settings("{{description}}");
        s["power_user"]["sysprompt"] = json!({"enabled": true, "content": "", "post_history": ""});
        let mut ch = card();
        ch.system_prompt = "CARD_MAIN_RULE".into();
        let p = preset_build(&s, &ch, &history(), &preset_of(mini_voyage()), None);
        assert!(p.prompt.contains("CARD_MAIN_RULE"), "{}", p.prompt);
    }

    #[allow(clippy::too_many_arguments)]
    fn preset_build_ex(
        settings: &Value,
        ch: &Character,
        h: &[chat::Message],
        preset: &crate::preset::Preset,
        continue_text: Option<&str>,
        impersonate: bool,
        nudge: Option<&str>,
        local_variables: Vec<(String, String)>,
        global_variables: Vec<(String, String)>,
        chars_per_token: f32,
        dry_run: bool,
    ) -> TgPrompt {
        build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(settings),
            ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &Note::default(),
            history: h,
            chars_per_token,
            continue_text,
            nudge,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(preset),
            impersonate,
            regex_engine: None,
            local_variables,
            global_variables,
            dry_run,
            gen_type: if continue_text.is_some() {
                "continue"
            } else if impersonate {
                "impersonate"
            } else {
                "normal"
            },
            media: None,
            vision: true,
            lore_state: crate::lorebook::LoreState::default().into(),
            empty_send: false,
            tool_schema_chars: 0,
        })
    }

    #[test]
    fn preset_new_chat_always_and_disabled_history_omits_history() {
        let mut v = mini_voyage();
        v["new_chat_prompt"] = json!("[Start a new Chat]");
        let preset = preset_of(v.clone());
        // Non-empty history: new-chat prompt still at the start of history.
        let p = preset_build(
            &settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert!(
            p.prompt.contains("[Start a new Chat]\nBob: Hi"),
            "{}",
            p.prompt
        );
        let pc = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert!(roles(&pc)
            .iter()
            .any(|(r, c)| *r == "system" && *c == "[Start a new Chat]"));
        // Disabled chatHistory: no history, no new-chat prompt.
        let mut disabled = v.clone();
        for e in disabled["prompt_order"][0]["order"].as_array_mut().unwrap() {
            if e["identifier"] == "chatHistory" {
                e["enabled"] = json!(false);
            }
        }
        let pd = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset_of(disabled),
            None,
        );
        assert!(
            !roles(&pd).iter().any(|(r, c)| *r == "user" && *c == "Hi"),
            "{:?}",
            roles(&pd)
        );
        assert!(!pd.prompt.contains("[Start a new Chat]"), "{}", pd.prompt);
    }

    #[test]
    fn preset_chat_examples_use_st_system_shape_and_ignore_example_separator() {
        let mut v = mini_voyage();
        v["new_example_chat_prompt"] = json!("EXHEAD");
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"dialogueExamples","name":"Examples","role":"system","system_prompt":true,"marker":true
        }));
        let order = v["prompt_order"][0]["order"].as_array_mut().unwrap();
        let chat_pos = order
            .iter()
            .position(|e| e["identifier"] == "chatHistory")
            .unwrap();
        order.insert(
            chat_pos,
            json!({"identifier":"dialogueExamples","enabled":true}),
        );
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: ExampleQ\n{{char}}: ExampleA\n<START>\n{{user}}: SecondQ\n{{char}}: SecondA".into();
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"]["example_separator"] = json!("SEP");
        let p = preset_build(&s, &ch, &[], &preset_of(v.clone()), None);
        let heads = p
            .messages
            .iter()
            .filter(|m| m.role == "system" && m.content == "EXHEAD")
            .count();
        assert_eq!(heads, 2, "{:?}", roles(&p));
        let exq = p
            .messages
            .iter()
            .find(|m| m.content == "ExampleQ")
            .expect("example user msg");
        assert_eq!(exq.role, "system");
        assert_eq!(exq.name.as_deref(), Some("example_user"));
        let exa = p
            .messages
            .iter()
            .find(|m| m.content == "ExampleA")
            .expect("example assistant msg");
        assert_eq!(exa.role, "system");
        assert_eq!(exa.name.as_deref(), Some("example_assistant"));
        assert!(
            !p.messages.iter().any(|m| m.content.contains("SEP")),
            "{:?}",
            roles(&p)
        );
        // Empty new_example_chat_prompt: no heading, and still no legacy separator.
        v["new_example_chat_prompt"] = json!("");
        let p = preset_build(&s, &ch, &[], &preset_of(v), None);
        assert!(!p
            .messages
            .iter()
            .any(|m| m.content == "SEP" || m.content == "EXHEAD"));
        assert!(p.messages.iter().any(|m| m.content == "ExampleQ"));
    }

    fn tiny_preset() -> Value {
        json!({
            "new_chat_prompt": "NC",
            "new_example_chat_prompt": "EH",
            "prompts": [
                {"identifier":"main","name":"Main","role":"system","content":"M","system_prompt":true},
                {"identifier":"dialogueExamples","name":"Ex","role":"system","system_prompt":true,"marker":true},
                {"identifier":"chatHistory","name":"Hist","role":"system","system_prompt":true,"marker":true}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"main","enabled":true},
                {"identifier":"dialogueExamples","enabled":true},
                {"identifier":"chatHistory","enabled":true}
            ]}]
        })
    }

    fn simple_ch() -> Character {
        Character {
            name: "Tarpi".into(),
            mes_example: "<START>\n{{user}}: Q\n{{char}}: A".into(),
            ..Default::default()
        }
    }

    #[test]
    fn preset_pin_examples_budget_priority_matches_st() {
        let h = vec![
            chat::user_message("Bob", "aaaaaaaaaaaaaaa"),
            chat::user_message("Bob", "bbbbbbbbbbbbbbb"),
        ];
        let make = |pin: bool| {
            let mut s = chat_settings("{{description}}");
            s["max_context"] = json!(356);
            s["amount_gen"] = json!(256);
            s["power_user"]["pin_examples"] = json!(pin);
            s
        };
        let preset = preset_of(tiny_preset());
        // Budget 100 chars (ctp 1.0): fixed 23 + history 46 + example 34 = 103.
        // pin off: history added first (both) and the example doesn't fit.
        let p = preset_build_ex(
            &make(false),
            &simple_ch(),
            &h,
            &preset,
            None,
            false,
            None,
            vec![],
            vec![],
            1.0,
            false,
        );
        let cs: Vec<&str> = p.messages.iter().map(|m| m.content.as_str()).collect();
        assert!(
            cs.contains(&"aaaaaaaaaaaaaaa") && cs.contains(&"bbbbbbbbbbbbbbb"),
            "{cs:?}"
        );
        assert!(!cs.contains(&"Q"), "example should not fit: {cs:?}");
        // pin on: example added first, then the newest history suffix fits.
        let p = preset_build_ex(
            &make(true),
            &simple_ch(),
            &h,
            &preset,
            None,
            false,
            None,
            vec![],
            vec![],
            1.0,
            false,
        );
        let cs: Vec<&str> = p.messages.iter().map(|m| m.content.as_str()).collect();
        assert!(
            cs.contains(&"Q") && cs.contains(&"A"),
            "example kept: {cs:?}"
        );
        assert!(
            !cs.contains(&"aaaaaaaaaaaaaaa"),
            "oldest history dropped: {cs:?}"
        );
        assert!(
            cs.contains(&"bbbbbbbbbbbbbbb"),
            "newest history kept: {cs:?}"
        );
    }

    #[test]
    fn preset_marker_role_and_absolute_depth_are_applied() {
        let mut v = mini_voyage();
        for b in v["prompts"].as_array_mut().unwrap() {
            if b["identifier"] == "charDescription" {
                b["role"] = json!("assistant");
                b["injection_position"] = json!(1);
                b["injection_depth"] = json!(1);
            }
        }
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset_of(v),
            None,
        );
        let r = roles(&p);
        let pos = r
            .iter()
            .position(|(role, c)| *role == "assistant" && *c == "A baker.")
            .expect("injected as assistant");
        let hist_go = r.iter().position(|(_, c)| *c == "Go on").expect("history");
        assert!(
            pos < hist_go,
            "depth-1 injection lands before newest: {r:?}"
        );
        assert!(
            !r.iter()
                .any(|(role, c)| *role == "system" && *c == "A baker."),
            "{r:?}"
        );
    }

    #[test]
    fn preset_card_overrides_and_original_macro() {
        let mut v = mini_voyage();
        for b in v["prompts"].as_array_mut().unwrap() {
            if b["identifier"] == "main" {
                b["content"] = json!("PRESET {{user}}");
            }
            if b["identifier"] == "jailbreak" {
                b["content"] = json!("JB_PRESET");
            }
        }
        let mut ch = card();
        ch.system_prompt = "CARD({{original}})".into();
        ch.post_history_instructions = "JB_CARD({{original}})".into();
        let s = chat_settings("{{description}}");
        let p = preset_build(&s, &ch, &history(), &preset_of(v.clone()), None);
        let r = roles(&p);
        assert!(
            r.iter()
                .any(|(role, c)| *role == "system" && *c == "CARD(PRESET Bob)"),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|(role, c)| *role == "system" && *c == "JB_CARD(JB_PRESET)"),
            "{r:?}"
        );
        // forbid_overrides keeps the preset text.
        let mut forbidden = v.clone();
        for b in forbidden["prompts"].as_array_mut().unwrap() {
            if b["identifier"] == "main" {
                b["forbid_overrides"] = json!(true);
            }
        }
        let p = preset_build(&s, &ch, &history(), &preset_of(forbidden), None);
        assert!(roles(&p).iter().any(|(_, c)| *c == "PRESET Bob"));
        // prefer_character_prompt off keeps the preset text.
        let mut s2 = s.clone();
        s2["power_user"]["prefer_character_prompt"] = json!(false);
        let p = preset_build(&s2, &ch, &history(), &preset_of(v), None);
        assert!(roles(&p).iter().any(|(_, c)| *c == "PRESET Bob"));
        assert!(!roles(&p).iter().any(|(_, c)| c.starts_with("CARD(")));
    }

    #[test]
    fn preset_depth_injection_order_groups_and_extension_prompt() {
        let mut v = mini_voyage();
        let base = v["prompts"].as_array_mut().unwrap().len();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"deep_high","name":"High","role":"system","content":"HIGH","marker":false,
            "injection_position":1,"injection_depth":1,"injection_order":200,"injection_trigger":[]
        }));
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"deep_low","name":"Low","role":"system","content":"LOW","marker":false,
            "injection_position":1,"injection_depth":1,"injection_order":100,"injection_trigger":[]
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"deep_high","enabled":true}));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"deep_low","enabled":true}));
        let _ = base;
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset_of(v),
            None,
        );
        let r = roles(&p);
        assert!(
            r.iter().any(|(role, c)| *role == "system" && *c == "HIGH"),
            "{r:?}"
        );
        assert!(
            r.iter().any(|(role, c)| *role == "system" && *c == "LOW"),
            "{r:?}"
        );
        // HIGH and LOW are separate messages (different injection_order).
        let high_pos = r.iter().position(|(_, c)| *c == "HIGH").unwrap();
        let low_pos = r.iter().position(|(_, c)| *c == "LOW").unwrap();
        let hello_pos = r.iter().position(|(_, c)| *c == "Hello").unwrap();
        let go_pos = r.iter().position(|(_, c)| *c == "Go on").unwrap();
        assert!(hello_pos < high_pos && hello_pos < low_pos, "{r:?}");
        assert!(high_pos < go_pos && low_pos < go_pos, "{r:?}");
        assert_ne!(high_pos, low_pos);
    }

    #[test]
    fn preset_note_extension_joins_order_100_group() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"deep_low","name":"Low","role":"system","content":"LOW","marker":false,
            "injection_position":1,"injection_depth":1,"injection_order":100,"injection_trigger":[]
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"deep_low","enabled":true}));
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"] = json!({});
        let n = Note {
            text: "NOTE".into(),
            position: note::IN_CHAT,
            depth: 1,
            role: 0,
            interval: 1,
        };
        // Build via TgArgs with this note.
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &card(),
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset_of(v)),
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
        });
        let r = roles(&p);
        assert!(
            r.iter()
                .any(|(role, c)| *role == "system" && *c == "LOW\nNOTE"),
            "{r:?}"
        );
    }

    #[test]
    fn preset_depth_is_capped() {
        let v = json!({
            "prompts": [{
                "identifier":"deep","name":"Deep","role":"system","content":"X","marker":false,
                "injection_position":1,"injection_depth":999999,"injection_order":100
            }],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"deep","enabled":true},
                {"identifier":"chatHistory","enabled":true}
            ]}]
        });
        let p = preset_of(v);
        assert_eq!(
            p.block("deep").unwrap().injection_depth,
            crate::preset::MAX_INJECTION_DEPTH as i64
        );
        let t0 = std::time::Instant::now();
        let out = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &p,
            None,
        );
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(roles(&out).iter().filter(|(_, c)| *c == "X").count(), 1);
    }

    #[test]
    fn preset_continue_postfix_and_prefill_modes_match_st() {
        let mut v = mini_voyage();
        v["continue_nudge_prompt"] = json!("[NUDGE]");
        v["continue_postfix"] = json!("ZZ");
        v["assistant_prefill"] = json!("PRE");
        v["assistant_impersonation"] = json!("AIMP");
        v["impersonation_prompt"] = json!("[Write as Bob.]");
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi")];
        // Chat continue (non-claude): postfix is NOT appended to content, nudge
        // is a system message.
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v.clone()),
            Some("Hello"),
        );
        let r = roles(&p);
        assert_eq!(r[r.len() - 2], ("assistant", "Hello"));
        assert_eq!(r[r.len() - 1], ("system", "[NUDGE]"));
        assert!(!p.messages.iter().any(|m| m.content.contains("HelloZZ")));
        // Claude + continue_prefill: assistant_prefill is prepended with a
        // blank line, no nudge, no separate request field.
        let mut cs = chat_settings("{{description}}");
        cs["textgenerationwebui_settings"]["server_urls"] =
            json!({"chat": "https://anthropic.example"});
        let mut v2 = v.clone();
        v2["continue_prefill"] = json!(true);
        let p = preset_build(&cs, &card(), &h, &preset_of(v2), Some("Hello"));
        assert_eq!(roles(&p).last().unwrap(), &("assistant", "PRE\n\nHello"));
        assert!(!roles(&p).iter().any(|(_, c)| *c == "[NUDGE]"));
        assert!(!p.extra_fields.iter().any(|(k, _)| k == "assistant_prefill"));
        // Claude impersonation: assistant_impersonation becomes the
        // assistant_prefill request field; impersonation prompt stays system.
        let p = preset_build_ex(
            &cs,
            &card(),
            &h,
            &preset_of(v),
            None,
            true,
            None,
            vec![],
            vec![],
            3.2,
            false,
        );
        assert_eq!(roles(&p).last().unwrap(), &("system", "[Write as Bob.]"));
        assert!(
            p.extra_fields
                .iter()
                .any(|(k, val)| k == "assistant_prefill" && val == &json!("AIMP")),
            "{:?}",
            p.extra_fields
        );
    }

    #[test]
    fn preset_squash_respects_dry_run_and_exclusions() {
        let mut v = mini_voyage();
        v["squash_system_messages"] = json!(true);
        let cs = chat_settings("{{description}}");
        let live = preset_build(&cs, &card(), &history(), &preset_of(v.clone()), None);
        let dry = preset_build_ex(
            &cs,
            &card(),
            &history(),
            &preset_of(v),
            None,
            false,
            None,
            vec![],
            vec![],
            3.2,
            true,
        );
        assert!(
            roles(&dry).iter().filter(|(r, _)| *r == "system").count()
                > roles(&live).iter().filter(|(r, _)| *r == "system").count()
        );
        // new-chat prompt remains a separate system message in the live run.
        assert!(roles(&live)
            .iter()
            .any(|(r, c)| *r == "system" && *c == "[Start a new Chat]"));
    }

    #[test]
    fn preset_names_behavior_only_history_sanitized_all_speakers() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"fixeduser","name":"FixedUser","role":"user","content":"FIXED","marker":false
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .insert(4, json!({"identifier":"fixeduser","enabled":true}));
        v["names_behavior"] = json!(2);
        let mut h = vec![
            chat::user_message("Bob", "Hi"),
            chat::assistant_message("Tarpi", "Hello", "m", "t", "t"),
        ];
        h[1]["name"] = json!("Mary Jane");
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v.clone()),
            None,
        );
        assert!(
            roles(&p)
                .iter()
                .any(|(role, c)| *role == "user" && *c == "FIXED"),
            "fixed block not prefixed: {:?}",
            roles(&p)
        );
        assert!(
            roles(&p).iter().any(|(_, c)| *c == "Mary Jane: Hello"),
            "{:?}",
            roles(&p)
        );
        // COMPLETION mode: name field on every history speaker, sanitized.
        v["names_behavior"] = json!(1);
        let long = format!("{}{}", "A", "b".repeat(80));
        let mut h2 = vec![
            chat::user_message("Bob", "Hi"),
            chat::assistant_message("Tarpi", "Hello", "m", "t", "t"),
        ];
        h2[0]["name"] = json!("Mary Jane");
        h2[1]["name"] = json!(long);
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h2,
            &preset_of(v.clone()),
            None,
        );
        let fixed = p.messages.iter().find(|m| m.content == "FIXED").unwrap();
        assert!(
            fixed.name.is_none(),
            "fixed block must not get a name: {:?}",
            fixed
        );
        let hi = p.messages.iter().find(|m| m.content == "Hi").unwrap();
        assert_eq!(hi.name.as_deref(), Some("Mary_Jane"));
        let hello = p.messages.iter().find(|m| m.content == "Hello").unwrap();
        let nm = hello.name.as_deref().unwrap();
        assert_eq!(nm.len(), 64);
        assert!(nm.starts_with("Ab"));
        // Non-ASCII/astral characters count as UTF-16 code units like ST.
        let h4 = vec![{
            let mut m = chat::assistant_message("Tarpi", "Emoji", "m", "t", "t");
            m["name"] = json!("A😀B");
            m
        }];
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h4,
            &preset_of(v.clone()),
            None,
        );
        let emoji = p.messages.iter().find(|m| m.content == "Emoji").unwrap();
        assert_eq!(emoji.name.as_deref(), Some("A__B"));
        // NONE (-1): no names/prefix at all, even third-party history.
        v["names_behavior"] = json!(-1);
        let h3 = vec![chat::assistant_message(
            "The Narrator",
            "Once",
            "m",
            "t",
            "t",
        )];
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h3,
            &preset_of(v),
            None,
        );
        let once = p.messages.iter().find(|m| m.content == "Once").unwrap();
        assert!(once.name.is_none());
    }

    #[test]
    fn preset_message_and_block_whitespace_is_preserved() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"ws","name":"WS","role":"system","content":"BLOCK  \n\n","marker":false
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"ws","enabled":true}));
        let h = vec![chat::user_message("Bob", "Hi  \n")];
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v),
            None,
        );
        assert!(
            p.messages.iter().any(|m| m.content == "BLOCK  \n\n"),
            "{:?}",
            roles(&p)
        );
        assert!(
            p.messages.iter().any(|m| m.content == "Hi  \n"),
            "{:?}",
            roles(&p)
        );
    }

    #[test]
    fn preset_world_info_format_matches_string_format() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE", "position": "before_char"}]}
        }));
        let mut v = mini_voyage();
        v["wi_format"] = json!("{0}::{0}");
        let p = preset_build(
            &settings("{{description}}"),
            &ch,
            &history(),
            &preset_of(v.clone()),
            None,
        );
        assert!(p.prompt.contains("LORE::LORE"), "{}", p.prompt);
        v["wi_format"] = json!("HEADER_ONLY");
        let p = preset_build(
            &settings("{{description}}"),
            &ch,
            &history(),
            &preset_of(v),
            None,
        );
        assert!(p.prompt.contains("HEADER_ONLY"), "{}", p.prompt);
        assert!(!p.prompt.contains("LORE"), "{}", p.prompt);
    }

    #[test]
    fn preset_author_note_placement_before_and_disabled_main() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE", "position": "before_char"}]}
        }));
        let mut v = mini_voyage();
        // Put worldInfoBefore before main so the BEFORE_PROMPT note lands
        // after World Info and immediately before main (ST injectToMain).
        {
            let order = v["prompt_order"][0]["order"].as_array_mut().unwrap();
            let wi = order
                .iter()
                .position(|e| e["identifier"] == "worldInfoBefore")
                .unwrap();
            let entry = order.remove(wi);
            let main = order
                .iter()
                .position(|e| e["identifier"] == "main")
                .unwrap();
            order.insert(main, entry);
        }
        // BEFORE_PROMPT: after world-info-before, before main.
        let s = settings("{{description}}");
        let n = Note {
            text: "NOTE".into(),
            position: note::BEFORE_PROMPT,
            depth: 4,
            role: 0,
            interval: 1,
        };
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset_of(v.clone())),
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
        });
        let t = &p.prompt;
        let at = |x: &str| t.find(x).unwrap_or_else(|| panic!("missing {x}: {t}"));
        assert!(
            at("RULE_SCENE") < at("LORE") && at("LORE") < at("NOTE") && at("NOTE") < at("A baker."),
            "{t}"
        );
        // IN_PROMPT with main disabled: note still relative to main's slot.
        let mut v2 = mini_voyage();
        {
            let order = v2["prompt_order"][0]["order"].as_array_mut().unwrap();
            let wi = order
                .iter()
                .position(|e| e["identifier"] == "worldInfoBefore")
                .unwrap();
            let entry = order.remove(wi);
            let main = order
                .iter()
                .position(|e| e["identifier"] == "main")
                .unwrap();
            order.insert(main, entry);
        }
        for b in v2["prompts"].as_array_mut().unwrap() {
            if b["identifier"] == "main" {
                b["content"] = json!("MAIN_TEXT");
            }
        }
        for e in v2["prompt_order"][0]["order"].as_array_mut().unwrap() {
            if e["identifier"] == "main" {
                e["enabled"] = json!(false);
            }
        }
        let mut s2 = settings("{{description}}");
        s2["power_user"]["prefer_character_prompt"] = json!(false);
        let n2 = Note {
            text: "NOTE".into(),
            position: note::IN_PROMPT,
            depth: 4,
            role: 0,
            interval: 1,
        };
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s2),
            ch: &ch,
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n2,
            history: &history(),
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset_of(v2)),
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
        });
        let t = &p.prompt;
        let at = |x: &str| t.find(x).unwrap_or_else(|| panic!("missing {x}: {t}"));
        assert!(!t.contains("MAIN_TEXT"));
        assert!(
            at("LORE") < at("NOTE") && at("NOTE") < at("A baker."),
            "{t}"
        );
    }

    #[test]
    fn preset_block_triggers_cover_all_generation_types() {
        let mut v = mini_voyage();
        let mut order = v["prompt_order"][0]["order"].as_array().unwrap().clone();
        for t in crate::preset::INJECTION_TRIGGERS {
            let id = format!("trig-{t}");
            v["prompts"].as_array_mut().unwrap().push(json!({
                "identifier": id,
                "name": format!("Trigger {t}"),
                "role": "system",
                "content": format!("TRIG_{}", t.to_uppercase()),
                "marker": false,
                "injection_trigger": [t],
            }));
            order.push(json!({"identifier": id, "enabled": true}));
        }
        v["prompt_order"][0]["order"] = json!(order);
        let preset = preset_of(v);
        let settings = chat_settings("{{description}}");
        let build = |gen_type: &str| {
            build_prompt(&TgArgs {
                config: &PromptConfig::from_settings(&settings),
                ch: &card(),
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: &history(),
                chars_per_token: 3.2,
                continue_text: None,
                nudge: None,
                standalone: Vec::new(),
                card_copied: false,
                preset: Some(&preset),
                impersonate: false,
                regex_engine: None,
                local_variables: Vec::new(),
                global_variables: Vec::new(),
                dry_run: false,
                gen_type,
                media: None,
                vision: true,
                lore_state: crate::lorebook::LoreState::default().into(),
                empty_send: false,
                tool_schema_chars: 0,
            })
            .prompt
        };
        for gen_type in crate::preset::INJECTION_TRIGGERS {
            let p = build(gen_type);
            for other in crate::preset::INJECTION_TRIGGERS {
                let marker = format!("TRIG_{}", other.to_uppercase());
                assert_eq!(
                    p.contains(&marker),
                    gen_type == other,
                    "{gen_type} prompt should {} contain {marker}: {p}",
                    if gen_type == other { "" } else { "not" }
                );
            }
        }
    }

    #[test]
    fn preset_media_inlining_turns_data_images_into_attachments() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let uri = format!("data:image/png;base64,{}", crate::base64::encode(png));
        let h = vec![
            chat::user_message("Bob", &format!("look ![dot]({uri})")),
            chat::assistant_message("Tarpi", "I see it.", "m", "t", "t"),
        ];
        let mut v = mini_voyage();
        v["media_inlining"] = json!(true);
        v["request_images"] = json!(false);
        let preset = preset_of(v.clone());
        let p = preset_build_with(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset,
            None,
            false,
        );
        let msg = p
            .messages
            .iter()
            .find(|m| m.role == "user")
            .expect("user message");
        assert_eq!(msg.attachments.len(), 1, "data URI attached");
        assert_eq!(msg.attachments[0].mime, "image/png");
        assert!(msg.content.contains("[image: dot]"), "{}", msg.content);
        assert!(p.prompt.contains("[image: dot]"), "{}", p.prompt);
        // media_inlining off leaves the markdown untouched and attaches nothing.
        v["media_inlining"] = json!(false);
        let off = preset_build_with(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v),
            None,
            false,
        );
        let msg = off.messages.iter().find(|m| m.role == "user").unwrap();
        assert!(msg.attachments.is_empty());
        assert!(msg.content.starts_with("look ![dot]("), "{}", msg.content);
    }

    #[test]
    fn local_images_inline_only_from_user_history_not_card_text() {
        let dir = std::env::temp_dir().join(format!("tarpi-media-user-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pic.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let src = path.to_string_lossy().to_string();
        let mut ch = card();
        ch.description = format!("card ![secret]({src})");
        let h = vec![
            chat::user_message("Bob", &format!("look ![mine]({src})")),
            chat::assistant_message("Tarpi", "seen", "m", "t", "t"),
        ];
        let preset = preset_of(mini_voyage());
        let p = preset_build_with(
            &chat_settings("{{description}}"),
            &ch,
            &h,
            &preset,
            None,
            false,
        );
        let user = p.messages.iter().find(|m| m.role == "user").unwrap();
        assert_eq!(user.attachments.len(), 1, "user local image attaches");
        assert!(user.content.contains("[image: mine]"), "{}", user.content);
        let system = p
            .messages
            .iter()
            .find(|m| m.content.contains("card ![secret]"))
            .expect("card text message");
        assert!(system.attachments.is_empty(), "card local path stays text");
        assert!(p
            .warn
            .as_deref()
            .unwrap_or("")
            .contains("only inlined from user chat messages"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_unknown_macros_are_stripped_and_triggers_filter() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"unknown","name":"Unknown","role":"system","content":"A {{bogus}} B {{user}}","marker":false
        }));
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"cont","name":"Continue only","role":"system","content":"CONT_ONLY","marker":false,
            "injection_trigger":["continue"]
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"unknown","enabled":true}));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"cont","enabled":true}));
        let preset = preset_of(v);
        let p = preset_build(
            &settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert!(p.prompt.contains("A  B Bob"), "{}", p.prompt);
        assert!(!p.prompt.contains("{{"), "{}", p.prompt);
        assert!(!p.prompt.contains("CONT_ONLY"), "{}", p.prompt);
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi")];
        let pc = preset_build(
            &settings("{{description}}"),
            &card(),
            &h,
            &preset,
            Some("Hello"),
        );
        assert!(pc.prompt.contains("CONT_ONLY"), "{}", pc.prompt);
    }

    #[test]
    fn preset_chat_stop_strings_are_custom_only_and_capped() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"]["names_as_stop_strings"] = json!(true);
        s["power_user"]["single_line"] = json!(true);
        s["power_user"]["custom_stopping_strings"] = json!("[\"A\",\"B\",\"C\",\"D\",\"E\"]");
        let p = preset_build(&s, &card(), &history(), &preset_of(mini_voyage()), None);
        assert_eq!(p.stop, vec!["A", "B", "C", "D"]);
        assert!(!p.stop.iter().any(|x| x == "\nBob:" || x == "\n"));
        // Claude-style endpoints have no stop cap.
        let mut cs = s.clone();
        cs["textgenerationwebui_settings"]["server_urls"] =
            json!({"chat": "https://anthropic.example"});
        let p = preset_build(&cs, &card(), &history(), &preset_of(mini_voyage()), None);
        assert_eq!(p.stop.len(), 5);
    }

    #[test]
    fn preset_budget_uses_preset_openai_max_fields() {
        let mut s = settings("{{description}}");
        s["max_context"] = json!(100000);
        s["amount_gen"] = json!(100);
        let mut v = mini_voyage();
        v["openai_max_context"] = json!(300);
        v["openai_max_tokens"] = json!(250);
        v["prompts"][2]["content"] = json!(format!(
            "{{{{ if .setting_scene }}}}RULE_SCENE {}",
            "x".repeat(200)
        ));
        let p = preset_build(&s, &card(), &alternating(10), &preset_of(v), None);
        assert!(p.warn.is_some(), "preset budget should be tiny");
        assert!(!p.prompt.contains("m9"), "{}", p.prompt);
    }

    #[test]
    fn preset_variables_seed_from_and_persist_to_state() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"mut","name":"Mut","role":"system","content":"{{.x += 1}}{{$g += 1}}MUT","marker":false
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"mut","enabled":true}));
        let h = vec![chat::user_message("Bob", "{{.x = 9}}Hi")];
        let p = preset_build_ex(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v),
            None,
            false,
            None,
            vec![("x".into(), "5".into())],
            vec![("g".into(), "2".into())],
            3.2,
            false,
        );
        assert!(
            roles(&p).iter().any(|(r, c)| *r == "user" && *c == "Hi"),
            "{:?}",
            roles(&p)
        );
        assert!(
            p.local_variables
                .contains(&("x".to_string(), "9".to_string())),
            "{:?}",
            p.local_variables
        );
        assert_eq!(p.global_variables, vec![("g".to_string(), "3".to_string())]);
    }

    #[test]
    fn preset_regex_uses_world_info_placement_five_and_macros() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "a dragon", "position": "before_char"}]}
        }));
        let mut v = mini_voyage();
        v["extensions"] = json!({"regex_scripts": [
            {"id":"wi","scriptName":"wi","findRegex":"/dragon/g","replaceString":"wyrm-{{user}}","placement":[5],
             "disabled":false,"markdownOnly":false,"promptOnly":true,"substituteRegex":0},
            {"id":"legacy","scriptName":"legacy","findRegex":"/wyrm/g","replaceString":"WRONG","placement":[4],
             "disabled":false,"markdownOnly":false,"promptOnly":true}
        ]});
        let p = preset_build(
            &settings("{{description}}"),
            &ch,
            &history(),
            &preset_of(v),
            None,
        );
        assert!(p.prompt.contains("a wyrm-Bob"), "{}", p.prompt);
        assert!(!p.prompt.contains("WRONG"), "{}", p.prompt);
    }

    #[test]
    fn preset_lore_depth_regex_depth_semantics() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [
                {"keys": [], "constant": true, "content": "DEPTH dragon", "position": "before_char",
                 "extensions": {"position": 4, "depth": 2, "role": 0}},
                {"keys": [], "constant": true, "content": "BEFORE dragon", "position": "before_char"}
            ]}
        }));
        let mut v = mini_voyage();
        v["extensions"] = json!({"regex_scripts": [
            {"id":"dep","scriptName":"dep","findRegex":"/dragon/g","replaceString":"wyrm","placement":[5],
             "disabled":false,"markdownOnly":false,"promptOnly":true,"minDepth":2,"maxDepth":2}
        ]});
        let h = vec![
            chat::user_message("Bob", "one"),
            chat::assistant_message("Tarpi", "two", "m", "t", "t"),
            chat::user_message("Bob", "three"),
        ];
        let p = preset_build(&settings("{{description}}"), &ch, &h, &preset_of(v), None);
        // atDepth entry depth 2: depth check passes -> transformed.
        assert!(p.prompt.contains("DEPTH wyrm"), "{}", p.prompt);
        // before_char has null depth in ST -> depth-limited script still runs.
        assert!(p.prompt.contains("BEFORE wyrm"), "{}", p.prompt);
    }

    #[test]
    fn preset_history_variable_changes_and_deletions_persist_without_leaking_back() {
        let mut v = mini_voyage();
        v["new_chat_prompt"] = json!("NC{{.h}}");
        let h = vec![chat::user_message(
            "Bob",
            "{{deletevar::x}}{{deleteglobalvar::g}}{{.h = 1}}Hi",
        )];
        let p = preset_build_ex(
            &chat_settings("{{description}}"),
            &card(),
            &h,
            &preset_of(v),
            None,
            false,
            None,
            vec![("x".into(), "1".into())],
            vec![("g".into(), "1".into())],
            3.2,
            false,
        );
        // New-chat prompt was substituted before history ran: h is not set yet.
        assert!(
            roles(&p).iter().any(|(r, c)| *r == "system" && *c == "NC"),
            "{:?}",
            roles(&p)
        );
        assert!(
            roles(&p).iter().any(|(r, c)| *r == "user" && *c == "Hi"),
            "{:?}",
            roles(&p)
        );
        // Deletions from history are kept in the persisted map.
        assert!(
            !p.local_variables.iter().any(|(k, _)| k == "x"),
            "{:?}",
            p.local_variables
        );
        assert!(
            p.local_variables.contains(&("h".into(), "1".into())),
            "{:?}",
            p.local_variables
        );
        assert!(p.global_variables.is_empty(), "{:?}", p.global_variables);
    }

    #[test]
    fn preset_example_variable_assignments_persist() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"dialogueExamples","name":"Examples","role":"system",
            "system_prompt":true,"marker":true
        }));
        let order = v["prompt_order"][0]["order"].as_array_mut().unwrap();
        let chat_pos = order
            .iter()
            .position(|e| e["identifier"] == "chatHistory")
            .unwrap();
        order.insert(
            chat_pos,
            json!({"identifier":"dialogueExamples","enabled":true}),
        );
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: {{.ex = 7}}Q\n{{char}}: A".into();
        let p = preset_build(
            &chat_settings("{{description}}"),
            &ch,
            &[],
            &preset_of(v),
            None,
        );
        assert!(p
            .messages
            .iter()
            .any(|m| m.content == "Q" && m.name.as_deref() == Some("example_user")));
        assert!(
            p.local_variables.contains(&("ex".into(), "7".into())),
            "{:?}",
            p.local_variables
        );
    }

    #[test]
    fn preset_world_info_format_substitutes_macros_and_numeric_zero() {
        let mut ch = card();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE", "position": "before_char"}]}
        }));
        let mut v = mini_voyage();
        v["wi_format"] = json!("<{{user}}>{00}:{0}");
        let p = preset_build(
            &settings("{{description}}"),
            &ch,
            &history(),
            &preset_of(v),
            None,
        );
        assert!(p.prompt.contains("<Bob>LORE:LORE"), "{}", p.prompt);
        assert!(!p.prompt.contains("{{"), "{}", p.prompt);
    }

    #[test]
    fn preset_whitespace_only_block_is_preserved() {
        let mut v = mini_voyage();
        v["prompts"].as_array_mut().unwrap().push(json!({
            "identifier":"spacer","name":"Spacer","role":"system","content":"   ","marker":false
        }));
        v["prompt_order"][0]["order"]
            .as_array_mut()
            .unwrap()
            .push(json!({"identifier":"spacer","enabled":true}));
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset_of(v),
            None,
        );
        assert!(
            p.messages
                .iter()
                .any(|m| m.role == "system" && m.content == "   "),
            "{:?}",
            roles(&p)
        );
    }

    #[test]
    fn preset_empty_history_keeps_prompt_split_at_history_slot() {
        let v = json!({
            "new_chat_prompt": "",
            "prompts": [
                {"identifier":"main","name":"Main","role":"system","content":"MAIN","system_prompt":true},
                {"identifier":"chatHistory","name":"Hist","role":"system","system_prompt":true,"marker":true},
                {"identifier":"after","name":"After","role":"system","content":"AFTER","system_prompt":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"main","enabled":true},
                {"identifier":"chatHistory","enabled":true},
                {"identifier":"after","enabled":true}
            ]}]
        });
        let p = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &[],
            &preset_of(v),
            None,
        );
        let pre = &p.prompt[..p.split];
        assert!(
            pre.contains("MAIN") && !pre.contains("AFTER"),
            "split={} prompt={:?}",
            p.split,
            p.prompt
        );
        assert!(
            p.prompt[p.view.max(p.split)..].contains("AFTER"),
            "{:?}",
            p.prompt
        );
    }

    #[test]
    fn preset_author_note_follows_absolute_main_into_depth_group() {
        let v = json!({
            "new_chat_prompt": "",
            "prompts": [
                {"identifier":"main","name":"Main","role":"user","content":"MAIN","system_prompt":true,
                 "injection_position":1,"injection_depth":2,"injection_order":150},
                {"identifier":"chatHistory","name":"Hist","role":"system","system_prompt":true,"marker":true}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"main","enabled":true},
                {"identifier":"chatHistory","enabled":true}
            ]}]
        });
        let s = chat_settings("{{description}}");
        let n = Note {
            text: "NOTE".into(),
            position: note::IN_PROMPT,
            depth: 4,
            role: 0,
            interval: 1,
        };
        let h = vec![
            chat::user_message("Bob", "m0"),
            chat::assistant_message("Tarpi", "m1", "m", "t", "t"),
            chat::user_message("Bob", "m2"),
            chat::assistant_message("Tarpi", "m3", "m", "t", "t"),
        ];
        let p = build_prompt(&TgArgs {
            config: &PromptConfig::from_settings(&s),
            ch: &card(),
            user_name: "Bob",
            persona: "",
            persona_position: 0,
            note: &n,
            history: &h,
            chars_per_token: 3.2,
            continue_text: None,
            nudge: None,
            standalone: Vec::new(),
            card_copied: false,
            preset: Some(&preset_of(v)),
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
        });
        assert!(
            roles(&p)
                .iter()
                .any(|(role, c)| *role == "user" && *c == "MAIN\nNOTE"),
            "{:?}",
            roles(&p)
        );
    }

    #[test]
    fn classic_chat_stops_and_example_separator_match_st() {
        let mut s = chat_settings("{{description}}");
        s["power_user"]["context"]["names_as_stop_strings"] = json!(true);
        s["power_user"]["context"]["example_separator"] = json!("SEP");
        s["power_user"]["single_line"] = json!(true);
        s["power_user"]["custom_stopping_strings"] = json!("[\"A\",\"B\",\"C\",\"D\",\"E\"]");
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Q\n{{char}}: A".into();
        let p = chat_prompt(&s, &ch, &history(), &Note::default());
        assert_eq!(p.stop, vec!["A", "B", "C", "D"]);
        assert!(!p.messages.iter().any(|m| m.content.contains("SEP")));
        assert!(p
            .messages
            .iter()
            .any(|m| m.name.as_deref() == Some("example_user") && m.content == "Q"));
    }

    #[test]
    fn depth_injection_extension_trim_is_separate_and_depth_clamps_to_history() {
        let mut msgs = [
            chat::user_message("Bob", "a"),
            chat::assistant_message("Tarpi", "b", "m", "t", "t"),
        ]
        .iter()
        .map(|m| HMsg {
            name: None,
            is_user: chat::is_user(m),
            narrator: false,
            role: if chat::is_user(m) {
                "user"
            } else {
                "assistant"
            },
            mes: chat::mes(m).to_string(),
            injected: false,
            force_avatar: false,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
        })
        .collect::<Vec<_>>();
        let injects = vec![
            Inject {
                depth: 1,
                role: 0,
                text: "PRESET   ".into(),
                order: 100,
                extension: false,
            },
            Inject {
                depth: 1,
                role: 0,
                text: "  EXT".into(),
                order: 100,
                extension: true,
            },
            Inject {
                depth: 999999,
                role: 0,
                text: "DEEP".into(),
                order: 100,
                extension: false,
            },
        ];
        let t0 = std::time::Instant::now();
        inject_into_chat(&mut msgs, &injects, "Bob", "Tarpi");
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(
            msgs.iter().any(|m| m.mes == "PRESET\nEXT"),
            "{:?}",
            msgs.iter().map(|m| &m.mes).collect::<Vec<_>>()
        );
        assert!(msgs.iter().any(|m| m.mes == "DEEP"));
    }
    #[test]
    fn textgen_prompt_fixes_regressions() {
        let classic = |cfg: &Value, ch: &Character, h: &[chat::Message]| {
            build_prompt(&TgArgs {
                config: &PromptConfig::from_settings(cfg),
                ch,
                user_name: "Bob",
                persona: "",
                persona_position: 0,
                note: &Note::default(),
                history: h,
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
            })
        };

        // Examples in the story string are not appended a second time, and
        // strip_examples removes them from there too.
        let mut ch = card();
        ch.mes_example = "<START>\nBob: EXQ\nTarpi: EXA".into();
        let mut s = settings("{{description}}|{{mesExamples}}");
        let p = classic(&s, &ch, &history());
        assert_eq!(p.prompt.matches("EXQ").count(), 1, "{}", p.prompt);
        s["power_user"]["strip_examples"] = json!(true);
        let p = classic(&s, &ch, &history());
        assert!(!p.prompt.contains("EXQ"), "{}", p.prompt);

        // Post-history instructions are a system/narrator turn under instruct
        // mode; the last real user message keeps the last-input sequence.
        let mut si = settings("{{description}}");
        si["power_user"]["instruct"] = json!({
            "enabled": true,
            "input_sequence": "<|user|>\n",
            "output_sequence": "<|assistant|>\n",
            "system_sequence": "<|system|>\n",
            "last_input_sequence": "<|lastuser|>\n",
            "wrap": true,
        });
        si["power_user"]["sysprompt"] =
            json!({"enabled": true, "content": "SYSMAIN", "post_history": "POSTJB"});
        let p = classic(&si, &card(), &history());
        let post = p.prompt.find("POSTJB").expect("post history present");
        let go_on = p.prompt.find("Go on").expect("last user present");
        assert!(p.prompt[..go_on].contains("<|lastuser|>"), "{}", p.prompt);
        let lastuser = p.prompt.rfind("<|lastuser|>").unwrap();
        assert!(!(lastuser < post && post < go_on), "{}", p.prompt);

        // Preset chat_start with empty history sits in the history slot, and
        // card {{original}} resolves to the sys/prompt, not the card itself.
        let v = json!({
            "prompts": [
                {"identifier":"main","name":"Main","role":"system","content":"MAIN","system_prompt":true,"marker":true},
                {"identifier":"chatHistory","name":"Chat History","marker":true},
                {"identifier":"after","name":"After","role":"system","content":"AFTER","marker":false}
            ],
            "prompt_order": [{"character_id":100001,"order":[
                {"identifier":"main","enabled":true},
                {"identifier":"chatHistory","enabled":true},
                {"identifier":"after","enabled":true}
            ]}]
        });
        let preset = preset_of(v);
        let mut sc = settings("{{description}}");
        sc["power_user"]["context"]["chat_start"] = json!("CHATSTART");
        let p = preset_build(&sc, &card(), &[], &preset, None);
        let at = |needle: &str| {
            p.prompt
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}: {}", p.prompt))
        };
        assert!(
            at("MAIN") < at("CHATSTART") && at("CHATSTART") < at("AFTER"),
            "{}",
            p.prompt
        );

        let mut sn = settings("{{description}}");
        sn["power_user"]["sysprompt"] =
            json!({"enabled": true, "content": "SYS_MAIN", "post_history": "SYS_POST"});
        let mut ch = card();
        ch.system_prompt = "CARD({{original}})".into();
        ch.post_history_instructions = "JB({{original}})".into();
        let none = crate::preset::none_preset();
        let p = preset_build(&sn, &ch, &history(), &none, None);
        assert!(p.prompt.contains("CARD(SYS_MAIN)"), "{}", p.prompt);
        assert!(p.prompt.contains("JB(SYS_POST)"), "{}", p.prompt);
        assert!(!p.prompt.contains("CARD(CARD"), "{}", p.prompt);

        // parse_mes_examples: trim, case-insensitive <start>, no empty blocks.
        assert!(parse_mes_examples("   ", false, "").is_empty());
        assert!(parse_mes_examples("<start>", false, "").is_empty());
        assert_eq!(
            parse_mes_examples("\n<START>\nBob: Q\nTarpi: A", false, "").len(),
            1
        );
        assert_eq!(
            st_example_blocks(
                "<START>\nBob: Q\nTarpi: A\n<START>",
                "Bob",
                "Tarpi",
                "[Example]"
            )
            .len(),
            1
        );

        // always-named user cue tail has the separator before the name.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|user|>",
            "output_sequence": "<|assistant|>",
            "names_behavior": "always",
        }));
        let tail = user_cue_tail(&ins, "Bob", "Tarpi", true, false, true);
        assert!(
            tail.ends_with("\nBob:") || tail.ends_with(" Bob:"),
            "{tail:?}"
        );
    }

    #[test]
    fn preset_chat_trimming_never_orphans_tool_results() {
        let call =
            crate::tools::ToolCall::new("call_1", crate::tools::ROLL_DICE, r#"{"formula":"2d6"}"#);
        let history = vec![
            chat::user_message("Bob", &"a long earlier message ".repeat(30)),
            chat::assistant_message("Tarpi", &"an earlier answer ".repeat(30), "m", "t", "t"),
            chat::user_message("Bob", "roll"),
            chat::assistant_tool_call_message("Tarpi", "", &[call], "m", "t", "t"),
            chat::tool_result_message("call_1", crate::tools::ROLL_DICE, r#"{"total":7}"#, false),
        ];
        let preset = preset_of(mini_voyage());
        let base = chat_settings("{{description}}");
        let full = preset_build(&base, &card(), &history, &preset, None);
        assert!(full.messages.iter().any(|m| m.role == "tool"));
        for amount_gen in 1..=400 {
            let mut s = base.clone();
            s["max_context"] = json!(512);
            s["amount_gen"] = json!(amount_gen);
            let p = preset_build(&s, &card(), &history, &preset, None);
            for (i, m) in p.messages.iter().enumerate() {
                if m.role == "tool" {
                    let mut start = i;
                    while start > 0 && p.messages[start - 1].role == "tool" {
                        start -= 1;
                    }
                    assert!(
                        start > 0 && !p.messages[start - 1].tool_calls.is_empty(),
                        "orphan tool result at amount_gen {amount_gen}: {:?}",
                        roles(&p)
                    );
                }
                if !m.tool_calls.is_empty() {
                    assert!(
                        p.messages
                            .get(i + 1)
                            .is_some_and(|next| next.role == "tool"),
                        "tool call without its result at amount_gen {amount_gen}: {:?}",
                        roles(&p)
                    );
                }
            }
        }
    }
}
