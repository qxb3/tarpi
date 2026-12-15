//! Writing a reply: building the request, streaming it in, and finishing,
//! stopping or continuing it.

use super::*;

impl App {
    /// Snapshot everything the prompt builder reads:
    /// owned clones taken at dispatch; the build itself runs on a lane.
    pub(crate) fn prompt_inputs(
        &self,
        history_end: usize,
        continue_last: bool,
        nudge: Option<String>,
        impersonate: bool,
    ) -> textgen::PromptInputs {
        let history_all = &self.chat.messages[..history_end.min(self.chat.messages.len())];
        let (history, continue_text) = match history_all.split_last() {
            Some((last, rest)) if continue_last => {
                (rest.to_vec(), Some(chat::mes(last).to_string()))
            }
            _ => (history_all.to_vec(), None),
        };
        textgen::PromptInputs {
            settings: self.settings.clone(),
            ch: self.character.clone(),
            user_name: self.user_name.clone(),
            persona: self.persona.clone(),
            persona_position: self.persona_position,
            note: Note::from_chat(&self.chat),
            history,
            chars_per_token: self.chars_per_token,
            continue_text,
            nudge,
            avatar: self.character.avatar.clone(),
            preset: self.preset.clone(),
            impersonate,
            regex_engine: Some(self.regex_engine.clone()),
        }
    }

    /// Dispatch a prompt build to the Prompt lane, stamped.
    /// The result arrives as `UiMsg::PromptReady`; `apply_prompt_ready`
    /// matches it to the pending generation/view by job id.
    pub(super) fn dispatch_prompt_job(&mut self, inputs: textgen::PromptInputs, stamp: Stamp) {
        let Some(inbox) = self.inbox_tx.clone() else {
            return;
        };
        let services = self.services.clone();
        self.prompt_token = Some(self.session.child());
        // Wait (before taking a lane permit, so the engine build itself
        // can progress) for the engine built for this preset revision:
        // a prompt dispatched during the deferred startup compile still
        // gets correct transforms, without blocking the first frame.
        let mut engine_rx = self.engine_watch.subscribe();
        let target_rev = stamp.preset_rev;
        self.session.spawn(async move {
            let mut inputs = inputs;
            {
                let cur = engine_rx.borrow().clone();
                if cur.0 < target_rev {
                    let _ = engine_rx.wait_for(|(rev, _)| *rev >= target_rev).await;
                }
                let ready = engine_rx.borrow().clone();
                if ready.0 >= target_rev {
                    inputs.regex_engine = Some(ready.1);
                }
            }
            let _permit = services
                .lanes
                .acquire(crate::services::Lane::Prompt, &services.stats)
                .await;
            let built = tokio::task::spawn_blocking(move || textgen::build_prompt_owned(&inputs)).await;
            match built {
                Ok(tp) => {
                    let _ = inbox
                        .send(crate::services::UiMsg::PromptReady {
                            stamp,
                            prompt: Box::new(tp),
                        })
                        .await;
                }
                Err(e) => {
                    let _ = inbox
                        .send(crate::services::UiMsg::JobFailed(format!(
                            "prompt build {}",
                            crate::services::describe_join_failure(e)
                        )))
                        .await;
                }
            }
        });
    }

    /// Build the wire request from an already-built prompt.
    fn direct_from_prompt(
        &self,
        c: &conn::Connection,
        tp: &textgen::TgPrompt,
    ) -> anyhow::Result<conn::DirectRequest> {
        let mut req = conn::build_request(c, &tp.prompt, &tp.messages, &tp.stop)?;
        req.guard = tp.guard.clone();
        // Reasoning is only pulled apart under an RP preset (which also
        // decides whether thoughts are shown); without one, `<think>`
        // text stays ordinary reply text exactly as before.
        req.extract_think = self.preset.is_some();
        Ok(req)
    }

