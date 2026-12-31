//! Writing a reply: building the request, streaming it in, and finishing,
//! stopping or continuing it.

use super::chat;
use super::conn;
use super::textgen;
use super::App;
use super::GenEvent;
use super::GenMsg;
use super::Instant;
use super::Note;
use super::Outcome;
use super::Pending;
use super::PendingGen;
use super::Stamp;
use super::NO_CONNECTION;

/// Append one guard output delta to an impersonation's accumulated
/// text, stripping a leading `Name:` prefix once the first output
/// decides whether it is there (it may arrive split across chunks).
fn push_imp_delta(imp: &mut super::types::ImpState, delta: &str, prefix: &str) {
    if imp.prefix_done {
        imp.text.push_str(delta);
        return;
    }
    imp.prefix_buf.push_str(delta);
    if let Some(rest) = imp.prefix_buf.strip_prefix(prefix) {
        let rest = rest.trim_start().to_string();
        imp.text.push_str(&rest);
        imp.prefix_buf.clear();
        imp.prefix_done = true;
    } else if !prefix.starts_with(&imp.prefix_buf) {
        let held = std::mem::take(&mut imp.prefix_buf);
        imp.text.push_str(&held);
        imp.prefix_done = true;
    }
}

/// Whether the last non-system message of a prompt history is the character's
/// (so an empty turn needs `send_if_empty` / the chat-completion cue).
fn history_ends_on_character(history: &[chat::Message]) -> bool {
    history
        .iter()
        .rev()
        .find(|m| !chat::is_system(m) && !chat::is_tool_result(m) && !chat::has_tool_calls(m))
        .is_some_and(|m| !chat::is_user(m))
}

impl App {
    /// Effective tool-calling switch for this chat: per-chat `/tools`
    /// override when present, otherwise `tools.enabled` from config.yaml.
    pub(crate) fn tools_enabled(&self) -> bool {
        self.chat_session
            .chat
            .header()
            .tools_override()
            .unwrap_or(self.chat_session.tools.enabled)
    }

    /// Drop the live turn-local tool trace and reset loop state (a finished
    /// turn's display trace is kept until the next turn starts).
    pub(super) fn reset_tool_turn(&mut self) {
        self.chat_session.chat.remove_tool_traces();
        self.chat_session.pending_ask = None;
        self.chat_session.tool_turn_active = false;
        self.chat_session.tool_replace_last = false;
        self.chat_session.tool_reset = false;
        self.chat_session.tool_gen_type = None;
        self.chat_session.tool_rounds = 0;
    }

    /// Abort an in-flight tool follow-up cleanly: remove the turn-local trace
    /// and tell the user instead of leaving a dangling tool turn.
    fn abort_tool_turn(&mut self, msg: impl Into<String>) {
        self.reset_tool_turn();
        self.set_status(msg.into(), true);
    }

    /// Snapshot everything the prompt builder reads:
    /// owned clones taken at dispatch; the build itself runs on a lane.
    pub(crate) fn prompt_inputs(
        &self,
        history_end: usize,
        continue_last: bool,
        nudge: Option<String>,
        impersonate: bool,
        empty_send: bool,
    ) -> textgen::PromptInputs {
        let all = self.chat_session.chat.messages();
        let end = history_end.min(all.len());
        // While a tool follow-up is active, its trace rows are live context.
        // On a regenerate follow-up the original assistant sits just before
        // the trailing trace and stays excluded from the history (the trace
        // itself is appended after the base slice). Outside an active tool
        // turn, trace rows are display-only and never replayed.
        let mut history_all: Vec<chat::Message> =
            if self.chat_session.tool_turn_active && !self.chat_session.tool_replace_last {
                all[..end].to_vec()
            } else {
                all[..end]
                    .iter()
                    .filter(|m| !chat::is_tool_trace(m))
                    .cloned()
                    .collect()
            };
        if self.chat_session.tool_turn_active && self.chat_session.tool_replace_last {
            if let Some(start) = self.chat_session.chat.trailing_tool_trace_start() {
                history_all.extend_from_slice(&all[start..]);
            }
        }
        let (history, continue_text) = match history_all.split_last() {
            Some((last, rest)) if continue_last => {
                (rest.to_vec(), Some(chat::mes(last).to_string()))
            }
            _ => (history_all.to_vec(), None),
        };
        let gen_type = if continue_text.is_some() {
            "continue"
        } else if impersonate {
            "impersonate"
        } else {
            "normal"
        };
        textgen::PromptInputs {
            config: self.runtime.config.prompt().clone(),
            ch: self.chat_session.character.clone(),
            user_name: self.runtime.config.user_name().to_string(),
            persona: self.runtime.config.persona_text().to_string(),
            persona_position: self.runtime.config.persona_position(),
            note: Note::from_chat(&self.chat_session.chat),
            history,
            chars_per_token: self.runtime.chars_per_token,
            continue_text,
            nudge,
            avatar: self.chat_session.character.avatar.clone(),
            preset: self.chat_session.preset.clone(),
            impersonate,
            regex_engine: Some(self.chat_session.regex_engine.clone()),
            local_variables: self.chat_session.chat.header().variables(),
            global_variables: self.runtime.config.global_variables().to_vec(),
            dry_run: false,
            gen_type: gen_type.to_string(),
            media: std::collections::HashMap::new(),
            vision: self
                .runtime
                .backend
                .connection()
                .is_some_and(|c| c.supports_image_input()),
            lore_state: self.chat_session.chat.header().lore_state(),
            empty_send,
            tool_schema_chars: if self.tools_enabled() {
                crate::tools::schema_chars(&crate::plugins::tools::active_tool_specs(
                    &self.runtime.services,
                ))
            } else {
                0
            },
            // Loaded in the prompt worker so the UI thread never blocks on
            // embeddings.yaml for a message.
            embedding_config: None,
            semantic: None,
            semantic_memory: None,
        }
    }

