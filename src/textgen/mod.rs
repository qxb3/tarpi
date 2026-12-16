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
pub use self::summary::build_summary_prompt;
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
        let g = guard_markers(&ins, "Bob", "Sofia");
        for want in ["\nassistant\n", "\nuser\n", "\nsystem\n", "\nBob:", "<|eot_id|>"] {
            assert!(g.iter().any(|m| m == want), "missing {want:?} in {g:?}");
        }
        // Names the user or the card goes by are ordinary text.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "<|im_start|>Bob",
            "output_sequence": "<|im_start|>Sofia",
        }));
        let g = guard_markers(&ins, "Bob", "Sofia");
        assert!(!g.iter().any(|m| m == "\nBob\n" || m == "\nSofia\n"), "{g:?}");
        // Tokens with no word beside them leave nothing to catch.
        let ins = Instruct::from_value(&json!({
            "enabled": true,
            "input_sequence": "[INST] ",
            "output_sequence": "<|assistant|>",
        }));
        let g = guard_markers(&ins, "Bob", "Sofia");
        assert!(!g.iter().any(|m| m.starts_with('\n') && m.ends_with('\n')), "{g:?}");
    }

    #[test]
    fn control_residue_keeps_only_the_words() {
        assert_eq!(control_residue("<|im_start|>assistant"), "assistant");
        assert_eq!(control_residue("<|start_header_id|>user<|end_header_id|>"), "user");
        assert_eq!(control_residue("[INST] "), "");
        assert_eq!(control_residue("<start_of_turn>model"), "model");
        assert_eq!(control_residue("<|broken"), "");
    }

    fn card() -> Character {
        Character {
            name: "Sofia".into(),
            description: "A baker.".into(),
            ..Character::default()
        }
    }

    fn history() -> Vec<chat::Message> {
        vec![
            chat::user_message("Bob", "Hi").into(),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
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
        })
        .prompt
    }

    fn alternating(n: usize) -> Vec<chat::Message> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    chat::user_message("Bob", &format!("m{}", i)).into()
                } else {
                    chat::assistant_message("Sofia", &format!("m{}", i), "m", "t", "t").into()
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
                avatar: "Sofia.png".to_string(),
                preset: None,
                impersonate: false,
                regex_engine: None,
            })
        };
        let a = build(&hidden);
        let b = build(&expanded);
        assert_eq!(a.prompt, b.prompt, "thinking_display must not change the prompt");
        assert_eq!(a.messages.len(), b.messages.len());
        for (x, y) in a.messages.iter().zip(b.messages.iter()) {
            assert_eq!((&x.role, &x.content, &x.name), (&y.role, &y.content, &y.name));
        }
    }

    #[test]
    fn owned_inputs_build_identically_to_borrowed() {
        // the lane-built owned path must be byte-identical
        // to the borrowed path that ran on the UI task.
        let settings = settings("S {{description}}");
        let ch = card();
        let history = alternating(4);
        let standalone = crate::lorestore::active_books("Sofia.png");
        let card_copied = crate::lorestore::replaces_card_book("Sofia.png");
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
            avatar: "Sofia.png".to_string(),
            preset: None,
            impersonate: false,
            regex_engine: None,
        });
        assert_eq!(borrowed.prompt, owned.prompt);
        assert_eq!(borrowed.stop, owned.stop);
        assert_eq!(borrowed.messages.len(), owned.messages.len());
        for (a, b) in borrowed.messages.iter().zip(owned.messages.iter()) {
            assert_eq!((&a.role, &a.content, &a.name), (&b.role, &b.content, &b.name));
        }
    }

    #[test]
    fn the_pre_prompt_has_no_messages_and_the_post_prompt_has_them_all() {
        let (pre, post, hidden) = pages(&alternating(7));
        assert_eq!(pre, "A baker.\n");
        assert!(post.starts_with("Bob: m0\n"), "{}", post);
        assert!(post.ends_with("Bob: m6\nSofia:"), "{}", post);
        assert_eq!(hidden, 0);
    }

    #[test]
    fn the_post_prompt_shows_only_the_latest_twenty_messages() {
        let (pre, post, hidden) = pages(&alternating(23));
        assert_eq!(pre, "A baker.\n");
        assert_eq!(hidden, 3);
        assert!(post.starts_with("Sofia: m3\n"), "{}", post);
        assert!(!post.contains("m2\n"), "{}", post);
        assert!(post.ends_with("m22\nSofia:") || post.contains("m22\n"), "{}", post);
    }

    #[test]
    fn no_note_adds_nothing() {
        let p = build("{{description}}", &Note::default(), "", 0, &history());
        assert!(p.starts_with("A baker.\n"));
        assert!(p.ends_with("Bob: Go on\nSofia:"));
    }

    #[test]
    fn the_note_goes_into_the_chat_at_its_depth() {
        let n = note("Keep it slow.", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.contains("Sofia: Hello\nKeep it slow.\nBob: Go on\nSofia:"), "{}", p);
        let n = note("Keep it slow.", note::IN_CHAT, 0);
        let p = build("{{description}}", &n, "", 0, &history());
        assert!(p.ends_with("Bob: Go on\nKeep it slow.\nSofia:"), "{}", p);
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
        assert!(p.contains("Hello\nBob is tall.\nKeep it slow.\nBob: Go on"), "{}", p);
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
        let p = build(story, &n, "Bob is tall.", BOTTOM_NOTE, &history());
        assert!(p.contains("Hello\nKeep it slow.\nBob is tall.\nBob: Go on"), "{}", p);
        assert_eq!(p.matches("Bob is tall.").count(), 1, "{}", p);
    }

    #[test]
    fn a_persona_in_the_note_is_sent_even_without_note_text() {
        let n = note("", note::IN_CHAT, 1);
        let p = build("{{description}}", &n, "Bob is tall.", TOP_NOTE, &history());
        assert!(p.contains("Hello\nBob is tall.\nBob: Go on"), "{}", p);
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
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
        let p = lore_prompt(entries, story, &h);
        assert!(p.contains("Embedded secret lore.|A baker."), "{}", p);
    }

    #[test]
    fn a_lore_entry_fills_its_story_string_slot_when_its_key_is_said() {
        let entries = json!([
            { "keys": ["dragon"], "content": "Dragons hoard gold.", "position": "before_char" },
            { "keys": ["dragon"], "content": "Sofia fears them.", "position": "after_char" },
            { "keys": ["unicorn"], "content": "Never shown." },
        ]);
        let story = "{{wiBefore}}|{{description}}|{{wiAfter}}";
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
        let p = lore_prompt(entries, story, &h);
        assert!(p.contains("Dragons hoard gold.|A baker.|Sofia fears them."), "{}", p);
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
        let entries = json!([{ "keys": [], "constant": true, "content": "{{char}} knows {{user}}." }]);
        let p = lore_prompt(entries, "{{wiBefore}}", &history());
        assert!(p.contains("Sofia knows Bob."), "{}", p);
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
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
        let card_json = json!({ "name": "Sofia", "avatar": "Sofia.png", "data": { "name": "Sofia",
            "character_book": { "entries": [
                { "keys": ["dragon"], "content": "Copy dragons hoard gold.", "position": "before_char" }] } } });
        // A copy made by the old code: its source names the file, and it is on for Sofia.
        let typed_card = crate::character::Card::from_raw(&card_json, "Sofia.png");
        let mut copy = lorestore::from_card(&typed_card, "Sofia.png", "Sofia.png").unwrap().book;
        copy.id = "sofia-copy".into();
        copy.source = "card".into();
        copy.characters = vec!["Sofia".into()];
        lorestore::save_in(&root, &copy).unwrap();
        let books = || lorestore::list_in(&root).0;
        assert!(!lorestore::replaces_from(books().iter(), "Sofia.png"));
        assert_eq!(lorestore::repair_sources_in(&root, std::slice::from_ref(&typed_card)), 1);
        let after = books();
        assert!(lorestore::replaces_from(after.iter(), "Sofia.png"));
        let mut ch = card();
        ch.avatar = "Sofia.png".into();
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({ "character_book": { "entries": [
            { "keys": ["dragon"], "content": "Card dragons hoard gold.", "position": "before_char" }] } }));
        let settings = settings("{{wiBefore}}|{{description}}");
        let n = note("", note::IN_CHAT, 1);
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Tell me about the dragon").into()];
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
            standalone: lorestore::active_from(after.iter(), "Sofia.png"),
            card_copied: lorestore::replaces_from(after.iter(), "Sofia.png"),
                preset: None,
            impersonate: false,
            regex_engine: None,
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
        assert!(!p.prompt.contains("Sofia:"), "{}", p.prompt);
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
            chat::user_message("Bob", "Tell me about the dragon").into(),
            chat::assistant_message("Sofia", "Hello", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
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
        let p = chat_prompt(&chat_settings("{{description}}"), &ch, &history(), &Note::default());
        assert_eq!(
            roles(&p)[..4],
            [("system", "A baker."), ("user", "Hi"), ("assistant", "Hello there"), ("user", "Hi")]
        );
    }

    #[test]
    fn a_continued_reply_is_assistant_turn_then_continue_instruction() {
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi").into()];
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
        });
        // Hosted chat gateways drop a trailing assistant prefill, so the
        // continuation is asked for in a final user message instead.
        let n = p.messages.len();
        assert_eq!(p.messages[n - 2].role, "assistant");
        assert_eq!(p.messages[n - 2].content, "Hello there.");
        assert_eq!(p.messages[n - 1].role, "user");
        assert!(
            p.messages[n - 1].content.contains("without repeating"),
            "{}",
            p.messages[n - 1].content
        );
    }

    #[test]
    fn a_nudge_is_the_last_system_message() {
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi").into()];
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
        assert!(p.messages.len() < h.len() + 1, "{}", p.messages.len());
        assert_eq!(p.messages[0].role, "system");
        assert_eq!(p.messages.last().unwrap().content, "m39");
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
        assert!(!p.guard.iter().any(|g| g == "\nassistant\n"), "{:?}", p.guard);
        assert!(!p.guard.iter().any(|g| g.contains("start_header_id")), "{:?}", p.guard);
        // The user's own name line still is guarded.
        assert!(p.guard.iter().any(|g| g == "\nBob:"), "{:?}", p.guard);
    }

    #[test]
    fn a_speaker_who_is_neither_side_keeps_their_name() {
        let h: Vec<chat::Message> = vec![
            chat::assistant_message("The Narrator", "Once upon a time.", "m", "t", "t").into(),
            chat::user_message("Bob", "Go on").into(),
        ];
        let p = chat_prompt(&chat_settings("{{description}}"), &card(), &h, &Note::default());
        assert_eq!(
            roles(&p),
            vec![
                ("system", "A baker."),
                ("assistant", "The Narrator: Once upon a time."),
                ("user", "Go on"),
            ]
        );
    }

    #[test]
    fn lines_before_the_first_example_turn_are_not_a_speakers_words() {
        let mut ch = card();
        ch.mes_example =
            "<START>\n*The bakery opens at dawn.*\n{{user}}: Hi\n{{char}}: Hello there".into();
        let p = chat_prompt(&chat_settings("{{description}}"), &ch, &history(), &Note::default());
        assert_eq!(
            roles(&p)[..4],
            [
                ("system", "A baker."),
                ("system", "*The bakery opens at dawn.*"),
                ("user", "Hi"),
                ("assistant", "Hello there"),
            ]
        );
    }

    #[test]
    fn mes_examples_raw_also_counts_as_examples_in_the_story() {
        let mut ch = card();
        ch.mes_example = "<START>\n{{user}}: Hi\n{{char}}: Hello there".into();
        // Only the raw form is placed: the examples travel inside the system
        // message and must not be sent again as turns.
        let p = chat_prompt(&chat_settings("{{mesExamplesRaw}}"), &ch, &history(), &Note::default());
        assert!(p.messages[0].content.contains("Bob: Hi"), "{}", p.messages[0].content);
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
        // The example dialogue is sent as turns...
        assert!(roles(&p).contains(&("assistant", "Hello there")), "{:?}", roles(&p));
        // ...and only the prose mention is in the system message.
        assert!(p.messages[0].content.starts_with("About the mesExamples field."));
        assert!(!p.messages[0].content.contains("Hello there"), "{}", p.messages[0].content);
    }

    #[test]
    fn trimming_drops_whole_example_blocks_not_half_an_exchange() {
        let hmsg = |role: &'static str, mes: &str| HMsg {
            name: None,
            is_user: role == "user",
            narrator: false,
            role,
            mes: mes.to_string(),
        };
        let examples = vec![
            "Bob: one\nSofia: reply-one".to_string(),
            "Bob: two\nSofia: reply-two".to_string(),
        ];
        // Sizes (content + role + 4): each example block is 33 chars, the
        // history message 13. A budget of 18 * 3.2 = 57.6 fits the first
        // block plus the history (46) and not both blocks (79); dropping
        // single turns instead would leave the second block's user turn
        // dangling (57).
        let (msgs, _) = build_chat_messages(
            "",
            &examples,
            "",
            false,
            &[hmsg("user", "Go on")],
            "Bob",
            "Sofia",
            false,
            false,
            "",
            18,
            3.2,
        );
        let got: Vec<(&str, &str)> =
            msgs.iter().map(|m| (m.role.as_str(), m.content.as_str())).collect();
        assert_eq!(got, vec![("user", "one"), ("assistant", "reply-one"), ("user", "Go on")]);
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
                h.push(chat::user_message("Bob", &format!("message-{i}")).into());
            } else {
                h.push(chat::assistant_message("Sofia", &format!("message-{i}"), "m", "t", "t").into());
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
        assert!(p.hidden > 0, "some history was trimmed (hidden={})", p.hidden);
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
    fn a_summary_for_a_chat_connection_is_one_user_message() {
        let s = chat_settings("{{description}}");
        let p = build_summary_prompt(&PromptConfig::from_settings(&s), "Bob", "Sofia", "Digest this chat.");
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
        ch.lorebook = crate::lorebook::Lorebook::from_card_data(&json!({
            "character_book": {"entries": [{"keys": [], "constant": true, "content": "LORE_TEXT", "position": "before_char"}]}
        }));
        let preset = preset_of(mini_voyage());
        let p = preset_build(&s, &ch, &history(), &preset, None);
        let t = &p.prompt;
        let at = |needle: &str| t.find(needle).unwrap_or_else(|| panic!("missing {needle} in {t}"));
        // Conditional taken/dropped, no macro residue anywhere.
        assert!(!t.contains("RULE_ADULT"), "{t}");
        assert!(!t.contains("{{"), "{t}");
        // Order: scene rule, main fallback, lore wrapped, description,
        // scenario wrapped, history, jailbreak, recall last before the cue.
        assert!(at("RULE_SCENE") < at("SYS_MAIN"), "{t}");
        assert!(at("SYS_MAIN") < at("<lorebook>\nLORE_TEXT\n</lorebook>"), "{t}");
        assert!(at("LORE_TEXT") < at("A baker."), "{t}");
        assert!(at("A baker.") < at("<scenario>\nA castle.\n</scenario>"), "{t}");
        assert!(at("A castle.") < at("Bob: Hi"), "{t}");
        assert!(at("Bob: Go on") < at("POST_RULE"), "{t}");
        assert!(at("POST_RULE") < at("RECALL_RULE"), "{t}");
        assert!(t.trim_end().ends_with("RECALL_RULE\nSofia:") || t.trim_end().ends_with("RECALL_RULESofia:"), "{t}");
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
        assert!(r.iter().any(|(role, c)| *role == "assistant" && *c == "Hello"));
        let last = r.last().unwrap();
        assert_eq!(*last, ("system", "RECALL_RULE"));

        // names_behavior 2 prefixes every turn; 1 sets the name field.
        let mut nb2 = mini_voyage();
        nb2["names_behavior"] = json!(2);
        let p2 = preset_build(&s, &card(), &history(), &preset_of(nb2), None);
        assert!(roles(&p2).iter().any(|(_, c)| *c == "Bob: Hi"), "{:?}", roles(&p2));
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
        // post-history blocks keeps them as two messages.
        assert_eq!(systems.len(), 2, "{systems:?}");
        assert!(systems[0].contains("RULE_SCENE") && systems[0].contains("A baker."), "{systems:?}");
        assert!(systems[1].contains("POST_RULE") && systems[1].contains("RECALL_RULE"), "{systems:?}");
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
        v["prompt_order"][0]["order"].as_array_mut().unwrap().push(json!({"identifier":"deep","enabled":true}));
        v["prompt_order"][0]["order"].as_array_mut().unwrap().push(json!({"identifier":"trig","enabled":true}));
        let p = preset_build(&s, &card(), &history(), &preset_of(v), None);
        assert!(p.prompt.contains("Hello\nDEPTH_ONE\nBob: Go on"), "{}", p.prompt);
        assert!(!p.prompt.contains("TRIGGERED_TEXT"), "{}", p.prompt);
    }

    #[test]
    fn preset_budget_keeps_static_blocks_and_warns() {
        let mut s = settings("{{description}}");
        s["max_context"] = json!(300);
        s["amount_gen"] = json!(250);
        let mut v = mini_voyage();
        // A long static rule that alone busts the tiny budget.
        v["prompts"][2]["content"] = json!(format!("{{{{ if .setting_scene }}}}RULE_SCENE {}", "x".repeat(200)));
        let preset = preset_of(v);
        let p = preset_build(&s, &card(), &alternating(10), &preset, None);
        assert!(p.prompt.contains("RULE_SCENE"), "{}", p.prompt);
        assert!(p.prompt.contains("m9"), "{}", p.prompt);
        assert!(p.warn.is_some(), "expected a budget warning");
    }

    #[test]
    fn preset_continue_nudge_prefill_modes() {
        let mut v = mini_voyage();
        v["continue_nudge_prompt"] = json!("[Continue it.]");
        let s = settings("{{description}}");
        let h: Vec<chat::Message> = vec![chat::user_message("Bob", "Hi").into()];
        let p = preset_build(&s, &card(), &h, &preset_of(v.clone()), Some("Hello there."));
        assert!(p.prompt.contains("[Continue it.]"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Hello there."), "{}", p.prompt);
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
        assert_eq!(r[r.len() - 1], ("user", "[Continue it.]"));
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
        // History ending with the character (a greeting) → send_if_empty.
        let h: Vec<chat::Message> = vec![chat::assistant_message("Sofia", "Hello!", "m", "t", "t").into()];
        let p2 = preset_build(&s, &card(), &h, &preset, None);
        assert!(p2.prompt.contains("IF_EMPTY_TEXT"), "{}", p2.prompt);
        // History ending with the user → not sent.
        let p3 = preset_build(&s, &card(), &history(), &preset, None);
        assert!(!p3.prompt.contains("IF_EMPTY_TEXT"), "{}", p3.prompt);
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
            })
        };
        // Plain text path: impersonation segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(p.prompt.contains("[Write as Bob.]"), "{}", p.prompt);
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        assert!(!p.prompt.trim_end().ends_with("Sofia:"), "{}", p.prompt);
        // Chat path: final message is the user-role impersonation prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap(), &("user", "[Write as Bob.]"));
        assert!(!r.iter().any(|(_, c)| c.ends_with("Sofia:")));
    }

    #[test]
    fn preset_assistant_prefill_chat_and_text() {
        let mut v = mini_voyage();
        v["assistant_prefill"] = json!("PREFILLED_START");
        let preset = preset_of(v);
        // Chat: trailing assistant message with the prefill.
        let pc = preset_build(
            &chat_settings("{{description}}"),
            &card(),
            &history(),
            &preset,
            None,
        );
        assert_eq!(roles(&pc).last().unwrap(), &("assistant", "PREFILLED_START"));
        // Text: appended right after the cue.
        let p = preset_build(&settings("{{description}}"), &card(), &history(), &preset, None);
        assert!(p.prompt.trim_end().ends_with("PREFILLED_START"), "{}", p.prompt);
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
            })
        };
        // Text path: default prompt segment, then the user's cue.
        let p = build(&settings("{{description}}"));
        assert!(
            p.prompt.contains("point of view of Bob"),
            "{}",
            p.prompt
        );
        assert!(p.prompt.trim_end().ends_with("Bob:"), "{}", p.prompt);
        // Chat path: final user message is the default prompt.
        let pc = build(&chat_settings("{{description}}"));
        let r = roles(&pc);
        assert_eq!(r.last().unwrap().0, "user");
        assert!(r.last().unwrap().1.contains("point of view of Bob"));
    }

    #[test]
    fn preset_impersonate_with_empty_prompt_uses_the_default() {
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
        let mut greeted = chat::assistant_message("Sofia", "Hello!", "m", "t", "t");
        chat::set_reasoning(&mut greeted, Some("SECRET_THOUGHT"));
        let h: Vec<chat::Message> = vec![
            greeted.into(),
            chat::user_message("Bob", "Hi").into(),
        ];
        for st in [&s, &chat_settings("{{description}}")] {
            let p = preset_build(st, &card(), &h, &preset, None);
            assert!(!p.prompt.contains("SECRET_THOUGHT"), "{}", p.prompt);
            assert!(!p.messages.iter().any(|m| m.content.contains("SECRET_THOUGHT")));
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
        let p = preset_build(&settings("{{description}}"), &card(), &history(), &preset, None);
        // Prompt-side script ran on the user's message…
        assert!(p.prompt.contains("Bob: Hey"), "{}", p.prompt);
        // …the display script did not touch the prompt text.
        assert!(p.prompt.contains("Sofia: Hello"), "{}", p.prompt);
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
}