    /// Start the HTTP generation for a built prompt (the tail of the
    /// old synchronous `start_generation_mode`).
    fn spawn_generation(
        &mut self,
        direct: conn::DirectRequest,
        replace_last: bool,
        reset: bool,
        continue_from: Option<String>,
        impersonate: bool,
        box_before: String,
    ) {
        self.gen_id += 1;
        let id = self.gen_id;
        let tx = self.gen_tx.clone();
        self.pending_thinking_flipped = false;
        // Session-owned (not a bare spawn): the handle only exists so
        // Esc can abort this one job; panics surface on the tick poll
        // and `conn::run` itself guards the streaming path.
        self.gen_handle = Some(self.session.spawn(conn::run(
            direct,
            id,
            tx,
            self.services.http.clone(),
            Some(self.services.stats.clone()),
        )));
        self.pending = Some(Pending {
            text: String::new(),
            shown: 0,
            queue: std::collections::VecDeque::new(),
            credit: 0.0,
            shown_at: Instant::now(),
            replace_last,
            reset,
            started: chat::now_iso(),
            continue_from,
            summary: false,
            impersonate,
            box_before,
            reasoning: String::new(),
            end: None,
        });
        self.scroll = 0;
        self.status = None;
    }

    /// A Prompt-lane build finished: apply it to the pending generation
    /// or `/prompt` view it was dispatched for (matched by job id), if
    /// its stamp is still current. Returns whether anything consumed it.
    pub(crate) fn apply_prompt_ready(&mut self, stamp: &Stamp, tp: &textgen::TgPrompt) -> bool {
        if let Some(pg) = &self.pending_prompt {
            if pg.stamp.job_id != stamp.job_id {
                return false; // superseded by a newer dispatch; keep waiting for it
            }
            let pg = self.pending_prompt.take().expect("checked above");
            if !self.stamp_current(stamp) {
                self.set_status("superseded prompt dropped", false);
                return true;
            }
            match self.direct_from_prompt(&pg.conn, tp) {
                Ok(direct) => {
                    self.spawn_generation(
                        direct,
                        pg.replace_last,
                        pg.reset,
                        pg.continue_from,
                        pg.impersonate,
                        pg.box_before,
                    );
                }
                Err(e) => self.set_status(format!("{e:#}"), true),
            }
            return true;
        }
        if self
            .pending_prompt_view
            .as_ref()
            .map(|s| s.job_id)
            == Some(stamp.job_id)
        {
            self.pending_prompt_view = None;
            if self.stamp_current(stamp) {
                self.apply_prompt_view(tp);
            }
            return true;
        }
        false
    }

    /// Clean up a finished reply the way the web UI does.
    pub(super) fn clean_reply(&self, text: &str) -> String {
        // The stream is guarded already; this makes sure no control token is
        // ever saved in a message, whatever way the text got here.
        let mut out = chat::tidy(&crate::leakguard::scrub(text));
        if jstr(&self.settings, "main_api") == "textgenerationwebui" {
            let name_prefix = format!("{}:", self.character.name);
            if let Some(rest) = out.strip_prefix(name_prefix.as_str()) {
                out = rest.trim_start().to_string();
            }
            if self.trims_sentences() {
                out = textgen::trim_to_end_sentence(&out);
            }
        }
        out
    }

    /// How fast a streaming reply is drawn, in streamed tokens per second
    /// (`streaming_speed` in `/formatting`; 0 = as fast as it arrives).
    /// Display only: the received text is never held back from saving.
    pub(super) fn streaming_speed(&self) -> usize {
        let null = Value::Null;
        let pu = self.settings.get("power_user").unwrap_or(&null);
        ji64(pu, "streaming_speed", 0).clamp(0, 9999) as usize
    }

    pub(super) fn trims_sentences(&self) -> bool {
        let null = Value::Null;
        let pu = self.settings.get("power_user").unwrap_or(&null);
        pu.get("context")
            .map(|c| jbool(c, "trim_sentences", false))
            .unwrap_or(false)
            || jbool(pu, "trim_sentences", false)
    }

