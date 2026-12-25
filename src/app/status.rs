//! Small read-only views of the app state (what the title bar and
//! status row show) and the token statistics behind them.

use super::chat;
use super::conn;
use super::textgen;
use super::tokens;
use super::App;
use super::ChatStats;
use super::DefaultHasher;
use super::Duration;
use super::Instant;
use super::Note;
use super::SpellMenu;
use std::hash::{Hash, Hasher};

impl App {
    pub fn is_generating(&self) -> bool {
        self.runtime.jobs.is_generating()
    }

    pub fn is_editing(&self) -> bool {
        self.chat_session.editing.is_some()
    }

    /// Message and token totals shown right of the status line.
    pub fn stats(&self) -> ChatStats {
        self.runtime.metrics.stats()
    }

    /// Manual scroll row of the input box, when the wheel moved it.
    pub fn input_scroll(&self) -> Option<usize> {
        self.ui.pointer.input_scroll()
    }

    pub fn mouse_reporting(&self) -> bool {
        self.ui.terminal.mouse()
    }

    pub fn set_touch(&mut self, touch: bool) {
        self.ui.terminal.set_touch(touch);
    }

    pub fn set_max_rows(&mut self, rows: u16) {
        self.ui.terminal.set_max_rows(rows);
    }

    pub fn set_mouse_reporting(&mut self, on: bool) {
        self.ui.terminal.set_mouse(on);
    }

    pub fn spell_enabled(&self) -> bool {
        self.ui.spell.is_on()
    }

    /// The open suggestion menu, if any.
    pub fn spell_menu(&self) -> Option<&SpellMenu> {
        self.ui.spell.menu()
    }

    /// Put a suggestion menu up (used by the UI tests).
    #[cfg(test)]
    pub fn set_spell_menu(&mut self, menu: SpellMenu) {
        self.ui.spell.set_menu(menu);
    }

    /// No connection is set, or the backend did not answer the last check.
    pub fn api_down(&self) -> bool {
        self.runtime.backend.is_down()
    }

    /// Connection revision for screens opened on top of the chat (`/api`).
    pub fn connection_rev(&self) -> u64 {
        self.runtime.backend.rev()
    }

