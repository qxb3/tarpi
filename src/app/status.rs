//! Small read-only views of the app state (what the title bar and
//! status row show) and the token statistics behind them.

use super::*;

impl App {
    pub fn is_generating(&self) -> bool {
        self.jobs.is_generating()
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Message and token totals shown right of the status line.
    pub fn stats(&self) -> ChatStats {
        self.metrics.stats()
    }

    /// Manual scroll row of the input box, when the wheel moved it.
    pub fn input_scroll(&self) -> Option<usize> {
        self.pointer.input_scroll()
    }

    pub fn mouse_reporting(&self) -> bool {
        self.terminal.mouse()
    }

    pub fn set_touch(&mut self, touch: bool) {
        self.terminal.set_touch(touch);
    }

    pub fn set_max_rows(&mut self, rows: u16) {
        self.terminal.set_max_rows(rows);
    }

    pub fn set_mouse_reporting(&mut self, on: bool) {
        self.terminal.set_mouse(on);
    }

    pub fn spell_enabled(&self) -> bool {
        self.spell.is_on()
    }

    /// The open suggestion menu, if any.
    pub fn spell_menu(&self) -> Option<&SpellMenu> {
        self.spell.menu()
    }

    /// The open card modal and its spell checker as two disjoint mutable
    /// borrows (the modal renderer draws both).
    pub fn card_modal_and_spell_mut(
        &mut self,
        no_spell: bool,
    ) -> (
        Option<&mut crate::cardedit::CardModal>,
        Option<&mut crate::spell::Checker>,
    ) {
        let sp = if no_spell { None } else { self.spell.checker_mut() };
        (self.windows.card_modal_mut(), sp)
    }

    /// Put a suggestion menu up (used by the UI tests).
    #[cfg(test)]
    pub fn set_spell_menu(&mut self, menu: SpellMenu) {
        self.spell.set_menu(menu);
    }

    /// No connection is set, or the backend did not answer the last check.
    pub fn api_down(&self) -> bool {
        self.backend.is_down()
    }

    /// Connection revision for screens opened on top of the chat (`/api`).
    pub fn connection_rev(&self) -> u64 {
        self.backend.rev()
    }

    /// Provider of the active connection, when it has one.
    pub fn api_provider(&self) -> Option<&'static dyn conn::Provider> {
        self.backend.connection().and_then(|c| c.provider())
    }

    /// `api@host:port`: the type and address of the API connection.
    pub fn model_label(&self) -> String {
        self.backend.model_label()
    }

    /// `Name (Title)` of the active persona, for the title bar.
    pub fn persona_label(&self) -> String {
        if self.config.persona_title().trim().is_empty() {
            self.config.user_name().to_string()
        } else {
            format!("{} ({})", self.config.user_name(), self.config.persona_title().trim())
        }
    }