    /// The old text plus the new chunk, or `None` when nothing was added.
    pub(super) fn clean_continuation(&self, orig: &str, chunk: &str) -> Option<String> {
        let chunk = crate::leakguard::scrub(chunk);
        if chunk.trim().is_empty() {
            return None;
        }
        // A model that echoes the original anyway (asked to continue with
        // the partial in context, it simply repeats it): drop the
        // repeated original so the join does not duplicate it. A chunk
        // that is only the repetition adds nothing.
        let repeated = orig.trim();
        let chunk = match chunk.trim_start().strip_prefix(repeated) {
            Some(rest) => rest.to_string(),
            None => chunk,
        };
        if chunk.trim().is_empty() {
            return None;
        }
        let mut out = chat::join_continuation(orig, &chunk);
        if jstr(&self.settings, "main_api") == "textgenerationwebui" && self.trims_sentences() {
            out = textgen::trim_to_end_sentence(&out);
        }
        Some(out)
    }

    /// Whether reasoning is kept and shown: under a file RP preset,
    /// its `show_thoughts`; with no preset — or the built-in `none`
    /// preset, which is the classic prompt in preset clothing —
    /// provider-reported reasoning is kept and shown per the
    /// thinking-display setting (it must not vanish just because no
    /// file preset is active).
    pub(super) fn show_reasoning(&self) -> bool {
        match &self.preset {
            Some(p) if p.id != crate::preset::NONE_ID => p.show_thoughts,
            _ => true,
        }
    }