    /// Provider of the active connection, when it has one.
    pub fn api_provider(&self) -> Option<&'static dyn conn::Provider> {
        self.runtime.backend.connection().and_then(|c| c.provider())
    }

    /// Just the backend kind (`llamacpp`, `openai`, ...) for the quiet header.
    pub fn backend_label(&self) -> String {
        self.runtime.backend.label().to_string()
    }

    pub(super) fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.ui.status = Some((msg.into(), is_error, Instant::now()));
    }

    /// Text and "is error" flag for the bottom status line.
    /// Where the backend can tokenize: only through the standalone connection.
    pub(super) fn token_backend(&self) -> Option<tokens::Backend> {
        let c = self.runtime.backend.connection()?;
        // A connection that cannot count tokens keeps the estimate.
        if !c.provider().is_some_and(|p| p.tokenizes(&c.resolved())) {
            return None;
        }
        let api = self.runtime.config.api();
        if !api.is_textgen() {
            return None;
        }
        let api_type = api.textgen_type.clone();
        let server = api.server_url.clone();
        if api_type.is_empty() || server.is_empty() {
            return None;
        }
        let model = api.model.clone();
        Some(tokens::Backend {
            api_type,
            server,
            model,
            conn: self.runtime.backend.connection_cloned(),
        })
    }

    /// Hash of everything the prompt is built from (chat and settings).
    /// Keyed on the chat/config revisions instead of re-hashing every
    /// message's text on every tick (a chat with inline base64 images
    /// made that megabytes of hashing every 400 ms).
    pub(super) fn prompt_fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.runtime.config.version().hash(&mut h);
        let chat = &self.chat_session.chat;
        chat.instance().hash(&mut h);
        chat.revision().hash(&mut h);
        chat.avatar().hash(&mut h);
        chat.file().hash(&mut h);
        chat.messages().len().hash(&mut h);
        h.finish()
    }

    /// The complete prompt for the current chat as text: system prompt,
    /// character card, persona, examples, formatting and all messages. Not
    /// trimmed to the context window, so the count is the full total.
    /// The complete prompt as text plus its structured chat messages (empty
    /// for text-completion kinds). Keeping both lets the token actor ask
    /// profiles with message-count endpoints for an exact template-aware count.
    pub(super) fn full_prompt_payload(&self) -> (String, Vec<crate::prompt::ChatMsg>) {
        // A chars-per-token this large keeps the history trimming from cutting anything.
        const NO_TRIM: f32 = textgen::NO_TRIM;
        let history = self.chat_session.chat.messages();
        let note = Note::from_chat(&self.chat_session.chat);
        let config = self.runtime.config.prompt();
        // Replies are always built by `textgen` now (the standalone
        // connection decides text vs chat messages); anything else shows
        // the bare history.
        match config.api.main_api.as_str() {
            "textgenerationwebui" => {
                let built = textgen::build_prompt(&textgen::TgArgs {
                    config,
                    ch: &self.chat_session.character,
                    user_name: self.runtime.config.user_name(),
                    persona: self.runtime.config.persona_text(),
                    persona_position: self.runtime.config.persona_position(),
                    note: &note,
                    history,
                    chars_per_token: NO_TRIM,
                    continue_text: None,
                    nudge: None,
                    standalone: self
                        .runtime
                        .services
                        .root()
                        .lorebooks_dir()
                        .map(|d| {
                            crate::lorestore::active_books_in(
                                &d,
                                &self.chat_session.character.avatar,
                            )
                        })
                        .unwrap_or_default(),
                    card_copied: crate::lorestore::replaces_card_book(
                        &self.chat_session.character.avatar,
                    ),
                    preset: self.chat_session.preset.as_ref(),
                    impersonate: false,
                    regex_engine: Some(&self.chat_session.regex_engine),
                    local_variables: self.chat_session.chat.header().variables(),
                    global_variables: self.runtime.config.global_variables().to_vec(),
                    dry_run: true,
                    gen_type: "normal",
                    media: None,
                    vision: self
                        .runtime
                        .backend
                        .connection()
                        .is_some_and(|c| c.supports_image_input()),
                    lore_state: crate::lorebook::LoreState::default().into(),
                    empty_send: false,
                    tool_schema_chars: 0,
                });
                (built.prompt, built.messages)
            }
            _ => (
                history.iter().map(chat::mes).collect::<Vec<_>>().join("\n"),
                Vec::new(),
            ),
        }
    }

    /// Recount the totals. The prompt is rebuilt only when the chat or the
    /// settings changed; its token count is exact once the backend has
    /// counted it, and the characters / `chars_per_token` estimate until then.
    /// Nothing is recounted while a reply is being generated (see below).
    pub(super) fn update_stats(&mut self) {
        // While a reply (or a summary pass) streams, the totals stay as they
        // were: no estimate (`~`) flickers in and no tokenizer request is
        // made. They are recounted on the first tick after the stream ends.
        if self.is_generating() {
            return;
        }
        // The reply is in the chat now: the backend's count belongs to it.
        if let Some(n) = self.runtime.jobs.take_reported_pending() {
            self.runtime
                .jobs
                .record_tokens(self.prompt_fingerprint(), n);
            self.runtime.metrics.clear_timer();
        }
        let fp = self.prompt_fingerprint();
        if self.runtime.metrics.prompt_for(fp).is_none() {
            let (text, messages) = self.full_prompt_payload();
            self.runtime.metrics.store_prompt(fp, text, messages);
        } else if self.runtime.metrics.exact_recent() {
            self.runtime.metrics.touch();
            return;
        }
        // Exactly the chat the backend counted: its own figure, as reported.
        if let Some((rfp, n)) = self.runtime.jobs.reported() {
            if rfp == fp {
                self.runtime.metrics.set_stats(ChatStats {
                    messages: self.chat_session.chat.messages().len(),
                    tokens: n,
                    exact: true,
                });
                return;
            }
        }
        let backend = self.token_backend();
        let t = self
            .runtime
            .metrics
            .request(backend.as_ref(), self.runtime.chars_per_token);
        self.runtime.metrics.set_stats(ChatStats {
            messages: self.chat_session.chat.messages().len(),
            tokens: t.tokens,
            exact: t.exact,
        });
        // Say why the exact count is not available (once per failure).
        if let Some(e) = self.runtime.metrics.take_error() {
            self.set_status(
                format!("token count failed, using the estimate: {}", e),
                true,
            );
        }
    }

    pub fn status_line(&self) -> (String, bool) {
        if let Some(j) = self.runtime.jobs.summary_job() {
            let n = j.plan.parts.len();
            let stop = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            let text = if n > 1 {
                format!(
                    "summarizing\u{2026} part {}/{} ({stop} stops)",
                    j.next + 1,
                    n
                )
            } else {
                format!("summarizing\u{2026} ({stop} stops)")
            };
            return (text, false);
        }
        if let Some(started) = self.runtime.jobs.import_started() {
            return (
                format!("importing\u{2026} {}s", started.elapsed().as_secs()),
                false,
            );
        }
        if let Some((text, is_err, when)) = &self.ui.status {
            if when.elapsed() < Duration::from_secs(10) {
                return (text.clone(), *is_err);
            }
        }
        // A fresh chat with alternate greetings: say how to browse them.
        let greetings = match self.chat_session.chat.messages() {
            [m] if !chat::is_user(m) && !chat::is_generated(m) => {
                chat::swipe_pos(m).filter(|&(_, t)| t > 1)
            }
            _ => None,
        };
        if let Some((cur, total)) = greetings {
            let how = if self.ui.terminal.touch() {
                format!(
                    "tap \u{2039}{}/{}\u{203A} to switch greeting",
                    cur + 1,
                    total
                )
            } else {
                let prev = self
                    .chat_session
                    .keybinds
                    .compact(crate::keybinds::Action::SwipePrev);
                let next = self
                    .chat_session
                    .keybinds
                    .compact(crate::keybinds::Action::SwipeNext);
                format!("{prev} / {next} switch greeting ({}/{})", cur + 1, total)
            };
            return (how, false);
        }
        // A summarized chat: say which branch this is and how to switch.
        if let Some((cur, total)) = self
            .chat_session
            .chat
            .messages()
            .first()
            .and_then(chat::branch_pos)
        {
            let how = if self.ui.terminal.touch() {
                format!("tap summary branch {}/{} to switch", cur + 1, total)
            } else {
                let prev = self
                    .chat_session
                    .keybinds
                    .compact(crate::keybinds::Action::BranchPrev);
                let next = self
                    .chat_session
                    .keybinds
                    .compact(crate::keybinds::Action::BranchNext);
                format!(
                    "{prev} / {next} switch summary branch ({}/{})",
                    cur + 1,
                    total
                )
            };
            return (how, false);
        }
        // Nothing useful to add when idle: the box title already lists the
        // basic keys, and F1 has the rest.
        (String::new(), false)
    }
}