    pub(super) fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error, Instant::now()));
    }

    /// Text and "is error" flag for the bottom status line.
    /// Where the backend can tokenize: only through the standalone connection.
    pub(super) fn token_backend(&self) -> Option<tokens::Backend> {
        let c = self.backend.connection()?;
        // A connection that cannot count tokens keeps the estimate.
        if !c.provider().is_some_and(|p| p.tokenizes(&c.resolved())) {
            return None;
        }
        let api = self.config.api();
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
            conn: self.backend.connection_cloned(),
        })
    }

    /// Hash of everything the prompt is built from (chat and settings).
    pub(super) fn prompt_fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.config.version().hash(&mut h);
        for m in &self.chat.messages {
            chat::is_user(m).hash(&mut h);
            chat::mes(m).hash(&mut h);
        }
        h.finish()
    }

    /// The complete prompt for the current chat as text: system prompt,
    /// character card, persona, examples, formatting and all messages. Not
    /// trimmed to the context window, so the count is the full total.
    pub(super) fn full_prompt_text(&self) -> String {
        // A chars-per-token this large keeps the history trimming from cutting anything.
        const NO_TRIM: f32 = textgen::NO_TRIM;
        let history = self.chat.messages.as_slice();
        let note = Note::from_chat(&self.chat);
        let config = self.config.prompt();
        // Replies are always built by `textgen` now (the standalone
        // connection decides text vs chat messages); anything else shows
        // the bare history.
        match config.api.main_api.as_str() {
            "textgenerationwebui" => {
                textgen::build_prompt(&textgen::TgArgs {
                    config: &config,
                    ch: &self.character,
                    user_name: self.config.user_name(),
                    persona: self.config.persona_text(),
                    persona_position: self.config.persona_position(),
                    note: &note,
                    history,
                    chars_per_token: NO_TRIM,
                    continue_text: None,
                    nudge: None,
                    standalone: crate::lorestore::active_books(&self.character.avatar),
                    card_copied: crate::lorestore::replaces_card_book(&self.character.avatar),
                    preset: self.preset.as_ref(),
                    impersonate: false,
                    regex_engine: Some(&self.regex_engine),
                })
                .prompt
            }
            _ => history
                .iter()
                .map(|m| chat::mes(m))
                .collect::<Vec<_>>()
                .join("\n"),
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
        if let Some(n) = self.jobs.take_reported_pending() {
            self.jobs.record_tokens(self.prompt_fingerprint(), n);
            self.metrics.clear_timer();
        }
        let fp = self.prompt_fingerprint();
        if self.metrics.prompt_for(fp).is_none() {
            let text = self.full_prompt_text();
            self.metrics.store_prompt(fp, text);
        } else if self.metrics.exact_recent() {
            self.metrics.touch();
            return;
        }
        // Exactly the chat the backend counted: its own figure, as reported.
        if let Some((rfp, n)) = self.jobs.reported() {
            if rfp == fp {
                self.metrics.set_stats(ChatStats {
                    messages: self.chat.messages.len(),
                    tokens: n,
                    exact: true,
                });
                return;
            }
        }
        let backend = self.token_backend();
        let t = self.metrics.request(backend.as_ref(), self.chars_per_token);
        self.metrics.set_stats(ChatStats {
            messages: self.chat.messages.len(),
            tokens: t.tokens,
            exact: t.exact,
        });
        // Say why the exact count is not available (once per failure).
        if let Some(e) = self.metrics.take_error() {
            self.set_status(
                format!("token count failed, using the estimate: {}", e),
                true,
            );
        }
    }

    pub fn status_line(&self) -> (String, bool) {
        if let Some(j) = self.jobs.summary_job() {
            let n = j.plan.parts.len();
            let text = if n > 1 {
                format!("summarizing\u{2026} part {}/{} (Esc stops)", j.next + 1, n)
            } else {
                "summarizing\u{2026} (Esc stops)".to_string()
            };
            return (text, false);
        }
        if let Some(started) = self.jobs.import_started() {
            return (format!("importing\u{2026} {}s", started.elapsed().as_secs()), false);
        }
        if let Some((text, is_err, when)) = &self.status {
            if when.elapsed() < Duration::from_secs(10) {
                return (text.clone(), *is_err);
            }
        }
        // A fresh chat with alternate greetings: say how to browse them.
        let greetings = match self.chat.messages.as_slice() {
            [m] if !chat::is_user(m) && !chat::is_generated(m) => {
                chat::swipe_pos(m).filter(|&(_, t)| t > 1)
            }
            _ => None,
        };
        if let Some((cur, total)) = greetings {
            let how = if self.terminal.touch() {
                format!("tap \u{2039}{}/{}\u{203A} to switch greeting", cur + 1, total)
            } else {
                format!("Ctrl+\u{2190}/\u{2192} switch greeting ({}/{})", cur + 1, total)
            };
            return (how, false);
        }
        // A summarized chat: say which branch this is and how to switch.
        if let Some((cur, total)) = self.chat.messages.first().and_then(chat::branch_pos) {
            let how = if self.terminal.touch() {
                format!("tap summary branch {}/{} to switch", cur + 1, total)
            } else {
                format!("Ctrl+\u{2190}/\u{2192} switch summary branch ({}/{})", cur + 1, total)
            };
            return (how, false);
        }
        if self.edit_mode && self.editing.is_none() {
            return (
                "edit mode: click a message to edit \u{b7} Ctrl+E off".to_string(),
                false,
            );
        }
        // Nothing useful to add when idle: the box title already lists the
        // basic keys, and F1 has the rest.
        (String::new(), false)
    }
}