    /// Dispatch a prompt build to the Prompt lane, stamped.
    /// The result arrives as `UiMsg::PromptReady`; `apply_prompt_ready`
    /// matches it to the pending generation/view by job id.
    pub(super) fn dispatch_prompt_job(&mut self, inputs: textgen::PromptInputs, stamp: Stamp) {
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            return;
        };
        let services = self.runtime.services.clone();
        let prompt_token = self.runtime.session.child();
        self.runtime.jobs.set_prompt_token(prompt_token.clone());
        // Wait (before taking a lane permit, so the engine build itself
        // can progress) for the engine built for this preset revision:
        // a prompt dispatched during the deferred startup compile still
        // gets correct transforms, without blocking the first frame.
        let mut engine_rx = self.chat_session.engine_watch.subscribe();
        let target_rev = stamp.preset_rev;
        self.runtime.session.spawn(async move {
            let work = async move {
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
                let embedding_cfg = match inputs.embedding_config.clone() {
                    Some(cfg) => cfg,
                    None => crate::embeddings::load_config_in(&services.root()),
                };
                let vm = embedding_cfg
                    .memory_ready()
                    .then(|| crate::config::load_vector_memory_in(&services.root()));
                let memory_embeddings = vm.as_ref().is_some_and(|vm| vm.enabled && vm.results > 0);
                let mut embedding_error = None;
                // For `/prompt` this runs in the background after the local
                // preview is already on screen; the finished semantic prompt
                // is cached for that prompt state.
                if embedding_cfg.ready() || memory_embeddings {
                    let history = crate::embeddings::probe_history(
                        &inputs.history,
                        embedding_cfg.lorebooks.query_mode,
                        inputs.continue_text.as_deref(),
                        inputs.empty_send,
                    );
                    let probe = crate::embeddings::EmbeddingProbe {
                        avatar: inputs.avatar.clone(),
                        ch: inputs.ch.clone(),
                        user_name: inputs.user_name.clone(),
                        persona: inputs.persona.clone(),
                        history,
                        continue_text: inputs.continue_text.clone(),
                        empty_send: inputs.empty_send,
                    };
                    let lore_fut = crate::embeddings::prepare(&services, &embedding_cfg, probe);
                    let memory_fut = async {
                        if memory_embeddings {
                            if let Some(vm) = vm.as_ref() {
                                return crate::embeddings::prepare_memory(
                                    &services,
                                    &embedding_cfg,
                                    vm,
                                    &inputs.history,
                                    inputs.continue_text.as_deref(),
                                )
                                .await;
                            }
                        }
                        Ok(None)
                    };
                    let (lore_res, memory_res) = tokio::join!(lore_fut, memory_fut);
                    match lore_res {
                        Ok(semantic) => inputs.semantic = semantic,
                        Err(e) => embedding_error = Some(e),
                    }
                    match memory_res {
                        Ok(memory) => inputs.semantic_memory = memory,
                        Err(e) => {
                            if embedding_error.is_none() {
                                embedding_error = Some(e);
                            }
                        }
                    }
                }
                let prefetch = inputs
                    .preset
                    .as_ref()
                    .map(|p| (p.media_inlining, p.request_images))
                    .unwrap_or((false, false));
                if prefetch.0 && prefetch.1 && inputs.vision {
                    let mut sources: Vec<String> = Vec::new();
                    let mut add_text = |text: &str| {
                        for im in crate::media::parse_images(text) {
                            if crate::media::is_remote(&im.src)
                                && sources.len() < crate::media::MAX_IMAGES
                                && !sources.contains(&im.src)
                            {
                                sources.push(im.src);
                            }
                        }
                    };
                    if let Some(t) = &inputs.continue_text {
                        add_text(t);
                    }
                    for m in inputs.history.iter().rev() {
                        add_text(chat::mes(m));
                    }
                    for t in [
                        &inputs.ch.description,
                        &inputs.ch.personality,
                        &inputs.ch.scenario,
                        &inputs.ch.mes_example,
                        &inputs.ch.system_prompt,
                        &inputs.ch.post_history_instructions,
                        &inputs.persona,
                        &inputs.note.text,
                    ] {
                        add_text(t);
                    }
                    if let Some(dp) = &inputs.ch.depth_prompt {
                        add_text(&dp.prompt);
                    }
                    let fetched = futures_util::future::join_all(sources.into_iter().map(|src| {
                        let http = services.http.clone();
                        async move {
                            let res = crate::media::fetch_remote(&http, &src).await;
                            (src, res)
                        }
                    }))
                    .await;
                    for (src, res) in fetched {
                        inputs.media.insert(src, res);
                    }
                }
                let built =
                    tokio::task::spawn_blocking(move || textgen::build_prompt_owned(&inputs)).await;
                match built {
                    Ok(tp) => {
                        let _ = inbox
                            .send(crate::services::UiMsg::PromptReady {
                                stamp,
                                prompt: Box::new(tp),
                                embedding_error,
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
            };
            tokio::select! {
                biased;
                _ = prompt_token.cancelled() => {}
                _ = work => {}
            }
        });
    }

    /// Persist ST-style local/global variables assigned during a preset
    /// prompt build (`setvar`, `$var = ...`): local into chat metadata,
    /// global into `global-variables.json`. `/prompt` inspection does not
    /// persist while a generation does.
    fn apply_prompt_variables(&mut self, tp: &textgen::TgPrompt) {
        let current_local = self.chat_session.chat.header().variables();
        if tp.local_variables != current_local {
            self.chat_session
                .chat
                .header_mut()
                .set_variables(&tp.local_variables);
            self.mark_dirty();
        }
        let current_lore_state = self.chat_session.chat.header().lore_state();
        if tp.lore_state != current_lore_state {
            self.chat_session
                .chat
                .header_mut()
                .set_lore_state(&tp.lore_state);
            self.mark_dirty();
        }
        let current_global = self.runtime.config.global_variables().to_vec();
        if tp.global_variables != current_global {
            self.runtime
                .config
                .set_global_variables(tp.global_variables.clone());
            let root = self.runtime.services.root();
            if let Some(path) = crate::config::global_variables_path_in(&root) {
                let bytes = crate::config::global_variables_json(&tp.global_variables).into_bytes();
                // Serialize through the per-file writer actor (atomic writes,
                // no fixed temp-name race and no blocking I/O on the app task).
                self.runtime
                    .services
                    .writer_for(&path)
                    .publish_bytes_auto(bytes);
            }
        }
    }

    /// Build the wire request from an already-built prompt.
    fn direct_from_prompt(
        &mut self,
        c: &conn::Connection,
        tp: &textgen::TgPrompt,
        allow_tools: bool,
    ) -> anyhow::Result<conn::DirectRequest> {
        if c.kind == "plugin" {
            let mut body = serde_json::json!({
                "prompt": tp.prompt,
                "messages": [{"role": "user", "content": tp.prompt}],
                "stop": tp.stop,
            });
            if allow_tools && self.tools_enabled() {
                let specs = crate::plugins::tools::definitions_for_request(self);
                let defs: Vec<serde_json::Value> = specs
                    .iter()
                    .map(|t| serde_json::json!({"name": t.name, "description": t.description, "parameters": t.parameters}))
                    .collect();
                if !defs.is_empty() {
                    body["tools"] = serde_json::Value::Array(defs);
                }
            }
            return Ok(conn::DirectRequest {
                conn: c.clone(),
                body,
                stream: true,
                stop: tp.stop.clone(),
                guard: tp.guard.clone(),
                extract_think: self.chat_session.preset.is_some(),
                tools_offered: allow_tools && self.tools_enabled(),
            });
        }
        let specs = if allow_tools && self.tools_enabled() {
            crate::plugins::tools::definitions_for_request(self)
        } else {
            Vec::new()
        };
        let mut req =
            conn::build_request_with_tools(c, &tp.prompt, &tp.messages, &tp.stop, &specs)?;
        if let Some(obj) = req.body.as_object_mut() {
            for (k, v) in &tp.extra_fields {
                if crate::tools::is_protected_request_field(k) {
                    continue;
                }
                obj.insert(k.clone(), v.clone());
            }
        }
        req.guard = tp.guard.clone();
        // Reasoning is only pulled apart under an RP preset (which also
        // decides whether thoughts are shown); without one, `<think>`
        // text stays ordinary reply text exactly as before.
        req.extract_think = self.chat_session.preset.is_some();
        Ok(req)
    }

    /// Start the HTTP generation for a built prompt (the tail of the
    /// old synchronous `start_generation_mode`).
    fn spawn_generation(
        &mut self,
        mut direct: conn::DirectRequest,
        replace_last: bool,
        reset: bool,
        continue_from: Option<String>,
        impersonate: bool,
        box_before: String,
    ) {
        if let Err(reason) = crate::plugins::hooks::generation_request_before(self, &mut direct) {
            self.set_status(format!("request cancelled by plugin: {reason}"), false);
            return;
        }
        let id = self.runtime.jobs.bump_id();
        let tx = self.runtime.gen_tx.clone();
        self.ui.render.set_pending_flipped(false);
        crate::plugins::hooks::generation_notify(
            self,
            "generation.request.after",
            serde_json::json!({"job_id": id.to_string(), "kind": direct.conn.kind, "url": direct.conn.url}),
        );
        // Session-owned (not a bare spawn): the handle only exists so
        // Esc can abort this one job; panics surface on the tick poll
        // and `conn::run` itself guards the streaming path.
        let handle = if direct.conn.kind == "plugin" {
            let services = self.runtime.services.clone();
            let backend = if direct.conn.backend.is_empty() {
                direct.conn.params.get("backend").and_then(|v| v.as_str()).unwrap_or("").to_string()
            } else {
                direct.conn.backend.clone()
            };
            let mut settings = direct.conn.params.clone();
            if !direct.conn.api_key.is_empty() {
                settings.insert("api_key".into(), serde_json::Value::String(direct.conn.api_key.clone()));
            }
            let request = serde_json::json!({
                "url": direct.conn.url,
                "body": direct.body,
                "stream": direct.stream,
                "stop": direct.stop,
                "streaming": direct.stream,
            });
            self.runtime.session.spawn(async move {
                crate::plugins::backend::run_plugin_backend_stream(
                    services,
                    backend,
                    serde_json::Value::Object(settings),
                    request,
                    id,
                    tx,
                )
                .await;
            })
        } else {
            self.runtime.session.spawn(conn::run(
                direct,
                id,
                tx,
                self.runtime.services.http.clone(),
                Some(self.runtime.services.stats.clone()),
            ))
        };
        self.runtime.jobs.begin(
            Pending {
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
                imp: super::types::ImpState::new(),
                tool_calls: Vec::new(),
            },
            handle,
        );
        self.chat_session.scroll = 0;
        self.ui.status = None;
    }

    /// A Prompt-lane build finished: apply it to the pending generation
    /// or `/prompt` view it was dispatched for (matched by job id), if
    /// its stamp is still current. Returns whether anything consumed it.
    pub(crate) fn apply_prompt_ready(
        &mut self,
        stamp: &Stamp,
        tp: &textgen::TgPrompt,
        embedding_error: Option<String>,
    ) -> bool {
        if let Some(pg) = self.runtime.jobs.pending_prompt() {
            if pg.stamp.job_id != stamp.job_id {
                return false; // superseded by a newer dispatch; keep waiting for it
            }
            let pg = self
                .runtime
                .jobs
                .take_pending_prompt()
                .expect("checked above");
            if !self.stamp_current(stamp) {
                if self.chat_session.tool_turn_active {
                    self.abort_tool_turn("superseded tool follow-up dropped");
                } else {
                    self.chat_session.tool_rounds = 0;
                    self.set_status("superseded prompt dropped", false);
                }
                return true;
            }
            let mut tp_local = tp.clone();
            if let Err(reason) = crate::plugins::hooks::apply_prompt_final(self, &mut tp_local) {
                if self.chat_session.tool_turn_active {
                    self.abort_tool_turn(format!("prompt cancelled by plugin: {reason}"));
                } else {
                    self.chat_session.tool_rounds = 0;
                    self.set_status(format!("prompt cancelled by plugin: {reason}"), false);
                }
                return true;
            }
            let tp = &tp_local;
            self.apply_prompt_variables(tp);
            match self.direct_from_prompt(&pg.conn, tp, pg.allow_tools) {
                Ok(direct) => {
                    self.spawn_generation(
                        direct,
                        pg.replace_last,
                        pg.reset,
                        pg.continue_from,
                        pg.impersonate,
                        pg.box_before,
                    );
                    if let Some(e) = embedding_error {
                        self.show_status(
                            format!("embedding failed, using keywords only: {e}"),
                            true,
                        );
                    }
                }
                Err(e) => {
                    if self.chat_session.tool_turn_active {
                        self.abort_tool_turn(format!("tool follow-up stopped: {e:#}"));
                    } else {
                        self.chat_session.tool_rounds = 0;
                        self.set_status(format!("{e:#}"), true);
                    }
                }
            }
            return true;
        }
        if let Some(key) = self.runtime.jobs.take_view_for(stamp.job_id) {
            if self.stamp_current(stamp) {
                let mut tp_local = tp.clone();
                if let Err(reason) =
                    crate::plugins::hooks::apply_prompt_final(self, &mut tp_local)
                {
                    self.set_status(format!("prompt cancelled by plugin: {reason}"), false);
                    return true;
                }
                let tp = &tp_local;
                let mut view = self.build_prompt_view(tp);
                self.runtime.metrics.store_preview(key, view.clone());
                // Keep the tab/scroll the user might already have moved while
                // the semantic preview was building; do not reopen a closed view.
                if let Some((tab, scroll)) =
                    self.ui.windows.prompt_view().map(|v| (v.tab, v.scroll))
                {
                    view.tab = tab;
                    view.scroll = scroll;
                    self.ui.windows.set_prompt_view(Some(view));
                }
                if let Some(e) = embedding_error {
                    self.show_status(format!("embedding failed, using keywords only: {e}"), true);
                }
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
        out = self.apply_stored_regex_at(&out, false, false, Some(0));
        if self.runtime.config.api().is_textgen() {
            let name_prefix = format!("{}:", self.chat_session.character.name);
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
        self.runtime.config.power_user().streaming_speed
    }

    pub(super) fn trims_sentences(&self) -> bool {
        self.runtime.config.power_user().trim_sentences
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
        // ST's continue_postfix applies to continuation output only when the
        // continued message does not already end in a space (never to the
        // message sent to the model as prompt).
        let with_postfix;
        let orig = match self.chat_session.preset.as_ref() {
            Some(p) if !orig.ends_with(' ') && !p.continue_postfix.is_empty() => {
                with_postfix = format!("{}{}", orig, p.continue_postfix);
                with_postfix.as_str()
            }
            _ => orig,
        };
        let mut out = chat::join_continuation(orig, &chunk);
        if self.runtime.config.api().is_textgen() && self.trims_sentences() {
            out = textgen::trim_to_end_sentence(&out);
        }
        Some(out)
    }

    /// An impersonation is in flight (its prompt is still building, or
    /// its stream is running): the input box belongs to it until it
    /// lands, so typing there is disabled (Esc still stops it).
    pub(crate) fn impersonating(&self) -> bool {
        self.runtime.jobs.pending().is_some_and(|p| p.impersonate)
            || self
                .runtime
                .jobs
                .pending_prompt()
                .is_some_and(|pg| pg.impersonate)
    }

    /// Stream the revealed impersonation straight into the input box as
    /// it arrives (scrubbed, with the `Name:` prefix the model may add
    /// stripped, cursor at the end). The final clean in
    /// `finish_generation` remains authoritative.
    pub(super) fn sync_impersonate_box(&mut self) {
        // Feed only the newly revealed suffix to the job's persistent
        // guard and append its output to the box: scrubbing the whole
        // text so far (and rebuilding the box) on every chunk made
        // impersonation cost grow with its length squared. The final
        // clean at finish stays authoritative.
        let suffix: String = {
            let Some(p) = self.runtime.jobs.pending().filter(|p| p.impersonate) else {
                return;
            };
            let shown = p.shown_text();
            shown[p.imp.fed.min(shown.len())..].to_string()
        };
        let user_prefix = format!("{}:", self.runtime.config.user_name());
        let Some(p) = self.runtime.jobs.pending_mut().filter(|p| p.impersonate) else {
            return;
        };
        let out = p.imp.guard.push(&suffix);
        p.imp.fed += suffix.len();
        push_imp_delta(&mut p.imp, &out.text, &user_prefix);
        // Append only the new tail when the box still shows exactly
        // what we last put there (the common case); otherwise the
        // user typed, and the box is rebuilt as before.
        let input = &mut self.chat_session.input;
        let at_end = input.cursor == input.text.chars().count();
        if at_end && input.text == p.imp.text[..p.imp.boxed] {
            let delta = p.imp.text[p.imp.boxed..].to_string();
            input.insert_str(&delta);
        } else {
            input.clear();
            let full = p.imp.text.clone();
            input.insert_str(&full);
        }
        p.imp.boxed = p.imp.text.len();
        input.enter_insert();
    }

    /// `/impersonate`: write the user's next message for them (into the
    /// input box, never into the chat). The prompt comes from the active
    /// preset when it carries one, else the built-in default — no preset
    /// is required.
    pub(super) async fn start_impersonate(&mut self) {
        if self.is_generating() {
            self.set_status(
                format!(
                    "still generating \u{2014} press {} to stop it first",
                    self.chat_session
                        .keybinds
                        .label(crate::keybinds::Action::Stop)
                ),
                false,
            );
            return;
        }
        if self.chat_session.editing.is_some() {
            let save = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Send);
            let cancel = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(
                format!("finish editing first ({save} save \u{b7} {cancel} cancel)"),
                false,
            );
            return;
        }
        self.chat_session.next_impersonate = true;
        self.start_generation_mode(false, false, false).await;
    }

    pub(super) async fn start_generation(&mut self, replace_last: bool) {
        self.start_generation_mode(replace_last, false, false).await;
    }

    pub(super) async fn start_generation_as(&mut self, replace_last: bool, gen_type: &'static str) {
        self.start_generation_mode_typed(replace_last, false, false, Some(gen_type))
            .await;
    }

    pub(super) async fn start_generation_mode(
        &mut self,
        replace_last: bool,
        continue_last: bool,
        reset: bool,
    ) {
        self.start_generation_mode_typed(replace_last, continue_last, reset, None)
            .await;
    }

    pub(super) async fn start_generation_mode_typed(
        &mut self,
        replace_last: bool,
        continue_last: bool,
        reset: bool,
        gen_type: Option<&'static str>,
    ) {
        self.start_generation_mode_inner(replace_last, continue_last, reset, false, true, gen_type)
            .await;
    }

    /// Run the next request immediately after a tool round, keeping the
    /// current `tool_rounds` count for the cap and the original regenerate/
    /// swipe target. `allow_tools` is false for the final answer once the cap
    /// has been reached.
    async fn start_tool_follow_up(&mut self, allow_tools: bool) {
        let replace_last = self.chat_session.tool_replace_last;
        let reset = self.chat_session.tool_reset;
        self.start_generation_mode_inner(replace_last, false, reset, true, allow_tools, None)
            .await;
    }

    async fn start_generation_mode_inner(
        &mut self,
        mut replace_last: bool,
        continue_last: bool,
        mut reset: bool,
        follow_up: bool,
        follow_up_tools: bool,
        requested_gen_type: Option<&'static str>,
    ) {
        if !follow_up {
            // A fresh turn drops any previous display trace and loop state.
            self.reset_tool_turn();
        }
        if follow_up {
            replace_last = self.chat_session.tool_replace_last;
            reset = self.chat_session.tool_reset;
        }
        let gen_type = if follow_up {
            self.chat_session.tool_gen_type.unwrap_or(if replace_last {
                "regenerate"
            } else {
                "normal"
            })
        } else {
            requested_gen_type.unwrap_or(if continue_last {
                "continue"
            } else if self.chat_session.next_impersonate {
                "impersonate"
            } else if replace_last {
                "regenerate"
            } else {
                "normal"
            })
        };
        if !follow_up {
            self.chat_session.tool_gen_type = Some(gen_type);
        }
        // A nudge belongs to this one call, whether or not it gets to run.
        let mut nudge = self.chat_session.next_nudge.take();
        let mut impersonate = std::mem::take(&mut self.chat_session.next_impersonate);
        let mut empty_send = std::mem::take(&mut self.chat_session.next_empty_send);
        if self.is_generating() {
            if follow_up {
                self.abort_tool_turn(
                    "tool follow-up stopped: another generation is already running",
                );
            }
            return;
        }
        if self.chat_session.editing.is_some() {
            if follow_up {
                self.abort_tool_turn("tool follow-up stopped: finish editing first");
                return;
            }
            let save = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Send);
            let cancel = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(
                format!("finish editing first ({save} save \u{b7} {cancel} cancel)"),
                false,
            );
            return;
        }
        self.refresh_settings().await;
        let msg_len = self.chat_session.chat.messages().len();
        let trace_start = self.chat_session.chat.trailing_tool_trace_start();
        let history_end = if replace_last {
            if follow_up && self.chat_session.tool_turn_active {
                trace_start
                    .map(|s| s.saturating_sub(1))
                    .unwrap_or_else(|| msg_len.saturating_sub(1))
            } else {
                msg_len.saturating_sub(1)
            }
        } else {
            msg_len
        };
        // Regenerating or swiping a reply whose earlier history ends on the
        // character's message has the same missing user turn as an empty send:
        // use `send_if_empty` / the continuation cue there too.
        if !empty_send && replace_last && !continue_last {
            let history = &self.chat_session.chat.messages()[..history_end];
            empty_send = history_ends_on_character(history);
        }

        let continue_from = if continue_last {
            self.chat_session
                .chat
                .messages()
                .last()
                .map(|m| chat::mes(m).to_string())
        } else {
            None
        };
        // `/impersonate` streams into the box live from here on; remember
        // what was in it so a failed or empty impersonation can put the
        // draft back untouched.
        let mut box_before = if impersonate {
            self.chat_session.input.text.clone()
        } else {
            String::new()
        };
        let mut allow_tools = if follow_up {
            follow_up_tools
        } else {
            continue_from.is_none() && !impersonate
        };
        // Replies come only from the standalone connection (`/api`).
        let Some(c) = self.runtime.backend.connection_cloned() else {
            if follow_up {
                self.abort_tool_turn(NO_CONNECTION);
            } else {
                self.chat_session.tool_rounds = 0;
                self.set_status(NO_CONNECTION, true);
            }
            return;
        };
        let mut intent = crate::plugins::hooks::GenerationIntent {
            kind: gen_type.to_string(),
            nudge: nudge.clone(),
            allow_tools,
            empty_send,
            impersonate,
        };
        if let Err(reason) = crate::plugins::hooks::generation_before(self, &mut intent, Some(&c)) {
            if follow_up {
                self.abort_tool_turn(format!("generation cancelled by plugin: {reason}"));
            } else {
                self.chat_session.tool_rounds = 0;
                self.set_status(format!("generation cancelled by plugin: {reason}"), false);
            }
            return;
        }
        nudge = intent.nudge;
        allow_tools = intent.allow_tools;
        empty_send = intent.empty_send;
        if intent.impersonate != impersonate {
            impersonate = intent.impersonate;
            if impersonate && box_before.is_empty() {
                box_before = self.chat_session.input.text.clone();
            }
        }
        let gen_type: &str = &intent.kind;
        // the prompt is built on the Prompt lane from an owned
        // snapshot, stamped; generation starts when the result lands
        // (`apply_prompt_ready`). Without an inbox (tests), build inline.
        if self.runtime.inbox_tx.is_none() {
            if self.chat_session.engine_deferred {
                self.refresh_regex_engine();
            }
            let mut inputs =
                self.prompt_inputs(history_end, continue_last, nudge, impersonate, empty_send);
            inputs.gen_type = gen_type.to_string();
            if !allow_tools {
                inputs.tool_schema_chars = 0;
            }
            crate::plugins::hooks::prompt_build_before(self, &mut inputs);
            let mut tp = textgen::build_prompt_owned(&inputs);
            if let Err(reason) = crate::plugins::hooks::apply_prompt_final(self, &mut tp) {
                if follow_up {
                    self.abort_tool_turn(format!("prompt cancelled by plugin: {reason}"));
                } else {
                    self.chat_session.tool_rounds = 0;
                    self.set_status(format!("prompt cancelled by plugin: {reason}"), false);
                }
                return;
            }
            match self.direct_from_prompt(&c, &tp, allow_tools) {
                Ok(direct) => self.spawn_generation(
                    direct,
                    replace_last,
                    reset,
                    continue_from,
                    impersonate,
                    box_before,
                ),
                Err(e) => {
                    if follow_up {
                        self.abort_tool_turn(format!("tool follow-up stopped: {e:#}"));
                    } else {
                        self.chat_session.tool_rounds = 0;
                        self.set_status(format!("{e:#}"), true);
                    }
                }
            }
            return;
        }
        let stamp = self.stamp();
        let mut inputs =
            self.prompt_inputs(history_end, continue_last, nudge, impersonate, empty_send);
        inputs.gen_type = gen_type.to_string();
        if !allow_tools {
            inputs.tool_schema_chars = 0;
        }
        crate::plugins::hooks::prompt_build_before(self, &mut inputs);
        self.runtime.jobs.set_pending_prompt(PendingGen {
            stamp,
            conn: c,
            replace_last,
            reset,
            continue_from,
            impersonate,
            box_before,
            allow_tools,
        });
        self.ui.status = None;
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
        if self.chat_session.editing.is_some() {
            let save = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Send);
            let cancel = self
                .chat_session
                .keybinds
                .label(crate::keybinds::Action::Stop);
            self.set_status(
                format!("finish editing first ({save} save \u{b7} {cancel} cancel)"),
                false,
            );
            return;
        }
        let ok = self
            .chat_session
            .chat
            .messages()
            .last()
            .map(|m| {
                !chat::is_user(m)
                    && !chat::is_system(m)
                    && !chat::is_tool_result(m)
                    && !chat::has_tool_calls(m)
            })
            .unwrap_or(false);
        if !ok {
            self.set_status(
                "nothing to continue \u{2014} the last message isn't a reply",
                false,
            );
            return;
        }
        self.start_generation_mode(false, true, false).await;
    }

    pub async fn on_gen_event(&mut self, msg: GenMsg) {
        let (id, ev) = msg;
        if id != self.runtime.jobs.id() || !self.runtime.jobs.is_generating() {
            return; // stale event from a stopped generation
        }
        match ev {
            GenEvent::Chunk(t, tokens) => {
                let Some(t) = crate::plugins::hooks::filter_stream_delta(
                    self,
                    "generation.stream.chunk",
                    &t,
                    id,
                ) else {
                    return;
                };
                let tps = self.streaming_speed();
                let now = Instant::now();
                if let Some(p) = self.runtime.jobs.pending_mut() {
                    p.push_chunk(&t, tokens);
                    if !p.summary {
                        p.reveal(tps, now);
                    }
                }
                self.sync_impersonate_box();
            }
            GenEvent::Reason(t) => {
                let Some(t) = crate::plugins::hooks::filter_stream_delta(
                    self,
                    "generation.stream.reasoning",
                    &t,
                    id,
                ) else {
                    return;
                };
                self.runtime.jobs.push_reasoning(&t);
            }
            GenEvent::Usage(u) => {
                // The backend says how long the prompt was and how long the
                // reply is: that is the chat's size, as the backend counts it.
                // (A summary pass is about other text.)
                if self.runtime.jobs.pending().is_some_and(|p| !p.summary) {
                    self.runtime.jobs.set_reported_pending(u.accounted_total());
                }
            }
            GenEvent::ToolCall(call) => {
                if let Some(p) = self.runtime.jobs.pending_mut() {
                    p.tool_calls.push(call);
                }
            }
            GenEvent::Done => {
                crate::plugins::hooks::generation_notify(
                    self,
                    "generation.stream.end",
                    serde_json::json!({"job_id": id.to_string(), "status": "done"}),
                );
                self.end_generation(Outcome::Done).await
            }
            GenEvent::Error(e) => {
                crate::plugins::hooks::generation_notify(
                    self,
                    "generation.stream.end",
                    serde_json::json!({"job_id": id.to_string(), "status": "error", "error": e}),
                );
                self.end_generation(Outcome::Failed(e)).await
            }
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
                .runtime
                .jobs
                .pending()
                .is_some_and(|p| !p.summary && !p.queue.is_empty());
        if lagging {
            self.runtime.jobs.park_outcome(outcome);
            return;
        }
        self.finish_generation(outcome).await;
    }

    pub(super) async fn cancel_generation(&mut self) {
        let had_reply = self.runtime.jobs.pending().is_some();
        crate::plugins::hooks::generation_notify(
            self,
            "generation.stop",
            serde_json::json!({"job_id": self.runtime.jobs.id().to_string()}),
        );
        crate::plugins::hooks::generation_notify(
            self,
            "generation.cancelled",
            serde_json::json!({"job_id": self.runtime.jobs.id().to_string()}),
        );
        self.chat_session.tool_rounds = 0;
        // A prompt build still in flight is dropped with the generation.
        self.runtime.jobs.drop_prompt_jobs();
        if let Some(h) = self.runtime.jobs.take_handle() {
            h.abort();
        }
        // Any events still in flight belong to the old id and will be ignored.
        self.runtime.jobs.bump_id();
        if had_reply {
            self.finish_generation(Outcome::Stopped).await;
        } else {
            self.reset_tool_turn();
            self.set_status("stopped", false);
        }
    }

    /// Attach this reply's reasoning to the last message (the current
    /// swipe). Provider reasoning is always kept; `/formatting`'s thinking
    /// display decides whether and how it is shown.
    fn attach_reasoning(&mut self, reasoning: &str) {
        let value = if !reasoning.trim().is_empty() {
            Some(reasoning)
        } else {
            None
        };
        if let Some(m) = self.chat_session.chat.last_message_mut() {
            chat::set_reasoning(m, value);
        }
    }

    /// Carry a during-stream thinking flip onto the finished message.
    fn transfer_thinking_flip(&mut self, flipped: bool) {
        if flipped && !self.chat_session.chat.messages().is_empty() {
            let idx = self.chat_session.chat.messages().len() - 1;
            self.ui.render.set_toggled(idx);
        }
    }

    pub(super) async fn finish_generation(&mut self, outcome: Outcome) {
        let Some(p) = self.runtime.jobs.finish() else {
            return;
        };
        // A thinking flip made while the reply streamed applies to the
        // finished message (its index is the last message in both the
        // new-reply and continuation paths below).
        let thinking_flipped = self.ui.render.take_pending_flip();

        if p.summary {
            self.chat_session.tool_rounds = 0;
            self.finish_summary_pass(p, outcome).await;
            return;
        }

        if p.impersonate {
            // The user's would-be message: streamed into the input box
            // live (see `sync_impersonate_box`), never into the chat (and
            // never saved). What lands here is the final clean of the
            // whole text; a failure or an empty return puts back the
            // draft that was in the box when impersonation was asked for.
            self.chat_session.tool_rounds = 0;
            let mut text = self.clean_reply(&p.text);
            let user_prefix = format!("{}:", self.runtime.config.user_name());
            if let Some(rest) = text.strip_prefix(&user_prefix) {
                text = rest.trim_start().to_string();
            }
            let restore = |this: &mut Self| {
                this.chat_session.input.clear();
                this.chat_session.input.insert_str(&p.box_before);
            };
            match outcome {
                Outcome::Done if !text.is_empty() => {
                    self.chat_session.input.clear();
                    self.chat_session.input.insert_str(&text);
                    self.chat_session.input.enter_insert();
                    let send = self
                        .chat_session
                        .keybinds
                        .label(crate::keybinds::Action::Send);
                    self.set_status(
                        format!("impersonation in the box \u{2014} edit and {send} to send"),
                        false,
                    );
                }
                Outcome::Done => {
                    restore(self);
                    self.set_status("the model returned an empty impersonation", true)
                }
                Outcome::Stopped if !text.is_empty() => {
                    self.chat_session.input.clear();
                    self.chat_session.input.insert_str(&text);
                    self.chat_session.input.enter_insert();
                    self.set_status("stopped (partial impersonation in the box)", false);
                }
                Outcome::Stopped => {
                    restore(self);
                    self.set_status("stopped", false);
                }
                Outcome::Failed(e) => {
                    restore(self);
                    self.set_status(
                        format!("generation failed: {} \u{b7} check /api or try again", e),
                        true,
                    )
                }
            }
            return;
        }

        let mut stray_tool_calls = false;
        if matches!(outcome, Outcome::Done) && !p.tool_calls.is_empty() && p.continue_from.is_none()
        {
            if self.chat_session.tool_rounds < self.chat_session.tools.max_rounds.max(1) {
                self.finish_tool_round(p, thinking_flipped).await;
                return;
            }
            // Reached the round cap (or the final tool-less request still
            // returned calls): never execute or persist them.
            stray_tool_calls = true;
        }
        // Detach the turn-local trace before committing/discarding the final
        // prose; re-inserted below only for in-session display after a commit.
        let trace = self.chat_session.chat.take_trailing_tool_traces();
        self.chat_session.tool_turn_active = false;
        self.chat_session.tool_replace_last = false;
        self.chat_session.tool_reset = false;
        self.chat_session.tool_gen_type = None;
        self.chat_session.tool_rounds = 0;

        if let Some(orig) = p.continue_from.as_deref() {
            match self.clean_continuation(orig, &p.text) {
                None => match outcome {
                    Outcome::Done => self.set_status("the model had nothing to add", true),
                    Outcome::Stopped => self.set_status("stopped", false),
                    Outcome::Failed(e) => self.set_status(
                        format!("generation failed: {} \u{b7} check /api or try again", e),
                        true,
                    ),
                },
                Some(mut new_text) => {
                    let mut reasoning_hooked = p.reasoning.clone();
                    let outcome_label = match &outcome {
                        Outcome::Done => "done",
                        Outcome::Stopped => "stopped",
                        Outcome::Failed(_) => "error",
                    };
                    crate::plugins::hooks::generation_response_before_finish(
                        self,
                        &mut new_text,
                        &mut reasoning_hooked,
                        &p.tool_calls,
                        outcome_label,
                    );
                    // Stored exactly as joined: any closer the model
                    // still owes is display-only (see `close_for_display`
                    // while streaming), never appended here to be sent
                    // back on the next prompt or continuation.
                    let finished = chat::now_iso();
                    if let Some(m) = self.chat_session.chat.last_message_mut() {
                        chat::set_text(m, &new_text);
                        chat::touch_finished(m, &finished);
                    }
                    // A continuation's thoughts join the reply's earlier ones.
                    let old_reasoning = self
                        .chat_session
                        .chat
                        .messages()
                        .last()
                        .and_then(chat::reasoning_of)
                        .map(str::to_string);
                    let merged = match old_reasoning {
                        Some(old) if !old.is_empty() && !reasoning_hooked.trim().is_empty() => {
                            format!("{old}\n\n{}", reasoning_hooked)
                        }
                        Some(old) if !old.is_empty() => old,
                        _ => reasoning_hooked.clone(),
                    };
                    self.attach_reasoning(&merged);
                    self.transfer_thinking_flip(thinking_flipped);
                    match outcome {
                        Outcome::Done => {}
                        Outcome::Stopped => {
                            self.set_status("stopped (partial continuation kept)", false)
                        }
                        Outcome::Failed(e) => self.set_status(
                            format!(
                                "interrupted: {} (partial continuation kept) \u{b7} check /api",
                                e
                            ),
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
        let mut text = self.clean_reply(&p.text);
        let mut hooked_reasoning = p.reasoning.clone();
        let outcome_label = match &outcome {
            Outcome::Done => "done",
            Outcome::Stopped => "stopped",
            Outcome::Failed(_) => "error",
        };
        crate::plugins::hooks::generation_response_before_finish(
            self,
            &mut text,
            &mut hooked_reasoning,
            &p.tool_calls,
            outcome_label,
        );
        let reasoning_for_commit = hooked_reasoning.clone();

        if text.is_empty() {
            match outcome {
                Outcome::Done if stray_tool_calls => self.set_status(
                    "the model kept asking for tools after the round limit (tools.max_rounds) \u{2014} no reply",
                    true,
                ),
                Outcome::Done => self.set_status("the model returned an empty reply", true),
                Outcome::Stopped => self.set_status("stopped", false),
                Outcome::Failed(e) => self.set_status(
                    format!("generation failed: {} \u{b7} check /api or try again", e),
                    true,
                ),
            }
            return;
        }

        let finished = chat::now_iso();
        let last_is_assistant = self
            .chat_session
            .chat
            .messages()
            .last()
            .map(|m| {
                !chat::is_user(m)
                    && !chat::is_system(m)
                    && !chat::is_tool_result(m)
                    && !chat::has_tool_calls(m)
            })
            .unwrap_or(false);
        if p.replace_last && last_is_assistant {
            if let Some(m) = self.chat_session.chat.last_message_mut() {
                if p.reset {
                    chat::reset_swipes(
                        m,
                        &text,
                        self.runtime.backend.model(),
                        &p.started,
                        &finished,
                    );
                } else {
                    chat::add_swipe(
                        m,
                        &text,
                        self.runtime.backend.model(),
                        &p.started,
                        &finished,
                    );
                }
            }
        } else {
            self.chat_session.chat.push_message(chat::assistant_message(
                &self.chat_session.character.name,
                &text,
                self.runtime.backend.model(),
                &p.started,
                &finished,
            ));
        }

        self.attach_reasoning(&p.reasoning);
        self.transfer_thinking_flip(thinking_flipped);

        match outcome {
            Outcome::Done => {}
            Outcome::Stopped => self.set_status("stopped (partial reply kept)", false),
            Outcome::Failed(e) => self.set_status(
                format!("interrupted: {} (partial reply kept) \u{b7} check /api", e),
                true,
            ),
        }
        if !trace.is_empty() && !self.chat_session.chat.messages().is_empty() {
            let at = self.chat_session.chat.messages().len() - 1;
            self.chat_session.chat.insert_messages_at(at, trace);
        }
        self.save().await;
    }

    /// The model asked for tools: record the turn-local assistant tool-call
    /// row, run the calls off the UI task, record each result as a `tool`
    /// row, then start the follow-up generation with those rows in context.
    /// Rounds per user turn are bounded by `tools.max_rounds`; reaching the
    /// cap sends one final request without tools. The old reply is never
    /// deleted here: on a regenerate/swipe it stays until final prose commits.
    async fn finish_tool_round(&mut self, p: Pending, thinking_flipped: bool) {
        if !self.chat_session.tool_turn_active {
            self.chat_session.tool_turn_active = true;
            self.chat_session.tool_replace_last = p.replace_last;
            self.chat_session.tool_reset = p.reset;
        }
        let text = if p.text.trim().is_empty() {
            String::new()
        } else {
            self.clean_reply(&p.text)
        };
        let calls = p.tool_calls;
        let finished = chat::now_iso();
        self.chat_session
            .chat
            .push_message(chat::assistant_tool_call_message(
                &self.chat_session.character.name,
                &text,
                &calls,
                self.runtime.backend.model(),
                &p.started,
                &finished,
            ));
        if !p.reasoning.trim().is_empty() {
            if let Some(m) = self.chat_session.chat.last_message_mut() {
                chat::set_reasoning(m, Some(&p.reasoning));
            }
        }
        self.transfer_thinking_flip(thinking_flipped);
        self.continue_tool_calls(calls).await;
    }

    /// Run the calls of the current tool round in order. Ordinary calls run
    /// as a batch on the Tool lane; an `ask` call stops the batch and shows
    /// its question in place of the input box until the user answers (or
    /// stops the turn). `remaining` calls continue after that answer.
    pub(super) async fn continue_tool_calls(&mut self, mut calls: Vec<crate::tools::ToolCall>) {
        #[cfg(test)]
        if crate::plugins::tools::legacy_fallback_available(&self.runtime.services) {
            self.continue_tool_calls_legacy(calls).await;
            return;
        }
        loop {
            if calls.is_empty() {
                break;
            }
            let first = calls[0].clone();
            let input_capable =
                crate::plugins::tools::tool_is_input_capable(&self.runtime.services, &first.name);
            let mut take = if input_capable { 1 } else { 1 };
            if !input_capable {
                while take < calls.len()
                    && !crate::plugins::tools::tool_is_input_capable(
                        &self.runtime.services,
                        &calls[take].name,
                    )
                {
                    take += 1;
                }
            }
            let batch: Vec<crate::tools::ToolCall> = calls.drain(..take).collect();
            let context = self.plugin_tool_context().await;
            let max_chars = self.chat_session.tools.max_result_chars;
            let round = self.chat_session.tool_rounds;
            let mut paused = false;
            for (i, call) in batch.iter().enumerate() {
                match crate::plugins::tools::execute_tool_call_async(
                    self,
                    call,
                    &context,
                    round,
                    max_chars,
                )
                .await
                {
                    crate::plugins::tools::ToolOutcome::Done(r) => {
                        self.chat_session
                            .chat
                            .push_message(chat::tool_result_message(
                                &r.tool_call_id,
                                &r.name,
                                &r.content,
                                r.is_error,
                            ));
                    }
                    crate::plugins::tools::ToolOutcome::Input {
                        plugin_id,
                        token,
                        request,
                    } => {
                        let mut remaining: Vec<crate::tools::ToolCall> =
                            batch[i + 1..].to_vec();
                        remaining.extend(calls.drain(..));
                        self.chat_session.pending_ask = Some(
                            crate::toolask::PendingAsk::new_plugin(
                                call.clone(),
                                request,
                                plugin_id,
                                token,
                                remaining,
                            ),
                        );
                        self.chat_session.comp = super::Comp::default();
                        self.ui.pointer.clear_input_scroll();
                        self.chat_session.scroll = 0;
                        paused = true;
                        break;
                    }
                }
            }
            if paused {
                return;
            }
        }
        self.chat_session.tool_rounds += 1;
        let max_rounds = self.chat_session.tools.max_rounds.max(1);
        self.save().await;
        let more_tools = self.chat_session.tool_rounds < max_rounds;
        self.start_tool_follow_up(more_tools).await;
    }

    /// Build the read-only serialized tool context snapshot (character,
    /// chat history, active/card lorebooks, user name, time, tools config).
    async fn plugin_tool_context(&mut self) -> serde_json::Value {
        let avatar = self.chat_session.character.avatar.clone();
        let root = self.runtime.services.root();
        let (card_copied, active_books) = tokio::task::spawn_blocking(move || {
            match root.lorebooks_dir() {
                Some(d) => (
                    crate::lorestore::replaces_card_book_in(&d, &avatar),
                    crate::lorestore::active_books_in(&d, &avatar),
                ),
                None => (false, Vec::new()),
            }
        })
        .await
        .unwrap_or_else(|_| (false, Vec::new()));
        let ch = &self.chat_session.character;
        let mut lorebooks = Vec::new();
        if !card_copied {
            if let Some(book) = &ch.lorebook {
                lorebooks.push(serde_json::json!({
                    "source": "card",
                    "entries": book.entries.iter().map(|e| serde_json::json!({
                        "title": e.title,
                        "keys": e.keys,
                        "secondary": e.secondary,
                        "content": e.content,
                        "constant": e.constant,
                        "selective": e.selective,
                    })).collect::<Vec<_>>()
                }));
            }
        }
        for book in &active_books {
            lorebooks.push(serde_json::json!({
                "source": "active",
                "entries": book.entries.iter().map(|e| serde_json::json!({
                    "title": e.title,
                    "keys": e.keys,
                    "secondary": e.secondary,
                    "content": e.content,
                    "constant": e.constant,
                    "selective": e.selective,
                })).collect::<Vec<_>>()
            }));
        }
        let history: Vec<serde_json::Value> = self
            .chat_session
            .chat
            .messages()
            .iter()
            .map(|m| m.value().clone())
            .collect();
        let now = chrono::Local::now();
        serde_json::json!({
            "character": {
                "name": ch.name,
                "description": ch.description,
                "personality": ch.personality,
                "scenario": ch.scenario,
                "first_mes": ch.first_mes,
                "mes_example": ch.mes_example,
                "system_prompt": ch.system_prompt,
                "post_history_instructions": ch.post_history_instructions,
                "alternate_greetings": ch.alternate_greetings,
                "tags": ch.tags,
            },
            "history": history,
            "lorebooks": lorebooks,
            "user_name": self.runtime.config.user_name(),
            "persona": self.runtime.config.persona_text(),
            "now": now.to_rfc3339(),
            "now_local": now.format("%Y-%m-%d %H:%M:%S %:z").to_string(),
            "epoch_secs": now.timestamp(),
            "config": {
                "tools_enabled": self.tools_enabled(),
                "max_rounds": self.chat_session.tools.max_rounds,
                "max_result_chars": self.chat_session.tools.max_result_chars,
                "model": self.runtime.backend.model(),
            },
        })
    }

    #[cfg(test)]
    async fn continue_tool_calls_legacy(&mut self, mut calls: Vec<crate::tools::ToolCall>) {
        loop {
            if calls.is_empty() {
                break;
            }
            let ask_idx = calls.iter().position(|call| call.name == crate::tools::ASK);
            let take = ask_idx.unwrap_or(calls.len());
            if take > 0 {
                let batch: Vec<crate::tools::ToolCall> = calls.drain(..take).collect();
                let results = self.execute_tool_batch(&batch).await;
                for r in results {
                    self.chat_session
                        .chat
                        .push_message(chat::tool_result_message(
                            &r.tool_call_id,
                            &r.name,
                            &r.content,
                            r.is_error,
                        ));
                }
            }
            let Some(call) = calls.first().cloned() else {
                break;
            };
            match crate::tools::parse_ask_request(&call) {
                Ok(request) => {
                    let remaining = calls[1..].to_vec();
                    self.chat_session.pending_ask =
                        Some(crate::toolask::PendingAsk::new(call, request, remaining));
                    self.chat_session.comp = super::Comp::default();
                    self.ui.pointer.clear_input_scroll();
                    self.chat_session.scroll = 0;
                    return;
                }
                Err(e) => {
                    calls.remove(0);
                    self.chat_session
                        .chat
                        .push_message(chat::tool_result_message(&call.id, &call.name, &e, true));
                }
            }
        }
        self.chat_session.tool_rounds += 1;
        let max_rounds = self.chat_session.tools.max_rounds.max(1);
        self.save().await;
        // Up to `max_rounds` tool batches, then one final request without
        // tools so the model has to answer from the collected results.
        let more_tools = self.chat_session.tool_rounds < max_rounds;
        self.start_tool_follow_up(more_tools).await;
    }

    /// Execute one batch of non-interactive tool calls on the Tool lane.
    #[cfg(test)]
    async fn execute_tool_batch(
        &mut self,
        calls: &[crate::tools::ToolCall],
    ) -> Vec<crate::tools::ToolResult> {
        let wants_lore = calls
            .iter()
            .any(|call| call.name == crate::tools::SEARCH_LOREBOOK);
        let (card_copied, active_books) = if wants_lore {
            let avatar = self.chat_session.character.avatar.clone();
            let root = self.runtime.services.root();
            tokio::task::spawn_blocking(move || match root.lorebooks_dir() {
                Some(d) => (
                    crate::lorestore::replaces_card_book_in(&d, &avatar),
                    crate::lorestore::active_books_in(&d, &avatar),
                ),
                None => (false, Vec::new()),
            })
            .await
            .unwrap_or_else(|_| (false, Vec::new()))
        } else {
            (false, Vec::new())
        };

        let user_name = self.runtime.config.user_name().to_string();
        let ch = self.chat_session.character.clone();
        let card_book = if card_copied {
            None
        } else {
            self.chat_session.character.lorebook.clone()
        };
        let history = self.chat_session.chat.messages().to_vec();
        let max_result_chars = self.chat_session.tools.max_result_chars;
        let calls_for_exec = calls.to_vec();
        let _permit = self
            .runtime
            .services
            .lanes
            .acquire(crate::services::Lane::Tool, &self.runtime.services.stats)
            .await;
        let joined = tokio::task::spawn_blocking(move || {
            let mut books: Vec<&crate::lorebook::Lorebook> = Vec::new();
            if let Some(book) = &card_book {
                books.push(book);
            }
            books.extend(active_books.iter());
            let ctx = crate::tools::ToolContext::with_books(&user_name, &ch, &history, books)
                .with_max_result_chars(max_result_chars);
            calls_for_exec
                .iter()
                .map(|call| crate::tools::execute(call, &ctx))
                .collect::<Vec<_>>()
        })
        .await;
        joined.unwrap_or_else(|e| {
            let reason = format!("error: tool execution failed ({})", e);
            calls
                .iter()
                .map(|call| crate::tools::ToolResult {
                    tool_call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: reason.clone(),
                    is_error: true,
                })
                .collect()
        })
    }

    /// `ask` was answered: record its result and continue the tool batch.
    pub(super) async fn answer_ask(&mut self, answer: String, custom: bool) {
        let Some(ask) = self.chat_session.pending_ask.take() else {
            return;
        };
        if let (Some(plugin_id), Some(token)) = (ask.plugin_id.clone(), ask.invocation_token.clone()) {
            let context = self.plugin_tool_context().await;
            let max_chars = self.chat_session.tools.max_result_chars;
            match crate::plugins::tools::resume_tool_call_async(
                self,
                &ask.call,
                &plugin_id,
                &token,
                &answer,
                custom,
                &context,
                max_chars,
            )
            .await
            {
                crate::plugins::tools::ToolOutcome::Done(r) => {
                    self.chat_session
                        .chat
                        .push_message(chat::tool_result_message(
                            &r.tool_call_id,
                            &r.name,
                            &r.content,
                            r.is_error,
                        ));
                }
                crate::plugins::tools::ToolOutcome::Input {
                    plugin_id,
                    token,
                    request,
                } => {
                    self.chat_session.pending_ask =
                        Some(crate::toolask::PendingAsk::new_plugin(
                            ask.call.clone(),
                            request,
                            plugin_id,
                            token,
                            ask.remaining.clone(),
                        ));
                    return;
                }
            }
            self.continue_tool_calls(ask.remaining).await;
            return;
        }
        let mut content = serde_json::json!({
            "answer": answer,
            "custom": custom,
        })
        .to_string();
        crate::tools::cap_result(&mut content, self.chat_session.tools.max_result_chars);
        self.chat_session
            .chat
            .push_message(chat::tool_result_message(
                &ask.call.id,
                &ask.call.name,
                &content,
                false,
            ));
        self.continue_tool_calls(ask.remaining).await;
    }

    /// Esc while an `ask` prompt is up: stop the tool turn.
    pub(super) fn cancel_ask(&mut self) {
        if self.chat_session.pending_ask.is_none() {
            return;
        }
        if self.chat_session.chat.is_one_shot() {
            self.set_status(
                "one-shot chat: answer the question to finish the reply",
                false,
            );
            return;
        }
        if let Some(ask) = self.chat_session.pending_ask.as_ref() {
            if let (Some(plugin_id), Some(token)) =
                (ask.plugin_id.as_deref(), ask.invocation_token.as_deref())
            {
                crate::plugins::tools::cancel_plugin_tool(
                    &self.runtime.services,
                    plugin_id,
                    token,
                );
            }
        }
        self.chat_session.pending_ask = None;
        self.chat_session.tool_rounds = 0;
        self.reset_tool_turn();
        self.set_status("stopped", false);
    }
}

#[cfg(test)]
mod tests {
    use super::history_ends_on_character;
    use crate::app::App;
    use crate::character::Character;
    use crate::chat;
    use crate::chat::ChatState;

    fn app() -> App {
        let chat = ChatState::from_parts(
            "",
            "",
            "",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            vec![chat::user_message("Bob", "Hello")],
        );
        App::for_test(serde_json::json!({}), Character::default(), chat)
    }

    #[test]
    fn prompt_preview_does_not_persist_timed_lore_state() {
        let mut a = app();
        let mut state = crate::lorebook::LoreState::default();
        state.entries.insert(
            "e1".into(),
            crate::lorebook::EntryTiming {
                sticky_until: 5,
                cooldown_until: 7,
            },
        );
        let tp = crate::textgen::TgPrompt {
            prompt: String::new(),
            messages: Vec::new(),
            stop: Vec::new(),
            guard: Vec::new(),
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            extra_fields: Vec::new(),
            split: 0,
            view: 0,
            hidden: 0,
            warn: None,
            lore_state: state.clone(),
        };
        // `/prompt` only renders the view; timed state stays untouched.
        a.apply_prompt_view(&tp);
        assert!(a.chat_session.chat.header().lore_state().is_empty());
        // A real generation applies the state after the prompt is built.
        a.apply_prompt_variables(&tp);
        assert_eq!(a.chat_session.chat.header().lore_state(), state);
    }

    #[test]
    fn direct_from_prompt_offers_builtin_tools_only_when_enabled_and_allowed() {
        let mut a = app();
        let mut c = crate::conn::Connection::new("chat", "t").unwrap();
        c.url = "http://127.0.0.1:9".into();
        c.set("model", serde_json::json!("m"));
        let tp = crate::textgen::TgPrompt {
            prompt: String::new(),
            messages: vec![crate::prompt::ChatMsg {
                role: "user".into(),
                content: "Hello".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            }],
            stop: Vec::new(),
            guard: Vec::new(),
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            extra_fields: Vec::new(),
            split: 0,
            view: 0,
            hidden: 0,
            warn: None,
            lore_state: crate::lorebook::LoreState::default(),
        };

        // Off by default: no tools and no schema reserve.
        assert!(!a.tools_enabled());
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert!(!req.tools_offered);
        assert!(req.body.get("tools").is_none());

        a.chat_session.tools.enabled = true;
        // The base build has no built-in tools: enabling tools with no active
        // tool provider offers none.
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert!(!req.tools_offered);
        assert!(req.body.get("tools").is_none());

        let req = a.direct_from_prompt(&c, &tp, false).unwrap();
        assert!(!req.tools_offered);
        assert!(req.body.get("tools").is_none());

        a.chat_session.tools.enabled = false;
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert!(!req.tools_offered);
        assert!(req.body.get("tools").is_none());

        // Per-chat override wins over the config default.
        a.chat_session
            .chat
            .header_mut()
            .set_tools_override(Some(true));
        assert!(a.tools_enabled());
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert!(!req.tools_offered);
        a.chat_session
            .chat
            .header_mut()
            .set_tools_override(Some(false));
        a.chat_session.tools.enabled = true;
        assert!(!a.tools_enabled());
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert!(!req.tools_offered);
    }

    #[test]
    fn regen_or_swipe_history_ending_on_character_needs_the_empty_send_cue() {
        // After an empty send the reply follows the greeting directly; regen
        // and swipe exclude that reply, leaving the character's message last.
        let after_greeting = [chat::assistant_message("Tarpi", "Hello!", "m", "t", "t")];
        assert!(history_ends_on_character(&after_greeting));
        // A normal reply follows the user's message, so regen/swipe leave the
        // user message last and need no cue.
        let after_user = [chat::user_message("Bob", "Hi")];
        assert!(!history_ends_on_character(&after_user));
        // An empty kept history (first message) has no character turn to cue.
        assert!(!history_ends_on_character(&[]));
    }
    fn app_with(msgs: Vec<chat::Message>) -> App {
        let chat = ChatState::from_parts(
            "",
            "",
            "",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            msgs,
        );
        let a = App::for_test(serde_json::json!({}), Character::default(), chat);
        let dir =
            std::env::temp_dir().join(format!("tarpi-gen-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        a.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir));
        a
    }

    #[test]
    fn preset_extra_fields_cannot_override_protected_request_fields() {
        let mut a = app();
        let mut c = crate::conn::Connection::new("chat", "t").unwrap();
        c.url = "http://127.0.0.1:9".into();
        c.set("model", serde_json::json!("m"));
        let tp = crate::textgen::TgPrompt {
            prompt: String::new(),
            messages: vec![crate::prompt::ChatMsg {
                role: "user".into(),
                content: "Keep me".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            }],
            stop: Vec::new(),
            guard: Vec::new(),
            local_variables: Vec::new(),
            global_variables: Vec::new(),
            extra_fields: vec![
                ("assistant_prefill".into(), serde_json::json!("ok")),
                (
                    "messages".into(),
                    serde_json::json!([{"role":"user","content":"hijacked"}]),
                ),
                ("tools".into(), serde_json::json!([{"type":"function"}])),
                ("tool_choice".into(), serde_json::json!("required")),
                ("stream".into(), serde_json::json!(false)),
            ],
            split: 0,
            view: 0,
            hidden: 0,
            warn: None,
            lore_state: crate::lorebook::LoreState::default(),
        };
        let req = a.direct_from_prompt(&c, &tp, true).unwrap();
        assert_eq!(req.body["assistant_prefill"], "ok");
        assert_eq!(req.body["messages"][0]["content"], "Keep me");
        assert!(req.body.get("tools").is_none());
        assert!(req.body.get("tool_choice").is_none());
        assert_eq!(req.body["stream"], true);
    }

    #[test]
    fn persisted_tool_traces_are_never_replayed_as_history() {
        let calls = vec![crate::tools::ToolCall::new(
            "c1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        let a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_tool_call_message("Tarpi", "", &calls, "m", "t", "t"),
            chat::tool_result_message("c1", crate::tools::ROLL_DICE, r#"{"total":4}"#, false),
            chat::assistant_message("Tarpi", "It is four.", "m", "t", "t"),
        ]);
        let inputs = a.prompt_inputs(4, false, None, false, false);
        let contents: Vec<String> = inputs
            .history
            .iter()
            .map(|m| chat::mes(m).to_string())
            .collect();
        assert_eq!(contents, ["roll", "It is four."]);
        assert!(inputs.history.iter().all(|m| !chat::is_tool_trace(m)));

        // During an active regenerate follow-up, the original assistant is
        // excluded while the live trace after it is included.
        let mut a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_message("Tarpi", "old reply", "m", "t", "t"),
            chat::assistant_tool_call_message("Tarpi", "", &calls, "m", "t", "t"),
            chat::tool_result_message("c1", crate::tools::ROLL_DICE, r#"{"total":4}"#, false),
        ]);
        a.chat_session.tool_turn_active = true;
        a.chat_session.tool_replace_last = true;
        let trace_start = a.chat_session.chat.trailing_tool_trace_start().unwrap();
        let inputs = a.prompt_inputs(trace_start - 1, false, None, false, false);
        let contents: Vec<String> = inputs
            .history
            .iter()
            .map(|m| chat::mes(m).to_string())
            .collect();
        assert_eq!(contents[0], "roll");
        assert!(!contents.iter().any(|c| c == "old reply"), "{contents:?}");
        assert!(
            contents.iter().any(|c| c == r#"{"total":4}"#),
            "{contents:?}"
        );
    }

    #[tokio::test]
    async fn continuing_a_reply_keeps_its_existing_reasoning() {
        let old = "*I'll wait*";
        let finish_continue = |reasoning: &str| {
            let mut a = app_with(vec![chat::assistant_message("Al", old, "m", "t", "t")]);
            let mut m = a.chat_session.chat.messages()[0].clone();
            chat::set_reasoning(&mut m, Some("old thoughts"));
            a.chat_session.chat.set_messages(vec![m]);
            let mut p = super::super::types::Pending::streamed(" and watch.");
            p.continue_from = Some(old.to_string());
            p.reasoning = reasoning.to_string();
            p.started = chat::now_iso();
            a.runtime.jobs.set_pending(p);
            a
        };

        // No new reasoning in the continuation: the earlier thoughts stay.
        let mut a = finish_continue("");
        a.finish_generation(super::super::types::Outcome::Done)
            .await;
        let last = a.chat_session.chat.messages().last().unwrap();
        assert_eq!(chat::reasoning_of(last), Some("old thoughts"));

        // A continuation with its own thinking appends to the earlier thoughts.
        let mut a = finish_continue("new thoughts");
        a.finish_generation(super::super::types::Outcome::Done)
            .await;
        let last = a.chat_session.chat.messages().last().unwrap();
        assert_eq!(
            chat::reasoning_of(last),
            Some("old thoughts\n\nnew thoughts")
        );
    }

    #[tokio::test]
    async fn continue_while_editing_does_not_change_the_message() {
        let mut a = app_with(vec![chat::assistant_message(
            "Al",
            "*I'll wait*",
            "m",
            "t",
            "t",
        )]);
        a.begin_edit(0);
        assert!(a.chat_session.editing.is_some());
        a.continue_message().await;
        assert_eq!(
            chat::mes(&a.chat_session.chat.messages()[0]),
            "*I'll wait*",
            "the message is not changed while editing"
        );
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("finish editing"), "{status}");
    }

    #[tokio::test]
    async fn tool_round_on_regen_keeps_the_old_reply_and_swipes_when_followup_fails() {
        let mut a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_message("Tarpi", "old reply", "m", "t", "t"),
        ]);
        a.chat_session.tools.max_rounds = 1;
        let mut p = super::super::types::Pending::streamed("");
        p.replace_last = true;
        p.started = chat::now_iso();
        p.tool_calls = vec![crate::tools::ToolCall::new(
            "c1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        // No API connection: the follow-up aborts cleanly.
        a.finish_tool_round(p, false).await;
        let msgs = a.chat_session.chat.messages();
        assert_eq!(msgs.len(), 2, "old reply not deleted");
        assert_eq!(chat::mes(&msgs[1]), "old reply");
        assert_eq!(chat::swipe_pos(&msgs[1]).unwrap().1, 1);
        assert!(!a.chat_session.tool_turn_active);
        assert!(!msgs.iter().any(chat::is_tool_trace));
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("no API connection"), "{status}");
    }

    #[tokio::test]
    async fn final_prose_after_tools_swipes_the_old_reply_and_trace_is_not_saved() {
        let calls = vec![crate::tools::ToolCall::new(
            "c1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        let mut a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_message("Tarpi", "old reply", "m", "t", "t"),
            chat::assistant_tool_call_message("Tarpi", "", &calls, "m", "t", "t"),
            chat::tool_result_message("c1", crate::tools::ROLL_DICE, r#"{"total":4}"#, false),
        ]);
        a.chat_session.tool_turn_active = true;
        a.chat_session.tool_replace_last = true;
        a.chat_session.tool_rounds = 1;
        let mut p = super::super::types::Pending::streamed("new reply");
        p.replace_last = true;
        p.started = chat::now_iso();
        a.runtime.jobs.set_pending(p);
        a.finish_generation(super::super::types::Outcome::Done)
            .await;
        let msgs = a.chat_session.chat.messages();
        // user, trace rows, then the final assistant message (old + new swipe)
        assert!(msgs.iter().any(chat::is_tool_trace));
        let last = msgs.last().unwrap();
        assert_eq!(chat::mes(last), "new reply");
        assert_eq!(
            chat::swipe_pos(last).unwrap().1,
            2,
            "old reply kept as swipe"
        );
        let saved = a.chat_session.chat.lines_text();
        assert!(
            !saved.contains("tool_calls")
                && !saved.contains("tool_result")
                && !saved.contains("\"role\":\"tool\""),
            "tool trace is not persisted: {saved}"
        );
    }

    #[tokio::test]
    async fn blocked_tool_followup_clears_the_dangling_trace() {
        let calls = vec![crate::tools::ToolCall::new(
            "c1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        let mut a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_tool_call_message("Tarpi", "", &calls, "m", "t", "t"),
            chat::tool_result_message("c1", crate::tools::ROLL_DICE, r#"{"total":4}"#, false),
        ]);
        a.chat_session.tool_turn_active = true;
        a.chat_session.tool_rounds = 1;
        a.runtime
            .jobs
            .set_pending(super::super::types::Pending::streamed("busy"));
        a.start_generation_mode_inner(false, false, false, true, true, None)
            .await;
        assert!(!a.chat_session.tool_turn_active);
        assert!(!a
            .chat_session
            .chat
            .messages()
            .iter()
            .any(chat::is_tool_trace));
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("tool follow-up stopped"), "{status}");
    }

    #[tokio::test]
    async fn round_cap_with_only_stray_tool_calls_clears_trace_and_says_why() {
        let calls = vec![crate::tools::ToolCall::new(
            "c1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        let mut a = app_with(vec![
            chat::user_message("Bob", "roll"),
            chat::assistant_tool_call_message("Tarpi", "", &calls, "m", "t", "t"),
            chat::tool_result_message("c1", crate::tools::ROLL_DICE, r#"{"total":4}"#, false),
        ]);
        a.chat_session.tool_turn_active = true;
        a.chat_session.tool_rounds = 1;
        a.chat_session.tools.max_rounds = 1;
        let mut p = super::super::types::Pending::streamed("");
        p.tool_calls = vec![crate::tools::ToolCall::new(
            "c2",
            crate::tools::ROLL_DICE,
            r#"{"formula":"d6"}"#,
        )];
        a.runtime.jobs.set_pending(p);
        a.finish_generation(super::super::types::Outcome::Done)
            .await;
        assert!(!a.chat_session.tool_turn_active);
        assert!(!a
            .chat_session
            .chat
            .messages()
            .iter()
            .any(chat::is_tool_trace));
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("round limit"), "{status}");
    }

    #[tokio::test]
    async fn an_ask_tool_call_pauses_for_the_user_and_records_the_answer() {
        let mut a = app_with(Vec::new());
        let ask = |id: &str| {
            crate::tools::ToolCall::new(
                id,
                crate::tools::ASK,
                r#"{"title":"Pick","question":"Which way?","choices":["Left","Right"],"allow_custom":true}"#,
            )
        };
        a.chat_session.tool_turn_active = true;
        a.chat_session
            .chat
            .push_message(chat::user_message("Bob", "Ask me something"));
        a.chat_session
            .chat
            .push_message(chat::assistant_tool_call_message(
                "Tarpi",
                "",
                &[ask("a1"), ask("a2")],
                "m",
                "t",
                "t",
            ));
        a.continue_tool_calls(vec![ask("a1"), ask("a2")]).await;
        let pending = a.chat_session.pending_ask.as_ref().expect("ask is shown");
        assert_eq!(pending.call.id, "a1");
        assert_eq!(pending.request.choices, ["Left", "Right"]);
        assert!(pending.request.allow_custom);

        // Answering the first ask records its tool result and shows the next
        // ask from the same batch; the trace is still turn-local.
        a.answer_ask("Left".into(), false).await;
        let pending = a.chat_session.pending_ask.as_ref().expect("second ask");
        assert_eq!(pending.call.id, "a2");
        let result = a
            .chat_session
            .chat
            .messages()
            .iter()
            .find(|m| chat::is_tool_result(m))
            .expect("first answer stored");
        let v: serde_json::Value = serde_json::from_str(chat::mes(result)).unwrap();
        assert_eq!(v["answer"], "Left");
        assert_eq!(v["custom"], false);

        // Esc stops the rest of the tool turn and drops the trace.
        a.cancel_ask();
        assert!(a.chat_session.pending_ask.is_none());
        assert!(!a.chat_session.tool_turn_active);
        assert_eq!(a.chat_session.tool_rounds, 0);
        let msgs = a.chat_session.chat.messages();
        assert_eq!(msgs.len(), 1, "only the user message remains");
        assert!(chat::is_user(&msgs[0]));
    }

    #[tokio::test]
    async fn ask_answers_are_capped_like_other_tool_results() {
        let mut a = app_with(Vec::new());
        a.chat_session.tools.max_result_chars = 128;
        let ask = |id: &str| {
            crate::tools::ToolCall::new(
                id,
                crate::tools::ASK,
                r#"{"title":"Pick","question":"Which?","choices":["Yes"],"allow_custom":true}"#,
            )
        };
        a.chat_session.tool_turn_active = true;
        a.chat_session
            .chat
            .push_message(chat::user_message("Bob", "Ask"));
        a.chat_session
            .chat
            .push_message(chat::assistant_tool_call_message(
                "Tarpi",
                "",
                &[ask("a1"), ask("a2")],
                "m",
                "t",
                "t",
            ));
        a.continue_tool_calls(vec![ask("a1"), ask("a2")]).await;
        a.answer_ask("x".repeat(500), true).await;
        let result = a
            .chat_session
            .chat
            .messages()
            .iter()
            .find(|m| chat::is_tool_result(m))
            .expect("answer result stored");
        assert!(
            chat::mes(result).chars().count() <= 128,
            "{} chars",
            chat::mes(result).chars().count()
        );
        let v: serde_json::Value = serde_json::from_str(chat::mes(result)).unwrap();
        assert_eq!(v["truncated"], true);
        assert!(a.chat_session.pending_ask.is_some(), "second ask still up");
        a.cancel_ask();
    }

    #[tokio::test]
    async fn one_shot_chat_keeps_an_ask_open_instead_of_cancelling() {
        let mut a = app_with(Vec::new());
        a.chat_session.chat.set_one_shot();
        let ask = crate::tools::ToolCall::new(
            "a1",
            crate::tools::ASK,
            r#"{"title":"Pick","question":"Which?","choices":["Yes"]}"#,
        );
        a.chat_session.tool_turn_active = true;
        a.chat_session
            .chat
            .push_message(chat::user_message("Bob", "Ask"));
        a.chat_session
            .chat
            .push_message(chat::assistant_tool_call_message(
                "Tarpi",
                "",
                &[ask.clone()],
                "m",
                "t",
                "t",
            ));
        a.continue_tool_calls(vec![ask]).await;
        a.cancel_ask();
        assert!(
            a.chat_session.pending_ask.is_some(),
            "one-shot keeps the question open"
        );
        let status = &a.ui.status.as_ref().expect("status").0;
        assert!(status.contains("one-shot"), "{status}");
        assert!(a
            .chat_session
            .chat
            .messages()
            .iter()
            .any(chat::is_tool_trace));
    }
}

impl App {
    /// Synthetic streamed delivery from a plugin (`generation.deliver`).
    /// A stale job token is rejected; the host keeps stamps, leak guards,
    /// saves, and final message insertion.
    pub(crate) fn plugin_deliver(
        &mut self,
        token: &str,
        chunks: &serde_json::Value,
        reasoning: Option<&str>,
        end: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, tarpi_plugin_protocol::PluginError> {
        if self.runtime.jobs.pending().is_none() {
            return Err(tarpi_plugin_protocol::PluginError::new(
                tarpi_plugin_protocol::error_code::CONFLICT,
                "no generation is waiting for synthetic delivery",
            ));
        }
        if !token.is_empty() && token != self.runtime.plugin_job_token {
            return Err(tarpi_plugin_protocol::PluginError::new(
                tarpi_plugin_protocol::error_code::CONFLICT,
                "stale job token for generation.deliver",
            ));
        }
        let mut delivered = 0usize;
        let mut push_text = |this: &mut App, text: &str, tokens: usize| {
            let tps = this.streaming_speed();
            let now = Instant::now();
            if let Some(p) = this.runtime.jobs.pending_mut() {
                p.push_chunk(text, tokens);
                p.reveal(tps, now);
            }
        };
        if let Some(s) = chunks.as_str() {
            push_text(self, s, s.split_whitespace().count());
            delivered += 1;
        } else if let Some(arr) = chunks.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_text(self, s, s.split_whitespace().count());
                    delivered += 1;
                } else if let Some(obj) = item.as_object() {
                    if let Some(t) = obj.get("text").and_then(|v| v.as_str()) {
                        push_text(self, t, t.split_whitespace().count());
                        delivered += 1;
                    }
                    if let Some(r) = obj.get("reasoning").and_then(|v| v.as_str()) {
                        self.runtime.jobs.push_reasoning(r);
                        delivered += 1;
                    }
                    if let Some(calls) = obj.get("tool_calls").and_then(|v| v.as_array()) {
                        for c in calls {
                            if let Some(tc) = crate::tools::ToolCall::from_wire_value(c) {
                                if let Some(p) = self.runtime.jobs.pending_mut() {
                                    p.tool_calls.push(tc);
                                    delivered += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(r) = reasoning {
            self.runtime.jobs.push_reasoning(r);
            delivered += 1;
        }
        if let Some(end) = end {
            let status = match end {
                serde_json::Value::Bool(true) => Some(None),
                serde_json::Value::Bool(false) | serde_json::Value::Null => None,
                serde_json::Value::String(s) if s == "error" => Some(Some(String::new())),
                serde_json::Value::String(s) if s == "cancelled" => Some(Some("cancelled".into())),
                serde_json::Value::String(_) => Some(None),
                serde_json::Value::Object(o) => {
                    let status = o.get("status").and_then(|v| v.as_str()).unwrap_or("done");
                    if status == "error" {
                        Some(Some(
                            o.get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("synthetic stream error")
                                .to_string(),
                        ))
                    } else {
                        Some(None)
                    }
                }
                _ => None,
            };
            if let Some(outcome) = status {
                self.runtime.plugin_gen_outcome = Some(outcome);
            }
        }
        Ok(serde_json::json!({
            "delivered": delivered,
            "job_token": self.runtime.plugin_job_token,
        }))
    }

    pub(crate) async fn apply_plugin_generation_outcome(&mut self) {
        let Some(outcome) = self.runtime.plugin_gen_outcome.take() else {
            return;
        };
        if self.runtime.jobs.pending().is_none() {
            return;
        }
        match outcome {
            None => self.end_generation(Outcome::Done).await,
            Some(err) => self.end_generation(Outcome::Failed(err)).await,
        }
    }
}
