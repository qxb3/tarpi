//! Sending the input box: `submit` decides whether the text is a message or a
//! `/command` and runs it.

use super::chat;
use super::prompt;
use super::App;

impl App {
    pub(crate) async fn submit(&mut self) {
        self.submit_inner().await;
        if self.chat_session.input.text.is_empty() && self.chat_session.editing.is_none() {
            self.chat_session.input.enter_insert();
            self.chat_session.input.reset_vim();
        }
    }

    /// A reply is being written: say so (and how to stop it) and return true.
    fn still_generating(&mut self) -> bool {
        if !self.is_generating() {
            return false;
        }
        let msg = if self.chat_session.chat.is_one_shot() {
            "still generating \u{2014} wait for the reply to finish".to_string()
        } else {
            format!(
                "still generating \u{2014} press {} to stop it first",
                self.chat_session
                    .keybinds
                    .label(crate::keybinds::Action::Stop)
            )
        };
        self.set_status(msg, false);
        true
    }

    pub(super) async fn submit_inner(&mut self) {
        if self.chat_session.editing.is_some() {
            self.commit_edit().await;
            return;
        }
        // Only a message (or an empty send) has to wait for the reply. A
        // `/command` gets through; the ones that can't run while a reply is
        // being written check that themselves.
        if !self.chat_session.input.text.trim_start().starts_with('/') && self.still_generating() {
            return;
        }
        if self.apply_top_completion() {
            return;
        }
        let raw_text = self.chat_session.input.text.trim().to_string();
        let (allowed, filtered, handled) =
            crate::plugins::hooks::submit_before(self, &raw_text);
        if !allowed {
            if let Some(result) = handled {
                self.chat_session.input.clear();
                self.show_status(
                    format!("plugin handled submission: {}", result),
                    false,
                );
            } else if !filtered.is_empty() {
                self.show_status(filtered, true);
            }
            return;
        }
        let text = filtered.trim().to_string();
        if text != raw_text {
            self.chat_session.input.text = text.clone();
        }
        self.chat_session.hist.clear_pos();

        let has_attachments = !self.chat_session.attachments.is_empty();
        if text.is_empty() && !has_attachments {
            // Like the web UI: an empty send adds nothing to the chat, it just
            // asks the character to reply. (Chat Completion adds the "Replace
            // empty message" text from the prompt settings, or a short
            // continuation cue when it is blank; see prompt.rs.)
            // This also retries when the last message is already the user's.
            self.chat_session.next_empty_send = true;
            self.start_generation(false).await;
            crate::plugins::hooks::submit_after(self, &text);
            return;
        }

        // Anything but a second `/one-shot` withdraws the first one.
        if !matches!(text.to_lowercase().as_str(), "/one-shot") {
            self.chat_session.one_shot_armed = false;
        }

        if let Some(cmd) = text.strip_prefix('/') {
            let cmd = cmd.trim_start();
            let head_end = cmd.find(char::is_whitespace).unwrap_or(cmd.len());
            let mut head = cmd[..head_end].to_lowercase();
            let mut args = cmd[head_end..].trim().to_string();
            let mut full_text = text.clone();
            // Host-only management command: bypasses plugin command hooks.
            if head == "plugins" {
                self.chat_session.input.clear();
                self.runtime.open_plugins = true;
                return;
            }
            let filter = crate::plugins::hooks::command_before(self, &head, &args, &full_text);
            if !filter.allowed {
                self.chat_session.input.clear();
                if let Some(result) = filter.handled {
                    self.show_status(format!("/{} handled: {}", filter.command, result), false);
                } else if let Some(reason) = filter.reason {
                    self.show_status(reason, true);
                }
                return;
            }
            head = filter.command;
            args = filter.args;
            full_text = filter.text;
            // Commands that were understood go in the history (see `history_key`).
            let mut known = true;
            let mut plugin_result: Option<serde_json::Value> = None;
            match head.as_str() {
                "help" | "h" => {
                    self.chat_session.input.clear();
                    self.ui.windows.set_show_help(true);
                }
                "image" | "attach" => {
                    let rest = args.to_string();
                    match crate::attach::split_first_token(&rest) {
                        Some((raw, description)) => {
                            let src = crate::attach::command_image_source(&raw);
                            let alt = description.trim();
                            let alt = if alt.is_empty() { "image" } else { alt };
                            let alt = alt.replace(']', ")");
                            self.set_input_text(&format!("![{alt}]({src}) "));
                            self.set_status("image attached to the draft", false);
                        }
                        None => {
                            self.chat_session.input.clear();
                            self.set_status("usage: /image <path-or-url> [description]", true);
                        }
                    }
                }
                "quit" | "q" => {
                    self.chat_session.input.clear();
                    self.quit().await;
                }
                "chats" => {
                    self.chat_session.input.clear();
                    self.open_chats_picker().await;
                }
                "char" => {
                    self.chat_session.input.clear();
                    self.runtime.open_char = true;
                }
                "char-img" => {
                    self.chat_session.input.clear();
                    self.open_image_modal().await;
                }
                "chars" => {
                    self.chat_session.input.clear();
                    self.open_characters_picker().await;
                }
                "import" => {
                    // Everything after the command is the card: a path, a link or JSON.
                    let arg = args.to_string();
                    if arg.is_empty() {
                        known = false;
                        // Ready for the path (Tab opens its menu).
                        self.set_input_text("/import ");
                        self.set_status(crate::import::USAGE, true);
                    } else {
                        self.chat_session.input.clear();
                        self.start_import(arg).await;
                    }
                }
                "persona" => {
                    self.chat_session.input.clear();
                    self.runtime.open_persona = true;
                }
                "prompt" => {
                    self.chat_session.input.clear();
                    self.show_prompt().await;
                }
                "search" | "find" => {
                    let query = args.to_string();
                    self.chat_session.input.clear();
                    self.open_search(query);
                }
                "system" => {
                    self.chat_session.input.clear();
                    // An active RP preset owns the system prompt (its
                    // `main` block, with `/system` only filling an empty
                    // one): while one is on, `/system` is off. The built-in
                    // `none` preset does not count: its empty `main` is
                    // exactly what `/system` fills.
                    if let Some(p) = self
                        .chat_session
                        .preset
                        .as_ref()
                        .filter(|p| p.id != crate::preset::NONE_ID)
                    {
                        self.set_status(
                            format!(
                                "/system is off while preset {} is on \u{2014} switch preset in /presets (none) to use it",
                                p.name
                            ),
                            true,
                        );
                    } else {
                        self.runtime.open_system = true;
                    }
                }
                "presets" => {
                    self.chat_session.input.clear();
                    self.runtime.open_presets = true;
                }
                "impersonate" | "imp" => {
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.start_impersonate().await;
                }
                "note" | "an" => {
                    self.chat_session.input.clear();
                    self.runtime.open_note = true;
                }
                "memory" => {
                    self.chat_session.input.clear();
                    self.runtime.open_memory = true;
                }
                "config" => {
                    self.chat_session.input.clear();
                    self.runtime.open_config = true;
                }
                "one-shot" => {
                    self.chat_session.input.clear();
                    self.one_shot().await;
                }
                "api" => {
                    self.chat_session.input.clear();
                    self.runtime.open_api = true;
                }
                "models" => {
                    self.chat_session.input.clear();
                    self.runtime.open_models = true;
                }
                "formatting" => {
                    self.chat_session.input.clear();
                    self.runtime.open_formatting = true;
                }
                "lore" => {
                    self.chat_session.input.clear();
                    self.runtime.open_lore = true;
                }
                "embedding" | "embed" => {
                    self.chat_session.input.clear();
                    self.runtime.open_embeddings = true;
                }
                "tools" => {
                    let arg = args.to_lowercase();
                    let update = match arg.as_str() {
                        "" => Some(!self.tools_enabled()),
                        "on" | "enable" | "true" => Some(true),
                        "off" | "disable" | "false" => Some(false),
                        "default" | "auto" | "reset" => None,
                        _ => {
                            self.set_status("usage: /tools [on|off|default]", true);
                            return;
                        }
                    };
                    self.chat_session.input.clear();
                    if arg == "default" || arg == "auto" || arg == "reset" {
                        self.chat_session.chat.header_mut().set_tools_override(None);
                    } else if let Some(v) = update {
                        self.chat_session
                            .chat
                            .header_mut()
                            .set_tools_override(Some(v));
                    }
                    self.chat_session.tool_rounds = 0;
                    let now = self.tools_enabled();
                    let source = if self.chat_session.chat.header().tools_override().is_some() {
                        "per-chat"
                    } else {
                        "config default"
                    };
                    self.save().await;
                    self.set_status(
                        format!("tools {} ({source})", if now { "on" } else { "off" }),
                        false,
                    );
                }
                "regen" => {
                    // Anything after the command is a nudge for this reply.
                    let nudge = args.to_string();
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.regenerate(if nudge.is_empty() { None } else { Some(nudge) })
                        .await;
                }
                "swipe" => {
                    // Anything after the command is a nudge for this swipe.
                    let nudge = args.to_string();
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.swipe_command(if nudge.is_empty() { None } else { Some(nudge) })
                        .await;
                }
                "next" | "n" => {
                    // An empty send as a command: ask for the next reply
                    // without adding a message. Anything after it steers that
                    // reply like a `/regen` nudge.
                    let nudge = args.to_string();
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.chat_session.next_nudge =
                        if nudge.is_empty() { None } else { Some(nudge) };
                    self.chat_session.next_empty_send = true;
                    self.start_generation(false).await;
                }
                "continue" | "c" => {
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.continue_message().await;
                }
                "undo" | "u" => {
                    // An optional count: `/undo 3` deletes the last three messages.
                    let arg = args.clone();
                    let count = if arg.is_empty() {
                        Some(1)
                    } else {
                        arg.parse::<usize>().ok().filter(|n| *n >= 1)
                    };
                    match count {
                        Some(n) => {
                            self.chat_session.input.clear();
                            self.undo(n).await;
                        }
                        None => {
                            known = false;
                            self.set_status(
                                "usage: /undo [number of messages], e.g. /undo 3",
                                true,
                            );
                        }
                    }
                }
                "new" => {
                    self.chat_session.input.clear();
                    self.new_chat().await;
                }
                "newchat" | "nc" => {
                    self.chat_session.input.clear();
                    self.delete_chat().await;
                }
                "deletebranch" | "db" => {
                    self.chat_session.input.clear();
                    self.delete_branch().await;
                }
                "new-greeting" | "ng" => {
                    self.chat_session.input.clear();
                    self.new_greeting().await;
                }
                "del-greeting" | "dg" => {
                    self.chat_session.input.clear();
                    self.delete_greeting().await;
                }
                "summarize" | "summ" => {
                    self.chat_session.input.clear();
                    self.summarize().await;
                }
                "summarize-prompt" | "summ-prompt" => {
                    // Editing the prompt mid-summary would change the later
                    // passes of the run already under way.
                    if self.still_generating() {
                        return;
                    }
                    self.chat_session.input.clear();
                    self.runtime.open_summarize_prompt = true;
                }
                _ => {
                    if let Some(res) = crate::plugins::hooks::run_plugin_slash_command(
                        self,
                        &head,
                        &args,
                        &full_text,
                    ) {
                        match res {
                            Ok(v) => {
                                self.chat_session.input.clear();
                                plugin_result = Some(v);
                            }
                            Err(e) => {
                                self.chat_session.input.clear();
                                if e.code != tarpi_plugin_protocol::error_code::PLUGIN_ERROR {
                                    self.set_status(format!("/{}: {}", head, e.message), true);
                                }
                            }
                        }
                    } else {
                        known = false;
                        self.set_status(
                            format!("unknown command /{} (try /help)", head),
                            true,
                        );
                    }
                }
            }
            crate::plugins::hooks::command_after(
                self,
                &head,
                &args,
                plugin_result.as_ref(),
            );
            if known {
                self.chat_session.hist.add(&full_text);
            }
            return;
        }

        // The message as typed goes in the history (before the macros below
        // are filled in), for Up / Down in the box.
        if !text.is_empty() {
            self.chat_session.hist.add(&text);
        }
        let pending_attachments = self.chat_session.attachments.take();
        let message = text;
        // ST applies plain regex scripts to stored user input before macro
        // substitution, then fills card macros.
        let message = self.apply_stored_regex_at(&message, true, false, Some(0));
        // Macros ({{user}}, {{char}}, {{roll:1d6}}, ...) are filled in when the
        // message is sent, like the web UI. No stray blank space around it.
        let message = chat::tidy(&prompt::subst_card(
            &message,
            self.runtime.config.user_name(),
            self.runtime.config.persona_text(),
            &self.chat_session.character,
        ));
        self.chat_session.input.clear();
        let mut user_msg = chat::user_message(self.runtime.config.user_name(), &message);
        if !pending_attachments.is_empty() {
            crate::attachment::set_message_attachments(&mut user_msg, &pending_attachments);
        }
        let filtered_msg = crate::plugins::hooks::message_before(
            self,
            serde_json::to_value(&user_msg).unwrap_or_else(|_| serde_json::json!({})),
        );
        let Some(filtered_msg) = filtered_msg else {
            return;
        };
        let user_msg = chat::Message::from_value(filtered_msg);
        let msg_value = serde_json::to_value(&user_msg).unwrap_or(serde_json::Value::Null);
        self.chat_session.chat.push_message(user_msg);
        crate::plugins::hooks::message_after(self, &msg_value);
        self.chat_session.scroll = 0;
        self.save().await;
        self.start_generation(false).await;
        crate::plugins::hooks::submit_after(self, &message);
    }
}