    /// An impersonation is in flight (its prompt is still building, or
    /// its stream is running): the input box belongs to it until it
    /// lands, so typing there is disabled (Esc still stops it).
    pub(crate) fn impersonating(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.impersonate)
            || self
                .pending_prompt
                .as_ref()
                .is_some_and(|pg| pg.impersonate)
    }

    /// Stream the revealed impersonation straight into the input box as
    /// it arrives (scrubbed, with the `Name:` prefix the model may add
    /// stripped, cursor at the end). The final clean in
    /// `finish_generation` remains authoritative.
    pub(super) fn sync_impersonate_box(&mut self) {
        let Some(shown) = self
            .pending
            .as_ref()
            .filter(|p| p.impersonate)
            .map(|p| p.shown_text().to_string())
        else {
            return;
        };
        let mut text = crate::leakguard::scrub(&shown);
        let user_prefix = format!("{}:", self.user_name);
        if let Some(rest) = text.strip_prefix(&user_prefix) {
            text = rest.trim_start().to_string();
        }
        self.input.clear();
        self.input.insert_str(&text);
        self.input.enter_insert();
    }

    /// `/impersonate`: write the user's next message for them (into the
    /// input box, never into the chat). The prompt comes from the active
    /// preset when it carries one, else the built-in default — no preset
    /// is required.
    pub(super) async fn start_impersonate(&mut self) {
        if self.is_generating() {
            self.set_status("still generating \u{2014} press Esc to stop it first", false);
            return;
        }
        if self.editing.is_some() {
            self.set_status(
                "finish editing first (Enter save \u{b7} Esc cancel)",
                false,
            );
            return;
        }
        self.next_impersonate = true;
        self.start_generation_mode(false, false, false).await;
    }

    pub(super) async fn start_generation(&mut self, replace_last: bool) {
        self.start_generation_mode(replace_last, false, false).await;
    }

    pub(super) async fn start_generation_mode(&mut self, replace_last: bool, continue_last: bool, reset: bool) {
        // A nudge belongs to this one call, whether or not it gets to run.
        let nudge = self.next_nudge.take();
        let impersonate = std::mem::take(&mut self.next_impersonate);
        if self.is_generating() {
            return;
        }
        if self.editing.is_some() {
            self.set_status(
                "finish editing first (Enter save \u{b7} Esc cancel)",
                false,
            );
            return;
        }
        self.refresh_settings().await;
        let history_end = if replace_last {
            self.chat.messages.len().saturating_sub(1)
        } else {
            self.chat.messages.len()
        };

        let continue_from = if continue_last {
            self.chat.messages.last().map(|m| chat::mes(m).to_string())
        } else {
            None
        };
        // `/impersonate` streams into the box live from here on; remember
        // what was in it so a failed or empty impersonation can put the
        // draft back untouched.
        let box_before = if impersonate {
            self.input.text.clone()
        } else {
            String::new()
        };
        // Replies come only from the standalone connection (`/api`).
        let Some(c) = self.conn.clone() else {
            self.set_status(NO_CONNECTION, true);
            return;
        };
        // the prompt is built on the Prompt lane from an owned
        // snapshot, stamped; generation starts when the result lands
        // (`apply_prompt_ready`). Without an inbox (tests), build inline.
        if self.inbox_tx.is_none() {
            if self.engine_deferred {
                self.refresh_regex_engine();
            }
            let inputs = self.prompt_inputs(history_end, continue_last, nudge, impersonate);
            let tp = textgen::build_prompt_owned(&inputs);
            match self.direct_from_prompt(&c, &tp) {
                Ok(direct) => self.spawn_generation(
                    direct,
                    replace_last,
                    reset,
                    continue_from,
                    impersonate,
                    box_before,
                ),
                Err(e) => self.set_status(format!("{e:#}"), true),
            }
            return;
        }
        let stamp = self.stamp();
        let inputs = self.prompt_inputs(history_end, continue_last, nudge, impersonate);
        self.pending_prompt = Some(PendingGen {
            stamp,
            conn: c,
            replace_last,
            reset,
            continue_from,
            impersonate,
            box_before,
        });
        self.dispatch_prompt_job(inputs, stamp);
    }

    /// Ctrl+K, `/continue` or `/c`: let the model keep writing the last reply.
    pub(super) async fn continue_message(&mut self) {
        if self.one_shot_blocks("continue") {
            return;
        }
        if self.is_generating() {
            return;
        }
        let ok = self
            .chat
            .messages
            .last()
            .map(|m| !chat::is_user(m) && !chat::is_system(m))
            .unwrap_or(false);
        if !ok {
            self.set_status(
                "nothing to continue \u{2014} the last message isn't a reply",
                false,
            );
            return;
        }
        // Closers are display-only now, so a stored reply ends as the
        // model left it (open markers and all) and needs no unwinding.
        // Legacy chats saved by older builds carry a closer tarpi itself
        // appended at finish: take that off so the continuation carries
        // on inside the prose instead of after a synthetic closer the
        // model never wrote.
        if let Some(m) = self.chat.messages.last_mut() {
            let text = chat::mes(m).to_string();
            let stripped = prose::strip_added_closer(&text).to_string();
            if stripped.len() != text.len() {
                chat::set_text(m, &stripped);
            }
        }
        self.start_generation_mode(false, true, false).await;
    }

    pub async fn on_gen_event(&mut self, msg: GenMsg) {
        let (id, ev) = msg;
        if id != self.gen_id || self.pending.is_none() {
            return; // stale event from a stopped generation
        }
        match ev {
            GenEvent::Chunk(t, tokens) => {
                let tps = self.streaming_speed();
                let now = Instant::now();
                if let Some(p) = self.pending.as_mut() {
                    p.push_chunk(&t, tokens);
                    if !p.summary {
                        p.reveal(tps, now);
                    }
                }
                self.sync_impersonate_box();
            }
            GenEvent::Reason(t) => {
                if let Some(p) = self.pending.as_mut() {
                    if !p.summary {
                        p.reasoning.push_str(&t);
                    }
                }
            }
            GenEvent::Usage(u) => {
                // The backend says how long the prompt was and how long the
                // reply is: that is the chat's size, as the backend counts it.
                // (A summary pass is about other text.)
                if self.pending.as_ref().is_some_and(|p| !p.summary) {
                    self.reported_pending = Some(u.prompt_tokens + u.completion_tokens);
                }
            }
            GenEvent::Done => self.end_generation(Outcome::Done).await,
            GenEvent::Error(e) => self.end_generation(Outcome::Failed(e)).await,
        }
    }

    /// The stream ended. If the display throttle (`streaming_speed`) still
    /// has chunks to show, the finish waits: the outcome is parked on the
    /// pending reply and the ticks draw the rest out at the set speed
    /// before the reply is completed (and saved) — the end of the stream
    /// does not dump the whole message on screen at once. Esc
    /// (`cancel_generation`) still finishes at once, keeping everything
    /// received. A summary is not drawn while it streams, so it never waits.
    pub(super) async fn end_generation(&mut self, outcome: Outcome) {
        let lagging = self.streaming_speed() > 0
            && self
                .pending
                .as_ref()
                .is_some_and(|p| !p.summary && !p.queue.is_empty());
        if lagging {
            if let Some(p) = self.pending.as_mut() {
                p.end = Some(outcome);
            }
            return;
        }
        self.finish_generation(outcome).await;
    }

    pub(super) async fn cancel_generation(&mut self) {
        // A prompt build still in flight is dropped with the generation.
        if let Some(tok) = self.prompt_token.take() {
            tok.cancel();
        }
        self.pending_prompt = None;
        self.pending_prompt_view = None;
        if let Some(h) = self.gen_handle.take() {
            h.abort();
        }
        // Any events still in flight belong to the old id and will be ignored.
        self.gen_id += 1;
        self.finish_generation(Outcome::Stopped).await;
    }

    /// Attach this reply's reasoning to the last message (the current
    /// swipe), per the preset's `show_thoughts`. Without a preset,
    /// reasoning is never extracted, so nothing is touched.
    fn attach_reasoning(&mut self, reasoning: &str) {
        if self.preset.is_none() {
            return;
        }
        let value = if self.show_reasoning() && !reasoning.trim().is_empty() {
            Some(reasoning)
        } else {
            None
        };
        if let Some(m) = self.chat.messages.last_mut() {
            chat::set_reasoning(m, value);
        }
    }

    /// Carry a during-stream thinking flip onto the finished message.
    fn transfer_thinking_flip(&mut self, flipped: bool) {
        if flipped && !self.chat.messages.is_empty() {
            let idx = self.chat.messages.len() - 1;
            self.thinking_toggled.insert(idx);
        }
    }

    pub(super) async fn finish_generation(&mut self, outcome: Outcome) {
        let Some(p) = self.pending.take() else {
            return;
        };
        // A thinking flip made while the reply streamed applies to the
        // finished message (its index is the last message in both the
        // new-reply and continuation paths below).
        let thinking_flipped = std::mem::take(&mut self.pending_thinking_flipped);
        self.gen_handle = None;

        if p.summary {
            self.finish_summary_pass(p, outcome).await;
            return;
        }

        if p.impersonate {
            // The user's would-be message: streamed into the input box
            // live (see `sync_impersonate_box`), never into the chat (and
            // never saved). What lands here is the final clean of the
            // whole text; a failure or an empty return puts back the
            // draft that was in the box when impersonation was asked for.
            let mut text = self.clean_reply(&p.text);
            let user_prefix = format!("{}:", self.user_name);
            if let Some(rest) = text.strip_prefix(&user_prefix) {
                text = rest.trim_start().to_string();
            }
            let restore = |this: &mut Self| {
                this.input.clear();
                this.input.insert_str(&p.box_before);
            };
            match outcome {
                Outcome::Done if !text.is_empty() => {
                    self.input.clear();
                    self.input.insert_str(&text);
                    self.input.enter_insert();
                    self.set_status(
                        "impersonation in the box \u{2014} edit and Enter to send",
                        false,
                    );
                }
                Outcome::Done => {
                    restore(self);
                    self.set_status("the model returned an empty impersonation", true)
                }
                Outcome::Stopped if !text.is_empty() => {
                    self.input.clear();
                    self.input.insert_str(&text);
                    self.input.enter_insert();
                    self.set_status("stopped (partial impersonation in the box)", false);
                }
                Outcome::Stopped => {
                    restore(self);
                    self.set_status("stopped", false);
                }
                Outcome::Failed(e) => {
                    restore(self);
                    self.set_status(format!("generation failed: {}", e), true)
                }
            }
            return;
        }

        if let Some(orig) = p.continue_from.as_deref() {
            match self.clean_continuation(orig, &p.text) {
                None => match outcome {
                    Outcome::Done => self.set_status("the model had nothing to add", true),
                    Outcome::Stopped => self.set_status("stopped", false),
                    Outcome::Failed(e) => {
                        self.set_status(format!("generation failed: {}", e), true)
                    }
                },
                Some(new_text) => {
                    // Stored exactly as joined: any closer the model
                    // still owes is display-only (see `close_for_display`
                    // while streaming), never appended here to be sent
                    // back on the next prompt or continuation.
                    let finished = chat::now_iso();
                    if let Some(m) = self.chat.messages.last_mut() {
                        chat::set_text(m, &new_text);
                        chat::touch_finished(m, &finished);
                    }
                    // A continuation's thoughts join the reply's earlier ones.
                    let old_reasoning = self
                        .chat
                        .messages
                        .last()
                        .and_then(chat::reasoning_of)
                        .map(str::to_string);
                    let merged = match old_reasoning {
                        Some(old) if !old.is_empty() && !p.reasoning.trim().is_empty() => {
                            format!("{old}\n\n{}", p.reasoning)
                        }
                        _ => p.reasoning.clone(),
                    };
                    self.attach_reasoning(&merged);
                    self.transfer_thinking_flip(thinking_flipped);
                    match outcome {
                        Outcome::Done => {}
                        Outcome::Stopped => {
                            self.set_status("stopped (partial continuation kept)", false)
                        }
                        Outcome::Failed(e) => self.set_status(
                            format!("interrupted: {} (partial continuation kept)", e),
                            true,
                        ),
                    }
                    self.save().await;
                }
            }
            return;
        }

        // Stored exactly as cleaned: markers still open are closed for
        // display only (colours while streaming), never appended here —
        // a synthetic closer in the saved text would be sent back to
        // the model as if it wrote it.
        let text = self.clean_reply(&p.text);

        if text.is_empty() {
            match outcome {
                Outcome::Done => self.set_status("the model returned an empty reply", true),
                Outcome::Stopped => self.set_status("stopped", false),
                Outcome::Failed(e) => self.set_status(format!("generation failed: {}", e), true),
            }
            return;
        }

        let finished = chat::now_iso();
        let last_is_assistant = self
            .chat
            .messages
            .last()
            .map(|m| !chat::is_user(m))
            .unwrap_or(false);
        if p.replace_last && last_is_assistant {
            if let Some(m) = self.chat.messages.last_mut() {
                if p.reset {
                    chat::reset_swipes(m, &text, &self.model, &p.started, &finished);
                } else {
                    chat::add_swipe(m, &text, &self.model, &p.started, &finished);
                }
            }
        } else {
            self.chat.messages.push(chat::assistant_message(
                &self.character.name,
                &text,
                &self.model,
                &p.started,
                &finished,
            ));
        }

        self.attach_reasoning(&p.reasoning);
        self.transfer_thinking_flip(thinking_flipped);

        match outcome {
            Outcome::Done => {}
            Outcome::Stopped => self.set_status("stopped (partial reply kept)", false),
            Outcome::Failed(e) => {
                self.set_status(format!("interrupted: {} (partial reply kept)", e), true)
            }
        }
        self.save().await;
    }
}