#[cfg(test)]
mod tests {
    use super::super::App;
    use crate::character::Character;
    use crate::chat::{self, ChatState};
    use serde_json::json;

    fn app() -> App {
        let state = ChatState::from_parts(
            "Tarpi.png",
            "Tarpi",
            "Tarpi01",
            chat::ChatMetadata::from(json!({})),
            vec![chat::greeting_message("Tarpi", &["Hello there.".into()])],
        );
        let a = App::for_test(
            json!({}),
            Character {
                name: "Tarpi".into(),
                ..Character::default()
            },
            state,
        );
        let dir = std::env::temp_dir().join(format!(
            "tarpi-commands-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        a.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir));
        a
    }

    #[tokio::test]
    async fn image_command_builds_an_attachment_markdown_draft() {
        let mut a = app();
        a.chat_session
            .input
            .insert_str("/image data:image/png;base64,AAAA dot");
        a.submit().await;
        assert_eq!(
            a.chat_session.input.text,
            "![dot](data:image/png;base64,AAAA) "
        );
        assert!(a
            .ui
            .status
            .as_ref()
            .is_some_and(|s| s.0.contains("image attached")));
    }

    #[tokio::test]
    async fn whitespace_after_the_slash_keeps_the_argument_boundary() {
        let mut a = app();
        a.chat_session
            .input
            .insert_str("/ image data:image/png;base64,AAAA dot");
        a.submit().await;
        assert_eq!(
            a.chat_session.input.text,
            "![dot](data:image/png;base64,AAAA) "
        );
    }

    #[tokio::test]
    async fn invalid_tools_argument_keeps_the_draft() {
        let mut a = app();
        a.chat_session.input.insert_str("/tools bogus");
        a.submit().await;
        assert_eq!(a.chat_session.input.text, "/tools bogus");
        let status = a.ui.status.as_ref().expect("usage status");
        assert!(status.1 && status.0.contains("usage: /tools"), "{status:?}");
    }

    #[tokio::test]
    async fn next_command_asks_for_a_reply_without_adding_a_message() {
        for cmd in ["/next softer", "/n"] {
            let mut a = app();
            let before = a.chat_session.chat.messages().len();
            a.chat_session.input.insert_str(cmd);
            a.submit().await;
            assert_eq!(
                a.chat_session.chat.messages().len(),
                before,
                "{cmd} added a message"
            );
            assert!(
                a.chat_session.input.text.is_empty(),
                "{cmd} left the box full"
            );
            let status =
                a.ui.status
                    .as_ref()
                    .map(|s| s.0.clone())
                    .unwrap_or_default();
            assert!(
                status.contains("no API connection"),
                "{cmd} did not ask for a reply: {status}"
            );
            assert!(a.chat_session.next_nudge.is_none(), "{cmd} kept a nudge");
            assert!(!a.chat_session.next_empty_send, "{cmd} kept empty_send");
        }
    }
}
