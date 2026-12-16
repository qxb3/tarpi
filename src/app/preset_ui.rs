//! The `/presets` windows: choose an RP preset, edit it and its format
//! strings, manage its prompt blocks, flip its variables and read its
//! lint. The block/var/lint screen itself is drawn in `ui::draw_preset_screen`.

use super::App;
use super::CardModal;
use super::KeyCode;
use super::KeyEvent;
use super::KeyModifiers;
use super::NEW_PRESET;
use super::PickItem;
use super::PickKind;
use super::Picker;
use super::PresetScreen;
use super::PresetScreenKind;
use super::RenderState;
use super::conn;
use super::persona;
use super::prompt;


impl App {
    /// `/presets`: choose, create, edit or delete an RP preset. `e` opens
    /// the tabbed edit session (form / blocks / variables / lint); a file
    /// is imported with `/import`.
    /// Build the preset picker rows: reads (cached) and lints every
    /// preset file. Runs on a blocking lane, never the UI thread:
    /// opening `/presets` used to do exactly this work inline.
    fn preset_picker_items() -> Vec<PickItem> {
        let active = crate::preset::active_id();
        let mut items = vec![
            PickItem {
                key: NEW_PRESET.to_string(),
                label: "+ new preset".to_string(),
                detail: String::new(),
                current: false,
                deletable: false,
                editable: false,
            },
        ];
        // The built-in default preset heads the list: synthesized in code
        // (its edits live in their own backing store), editable like any
        // preset but never deletable.
        if let Some(none) = crate::preset::load(crate::preset::NONE_ID) {
            let enabled = none.ordered_blocks().iter().filter(|(_, e)| *e).count();
            items.push(PickItem {
                label: none.name.clone(),
                detail: format!(
                    "{} blocks \u{b7} {} on \u{b7} built-in",
                    none.prompts.len(),
                    enabled
                ),
                current: active.is_none()
                    || active.as_deref() == Some(crate::preset::NONE_ID),
                deletable: false,
                editable: true,
                key: crate::preset::NONE_ID.to_string(),
            });
        }
        for p in crate::preset::list_cached().iter() {
            let enabled = p.ordered_blocks().iter().filter(|(_, e)| *e).count();
            let errors = crate::preset::lint_errors(&crate::preset::lint(&p));
            items.push(PickItem {
                label: p.name.clone(),
                detail: format!(
                    "{} blocks \u{b7} {} on{}",
                    p.prompts.len(),
                    enabled,
                    if errors > 0 {
                        format!(" \u{b7} {errors} lint error(s)")
                    } else {
                        String::new()
                    }
                ),
                current: active.as_deref() == Some(p.id.as_str()),
                deletable: true,
                editable: true,
                key: p.id.clone(),
            });
        }
        items
    }

    pub(super) async fn open_preset_picker(&mut self) {
        // Fire-and-forget on the Scan lane: the loop keeps drawing
        // ("loading presets…") while the list+lint runs on the
        // blocking pool, instead of awaiting it inline and freezing
        // redraws until it finishes. The stamped result opens the
        // picker when it lands (`apply_preset_picker_ready`).
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No loop attached (tests): build inline as before.
            let items = Self::preset_picker_items();
            let picker = Picker::new("presets", items);
            self.ui.windows.set_picker(Some((PickKind::Presets, picker)));
            return;
        };
        self.set_status("loading presets\u{2026}", false);
        let stamp = self.stamp();
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let _permit = services
                .lanes
                .acquire(crate::services::Lane::Scan, &services.stats)
                .await;
            match tokio::task::spawn_blocking(Self::preset_picker_items).await {
                Ok(items) => {
                    let _ = inbox
                        .send(crate::services::UiMsg::PresetPickerReady { stamp, items })
                        .await;
                }
                Err(e) => {
                    let _ = inbox
                        .send(crate::services::UiMsg::JobFailed(format!(
                            "preset list {}",
                            crate::services::describe_join_failure(e)
                        )))
                        .await;
                }
            }
        });
    }

    /// Apply a finished preset-picker load: open the picker iff the
    /// stamp is still current. Returns whether the picker opened.
    pub(crate) fn apply_preset_picker_ready(
        &mut self,
        stamp: crate::services::Stamp,
        items: Vec<PickItem>,
    ) -> bool {
        if !self.stamp_current(&stamp) {
            return false;
        }
        let picker = Picker::new("presets", items);
        self.ui.windows.set_picker(Some((PickKind::Presets, picker)));
        true
    }

    /// `e` on a preset row: the tabbed edit session, opening on the form
    /// page. Blocks / variables / lint are its other pages (Tab switches,
    /// like `/prompt`).
    pub(super) async fn open_preset_edit(&mut self, id: String) {
        // One file read+parse, on the blocking pool rather than the UI
        // task (the picker is already open behind this).
        let id_for_load = id.clone();
        let loaded = tokio::task::spawn_blocking(move || crate::preset::load(&id_for_load))
            .await
            .ok()
            .flatten();
        let Some(p) = loaded else {
            self.set_status(format!("no preset '{id}'"), true);
            return;
        };
        let mut screen = PresetScreen::new(PresetScreenKind::Form);
        screen.preset_id = Some(id.clone());
        screen.preset = Some(p.clone());
        let mut form = CardModal::preset_form(&p, &self.chat_session.input);
        form.set_tabs(
            PresetScreenKind::TABS.to_vec(),
            PresetScreenKind::Form.tab_index(),
        );
        self.ui.windows.set_card_modal(Some(form));
        self.ui.windows.set_preset_form_edit(Some(Some(id)));
        self.ui.windows.set_preset_screen(Some(screen));
    }

    /// Show page `index` of the preset edit session (0 preset, 1 blocks,
    /// 2 variables, 3 lint), keeping the form page — and its unsaved
    /// edits — intact while another page shows. Viewing is side-effect
    /// free: the non-form pages work on the screen's own preset snapshot
    /// (`screen.preset`), never by activating the preset (no sampler
    /// apply, no `api.yaml` write, no active-preset switch).
    pub(super) async fn switch_preset_tab(&mut self, index: usize) {
        let Some(mut screen) = self.ui.windows.take_preset_screen() else {
            return;
        };
        let target = PresetScreenKind::at_tab(index);
        if screen.kind == target {
            self.ui.windows.set_preset_screen(Some(screen));
            return;
        }
        // Leaving the form page: stash its modal with whatever is typed.
        if screen.kind == PresetScreenKind::Form {
            if let Some(m) = self.ui.windows.card_modal_mut() {
                m.sync();
            }
            screen.form = self.ui.windows.take_card_modal();
        }
        if target == PresetScreenKind::Form {
            if let Some(mut m) = screen.form.take() {
                m.set_tabs(
                    PresetScreenKind::TABS.to_vec(),
                    PresetScreenKind::Form.tab_index(),
                );
                self.ui.windows.set_card_modal(Some(m));
            }
        }
        screen.kind = target;
        screen.sel = 0;
        screen.scroll = 0;
        screen.filter.clear();
        screen.filtering = false;
        screen.confirm_delete = None;
        self.ui.windows.set_preset_screen(Some(screen));
    }

    fn bump_prompt_version(&mut self) {
        self.runtime.config.bump_version();
        self.runtime.metrics.invalidate_prompt();
    }

    /// Rebuild the regex engine from the active preset in the background
    ///: compile on the Prompt lane, swap the `Arc` when the
    /// stamped result lands; the old engine serves until then. Falls
    /// back to a synchronous build when no inbox is attached (tests).
    /// Kick the deferred background engine build (called by `main`
    /// right after the inbox is attached, before the first frame).
    pub(crate) fn kick_regex_engine(&mut self) {
        if self.chat_session.engine_deferred {
            self.refresh_regex_engine();
        }
    }

    pub(super) fn refresh_regex_engine(&mut self) {
        self.runtime.revisions.bump_preset();
        self.chat_session.engine_deferred = true;
        let preset = self.chat_session.preset.clone();
        let stamp = self.stamp();
        let Some(tx) = self.runtime.inbox_tx.clone() else {
            self.apply_regex_ready_sync(preset);
            return;
        };
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let _permit = services
                .lanes
                .acquire(crate::services::Lane::Prompt, &services.stats)
                .await;
            let engine = tokio::task::spawn_blocking(move || match &preset {
                Some(p) => crate::regexscript::RegexEngine::from_preset(p),
                None => crate::regexscript::RegexEngine::default(),
            })
            .await
            .unwrap_or_default();
            let _ = tx
                .send(crate::services::UiMsg::RegexReady {
                    stamp,
                    engine: std::sync::Arc::new(engine),
                })
                .await;
        });
    }

    fn apply_regex_ready_sync(&mut self, preset: Option<crate::preset::Preset>) {
        self.chat_session.regex_engine = std::sync::Arc::new(match &preset {
            Some(p) => crate::regexscript::RegexEngine::from_preset(p),
            None => crate::regexscript::RegexEngine::default(),
        });
        self.chat_session.engine_deferred = false;
        let _ = self
            .chat_session.engine_watch
            .send_replace((self.runtime.revisions.preset_rev(), self.chat_session.regex_engine.clone()));
        self.ui.render.clear_regex_cache();
        self.runtime.metrics.invalidate_prompt();
    }

    /// Apply a background-built engine iff it was built for the current
    /// preset revision. Only the preset revision (and session) gate the
    /// swap: an engine depends on nothing else, and checking e.g.
    /// `chat_rev` would reject the startup build whenever the user
    /// sends a message before it lands — deadlocking prompt jobs that
    /// wait on the readiness watch.
    pub(crate) fn apply_regex_ready(
        &mut self,
        stamp: &crate::services::Stamp,
        engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    ) -> bool {
        if stamp.session == self.runtime.session.id && stamp.preset_rev == self.runtime.revisions.preset_rev() {
            self.chat_session.regex_engine = engine;
            self.chat_session.engine_deferred = false;
            let _ = self
                .chat_session.engine_watch
                .send_replace((stamp.preset_rev, self.chat_session.regex_engine.clone()));
            self.ui.render.clear_regex_cache();
            // Stats were computed against the pre-swap engine's prompt.
            self.runtime.metrics.invalidate_prompt();
            true
        } else {
            false
        }
    }

    /// Whether preset display transforms render natively (`native`) or
    /// the model's raw text is shown (`raw`, `/formatting` Display).
    pub(super) fn preset_display_native(&self) -> bool {
        self.runtime.config.power_user().preset_display != "raw"
    }

    /// One saved message's display text: name macros substituted, then
    /// the preset's display scripts applied and their HTML converted to
    /// terminal text with colour ranges. Cached per (index, text hash);
    /// the stored chat text is never touched.
    pub(super) fn preset_display_text(
        &self,
        render: &mut RenderState,
        idx: usize,
        raw: &str,
        is_user: bool,
        depth_from_end: usize,
    ) -> (String, Vec<crate::regexscript::TextRange>) {
        let text = prompt::subst_display(raw, self.runtime.config.user_name(), &self.chat_session.character.name);
        if self.chat_session.regex_engine.is_empty() || !self.preset_display_native() {
            return (text, Vec::new());
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let key = (idx, h.finish());
        if let Some(hit) = render.regex_cached(key) {
            return hit;
        }
        let placement = if is_user { 1 } else { 2 };
        let transformed = self
            .chat_session.regex_engine
            .apply_display(&text, placement, Some(depth_from_end));
        let rendered = crate::regexscript::html_to_text(&transformed);
        render.cache_regex(key, rendered.clone());
        rendered
    }

    /// Persist the connection this App holds (after sampler application).
    async fn persist_connection(&self) -> anyhow::Result<()> {
        let Some(c) = self.runtime.backend.connection() else {
            return Ok(());
        };
        let mut store = conn::Store::load_async(&self.runtime.services).await?;
        if let Some(slot) = store.connections.iter_mut().find(|x| x.name == c.name) {
            *slot = c.clone();
        }
        store.save_async(&self.runtime.services).await
    }

    /// Make `id` the active preset: snapshot it, apply its samplers to the
    /// active connection when the preset says so, and say what happened.
    pub(super) async fn activate_preset(&mut self, id: &str) {
        let id_owned = id.to_string();
        let activated = tokio::task::spawn_blocking(move || crate::preset::activate(&id_owned))
            .await;
        let activated = match activated {
            Ok(r) => r,
            Err(e) => Err(anyhow::anyhow!(
                "preset activation {}",
                crate::services::describe_join_failure(e)
            )),
        };
        match activated {
            Ok(p) => {
                let name = p.name.clone();
                let apply = p.apply_samplers;
                self.chat_session.preset = Some(p.clone());
                self.runtime.config
                    .files_mut()
                    .set_preset_fingerprint(crate::preset::disk_fingerprint(&p.id));
                self.refresh_regex_engine();
                self.bump_prompt_version();
                let mut report = format!("preset {name} on");
                // Switching presets clears the previous preset's stamped
                // samplers first (item 2), whether or not the new one applies.
                let old_stamp = self
                    .runtime.backend
                    .connection()
                    .map(|c| c.preset_stamp.clone())
                    .unwrap_or_default();
                if self.runtime.backend.has_connection() && !old_stamp.is_empty() {
                    if let Some(c) = self.runtime.backend.connection_mut() {
                        crate::preset::clear_preset_samplers(c, &old_stamp);
                    }
                }
                if apply {
                    if self.runtime.backend.has_connection() {
                        let map = match self.runtime.backend.connection_mut() {
                            Some(c) => crate::preset::apply_to_connection(&p, c),
                            None => crate::preset::SamplerMap::default(),
                        };
                        match self.persist_connection().await {
                            Ok(()) => {
                                report.push_str(&format!(" \u{b7} {}", map.summary()));
                                if !old_stamp.is_empty() {
                                    report.push_str(
                                        " \u{b7} previous preset's samplers cleared (earlier values not restored)",
                                    );
                                }
                            }
                            Err(e) => report.push_str(&format!(" \u{b7} could not save api.yaml: {e:#}")),
                        }
                        if !map.dropped.is_empty() || !map.clamped.is_empty() {
                            report.push_str(" (its lint tab in /presets shows what)");
                        }
                    } else {
                        report.push_str(" \u{b7} no connection: samplers not applied");
                    }
                } else if self.runtime.backend.has_connection() && !old_stamp.is_empty() {
                    match self.persist_connection().await {
                        Ok(()) => report.push_str(
                            " \u{b7} previous preset's samplers cleared (earlier values not restored)",
                        ),
                        Err(e) => report.push_str(&format!(" \u{b7} could not save api.yaml: {e:#}")),
                    }
                }
                let errors = crate::preset::lint_errors(&crate::preset::lint(&p));
                if errors > 0 {
                    report.push_str(&format!(" \u{b7} {errors} lint error(s)"));
                }
                self.set_status(report, false);
            }
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }

    pub(super) async fn preset_delete(&mut self, id: &str) {
        if id == crate::preset::NONE_ID {
            if let Some((_, p)) = self.ui.windows.picker_mut() {
                p.note = Some((
                    "the built-in none preset cannot be deleted".to_string(),
                    true,
                ));
            }
            return;
        }
        if crate::preset::active_id().as_deref() == Some(id) {
            if let Some((_, p)) = self.ui.windows.picker_mut() {
                p.note = Some((
                    "that preset is in use \u{2014} switch to another one (or none) first"
                        .to_string(),
                    true,
                ));
            }
            return;
        }
        match crate::preset::remove_async(&self.runtime.services, id).await {
            Ok(()) => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    p.remove(id);
                    p.note = Some((format!("deleted preset {id}"), false));
                }
            }
            Err(e) => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    p.note = Some((format!("{:#}", e), true));
                }
            }
        }
    }

    /// Import an RP preset from already-fetched bytes (the unified
    /// `/import`): the write + reload + lint run on the blocking pool
    /// under a Save-lane permit in a session job, and the composed
    /// status text returns over the inbox. No-inbox (tests) awaits
    /// the same blocking closure inline.
    pub(super) async fn dispatch_preset_import(&mut self, bytes: Vec<u8>, stem: String) {
        let work = move || -> Result<String, String> {
            let outcome = crate::preset::import_bytes(&bytes, &stem, None, false)
                .map_err(|e| format!("{e:#}"))?;
            let id = outcome.id().to_string();
            let (verb, name) = match &outcome {
                persona::Imported::Added(id) => ("added", id.clone()),
                persona::Imported::Updated(id) => ("updated", id.clone()),
                persona::Imported::Skipped(id) => ("skipped (identical one already here)", id.clone()),
            };
            let loaded = crate::preset::load(&id);
            let display = loaded
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or(name);
            let notes = loaded.map(|p| crate::preset::lint(&p).len()).unwrap_or(0);
            Ok(format!(
                "preset {verb}: {display}{}",
                if notes > 0 {
                    format!(" ({notes} lint note{}; l in /presets shows them)", if notes == 1 { "" } else { "s" })
                } else {
                    String::new()
                }
            ))
        };
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No loop attached (tests): run the blocking closure inline.
            match tokio::task::spawn_blocking(work).await {
                Ok(Ok(msg)) => self.set_status(msg, false),
                Ok(Err(e)) => self.set_status(e, true),
                Err(e) => self.set_status(
                    format!("preset import {}", crate::services::describe_join_failure(e)),
                    true,
                ),
            }
            return;
        };
        self.set_status("importing preset\u{2026}", false);
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let _permit = services
                .lanes
                .acquire(crate::services::Lane::Save, &services.stats)
                .await;
            let out = match tokio::task::spawn_blocking(work).await {
                Ok(r) => r,
                Err(e) => Err(format!(
                    "preset import {}",
                    crate::services::describe_join_failure(e)
                )),
            };
            let _ = inbox.send(crate::services::UiMsg::PresetImported(out)).await;
        });
    }

    /// Apply a finished preset import's status line.
    pub(crate) fn apply_preset_imported(&mut self, res: Result<String, String>) {
        match res {
            Ok(msg) => self.set_status(msg, false),
            Err(e) => self.set_status(e, true),
        }
    }

    // ---- the preset form ------------------------------------------------

    pub(super) async fn open_preset_form(&mut self, id: Option<String>) {
        let p = match &id {
            Some(id) => {
                let id_for_load = id.clone();
                let loaded = tokio::task::spawn_blocking(move || crate::preset::load(&id_for_load))
                    .await
                    .ok()
                    .flatten();
                match loaded {
                    Some(p) => p,
                    None => {
                        self.set_status(format!("no preset '{id}'"), true);
                        return;
                    }
                }
            }
            None => crate::preset::Preset::default(),
        };
        self.ui.windows.set_card_modal(Some(CardModal::preset_form(&p, &self.chat_session.input)));
        self.ui.windows.set_preset_form_edit(Some(id));
    }

    fn apply_preset_form_fields(p: &mut crate::preset::Preset, m: &CardModal) {
        p.name = m.value("name");
        p.apply_samplers = m.value("apply_samplers") == "on";
        p.wi_format = m.value("wi_format");
        p.scenario_format = m.value("scenario_format");
        p.personality_format = m.value("personality_format");
        p.new_chat_prompt = m.value("new_chat_prompt");
        p.new_example_chat_prompt = m.value("new_example_chat_prompt");
        p.continue_nudge_prompt = m.value("continue_nudge_prompt");
        p.continue_postfix = m.value("continue_postfix");
        p.impersonation_prompt = m.value("impersonation_prompt");
        p.assistant_prefill = m.value("assistant_prefill");
        p.send_if_empty = m.value("send_if_empty");
        p.names_behavior = m
            .value("names_behavior")
            .trim()
            .parse()
            .unwrap_or(0);
        p.squash_system_messages = m.value("squash_system_messages") == "on";
        p.continue_prefill = m.value("continue_prefill") == "on";
    }

    pub(super) async fn save_preset_form(&mut self, close: bool) {
        let Some(edit) = self.ui.windows.preset_form_edit().cloned() else {
            return;
        };
        let name = self
            .ui.windows
            .card_modal()
            .map(|m| m.value("name").trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            self.card_note("give the preset a name", true);
            return;
        }
        if let Some(m) = self.ui.windows.card_modal() {
            let nb = m.value("names_behavior");
            if !matches!(nb.trim(), "0" | "1" | "2") {
                self.card_note(
                    format!("names in chat messages must be 0, 1 or 2 (not '{nb}')"),
                    true,
                );
                return;
            }
        }
        let dir = match crate::config::presets_dir() {
            Some(d) => d,
            None => {
                self.card_note("no config directory on this system", true);
                return;
            }
        };
        let updated_id: String = match &edit {
            Some(id) => {
                let mut p = match crate::preset::load_in(&dir, id) {
                    Some(p) => p,
                    None => {
                        self.card_note(format!("no preset '{id}' any more"), true);
                        return;
                    }
                };
                if let Some(m) = self.ui.windows.card_modal() {
                    Self::apply_preset_form_fields(&mut p, m);
                }
                if let Err(e) = crate::preset::save_async(&self.runtime.services, &p).await {
                    self.card_note(format!("{:#}", e), true);
                    return;
                }
                id.clone()
            }
            None => {
                let mut p = crate::preset::Preset::starter();
                if let Some(m) = self.ui.windows.card_modal() {
                    Self::apply_preset_form_fields(&mut p, m);
                }
                match crate::preset::import_in(&dir, p, false) {
                    Ok(persona::Imported::Added(id)) | Ok(persona::Imported::Updated(id)) => id,
                    Ok(persona::Imported::Skipped(_)) => {
                        self.card_note("an identical preset is already saved", true);
                        return;
                    }
                    Err(e) => {
                        self.card_note(format!("{:#}", e), true);
                        return;
                    }
                }
            }
        };
        if let Some(m) = self.ui.windows.card_modal_mut() {
            for key in [
                "name",
                "apply_samplers",
                "wi_format",
                "scenario_format",
                "personality_format",
                "new_chat_prompt",
                "new_example_chat_prompt",
                "continue_nudge_prompt",
                "continue_postfix",
                "impersonation_prompt",
            ] {
                m.mark_saved(key);
            }
        }
        // An edited active preset takes effect from the next reply.
        if crate::preset::active_id_in(&dir).as_deref() == Some(updated_id.as_str()) {
            self.chat_session.preset = crate::preset::current_in(&dir);
            self.refresh_regex_engine();
            self.bump_prompt_version();
        }
        let msg = format!("saved preset {name}");
        if close {
            self.ui.windows.set_card_modal(None);
            self.ui.windows.set_preset_form_edit(None);
            // `:wq` ends the whole tabbed edit session, back to the picker.
            self.ui.windows.set_preset_screen(None);
            self.open_preset_picker().await;
        } else {
            self.card_note(msg.clone(), false);
        }
        self.set_status(msg, false);
    }

    // ---- block editing ----------------------------------------------------

    /// The preset the blocks/vars/lint pages show and edit: the screen's
    /// snapshot when there is one, else the active preset.
    pub(crate) fn screen_preset<'a>(
        &'a self,
        screen: &'a PresetScreen,
    ) -> Option<&'a crate::preset::Preset> {
        screen.preset.as_ref().or(self.chat_session.preset.as_ref())
    }

    /// Save the screen snapshot to its own preset file. When that preset
    /// is the active one, the in-memory active preset is kept in sync
    /// (and the regex engine rebuilt); viewing another preset never
    /// touches the active preset, its samplers or `api.yaml`.
    async fn save_screen_preset(&mut self, screen: &PresetScreen) -> Result<(), String> {
        let Some(p) = screen.preset.as_ref() else {
            return Err("no preset open".to_string());
        };
        crate::preset::save_async(&self.runtime.services, p).await.map_err(|e| format!("{:#}", e))?;
        let active = crate::preset::active_id();
        if screen.preset_id.as_deref() == active.as_deref() {
            self.chat_session.preset = Some(p.clone());
            self.runtime.config
                .files_mut()
                .set_preset_fingerprint(crate::preset::disk_fingerprint(&p.id));
            self.refresh_regex_engine();
        }
        Ok(())
    }

    /// Mutate the screen snapshot and save it, reverting the in-memory
    /// snapshot when the save fails (a failed save must not leave
    /// memory and disk diverged for a later save to write out — item 6).
    async fn mutate_screen_preset(
        &mut self,
        screen: &mut PresetScreen,
        f: impl FnOnce(&mut crate::preset::Preset),
    ) -> Result<(), String> {
        let backup = screen.preset.clone();
        let Some(p) = screen.preset.as_mut() else {
            return Err("no preset open".to_string());
        };
        f(p);
        match self.save_screen_preset(screen).await {
            Ok(()) => Ok(()),
            Err(e) => {
                screen.preset = backup;
                Err(e)
            }
        }
    }

    pub(super) async fn open_preset_block_form(&mut self, identifier: &str) {
        let p = self
            .ui.windows
            .preset_screen()
            .and_then(|s| self.screen_preset(s))
            .or(self.chat_session.preset.as_ref());
        let Some(p) = p else {
            return;
        };
        let Some(block) = p.block(identifier) else {
            return;
        };
        if block.marker {
            if let Some(s) = self.ui.windows.preset_screen_mut() {
                s.note = Some((
                    "a marker: filled from the card, persona and chat".to_string(),
                    false,
                ));
            }
            return;
        }
        let block = block.clone();
        self.ui.windows.set_card_modal(Some(CardModal::preset_block(&block, &self.chat_session.input)));
        self.ui.windows.set_preset_block_edit(Some(identifier.to_string()));
    }

    pub(super) async fn save_preset_block_form(&mut self, close: bool) {
        let Some(identifier) = self.ui.windows.preset_block_edit().cloned() else {
            return;
        };
        let (name, content, role, position, depth_s, order_s) = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                (
                    m.value("name"),
                    m.value("content"),
                    m.value("role"),
                    m.value("position"),
                    m.value("depth"),
                    m.value("order"),
                )
            }
            None => return,
        };
        // Validate before mutating anything: a bad role or number is
        // refused (form stays open), never silently defaulted.
        if !matches!(role.as_str(), "system" | "user" | "assistant") {
            self.card_note(
                format!("unknown role '{role}' (expected system, user or assistant)"),
                true,
            );
            return;
        }
        let depth_bad = !depth_s.trim().is_empty() && depth_s.trim().parse::<i64>().is_err();
        let order_bad = !order_s.trim().is_empty() && order_s.trim().parse::<i64>().is_err();
        if depth_bad {
            self.card_note(
                format!("depth is not a number: '{}'", depth_s.trim()),
                true,
            );
            return;
        }
        if order_bad {
            self.card_note(
                format!("order is not a number: '{}'", order_s.trim()),
                true,
            );
            return;
        }
        let depth = depth_s.trim().parse::<i64>().ok();
        let order = order_s.trim().parse::<i64>().ok();
        // Work on the screen snapshot (the preset being viewed/edited);
        // a failed save reverts it (see mutate_screen_preset).
        let Some(mut screen) = self.ui.windows.take_preset_screen() else {
            return;
        };
        let backup = screen.preset.clone();
        let found = match screen.preset.as_mut() {
            Some(p) => match p.prompts.iter_mut().find(|b| b.identifier == identifier) {
                Some(block) => {
                    block.name = name;
                    block.content = content;
                    block.role = role;
                    block.injection_position = if position == "depth" { 1 } else { 0 };
                    if let Some(d) = depth {
                        block.injection_depth = d.max(0);
                    }
                    if let Some(o) = order {
                        block.injection_order = o;
                    }
                    true
                }
                None => false,
            },
            None => false,
        };
        if !found {
            self.card_note("that block is gone", true);
            self.ui.windows.set_preset_screen(Some(screen));
            return;
        }
        let saved = self.save_screen_preset(&screen).await;
        if let Err(e) = saved {
            screen.preset = backup;
            self.ui.windows.set_preset_screen(Some(screen));
            self.card_note(e, true);
            return;
        }
        self.ui.windows.set_preset_screen(Some(screen));
        self.bump_prompt_version();
        if let Some(m) = self.ui.windows.card_modal_mut() {
            for key in ["name", "content", "role", "position", "depth", "order"] {
                m.mark_saved(key);
            }
        }
        if close {
            self.ui.windows.set_card_modal(None);
            self.ui.windows.set_preset_block_edit(None);
        } else {
            self.card_note("saved block", false);
        }
        self.set_status("saved preset block", false);
    }

    // ---- the blocks / variables / lint screen -----------------------------

    /// Display rows' block identifiers (after the filter), for the Blocks page.
    pub(super) fn preset_block_rows(&self, screen: &PresetScreen) -> Vec<String> {
        let Some(p) = self.screen_preset(screen) else {
            return Vec::new();
        };
        let filter = screen.filter.to_lowercase();
        // Ordered blocks first (in prompt order), then blocks that are
        // not in the order at all — listed (off) so they can be enabled
        // from here with Space (`set_block_enabled` inserts them).
        let ordered = p.ordered_blocks();
        let in_order: std::collections::HashSet<&str> =
            ordered.iter().map(|(b, _)| b.identifier.as_str()).collect();
        let mut rows: Vec<&crate::preset::PromptBlock> =
            ordered.iter().map(|(b, _)| *b).collect();
        for b in &p.prompts {
            if !in_order.contains(b.identifier.as_str()) {
                rows.push(b);
            }
        }
        rows.iter()
            .filter(|b| {
                filter.is_empty()
                    || b.name.to_lowercase().contains(&filter)
                    || b.identifier.to_lowercase().contains(&filter)
            })
            .map(|b| b.identifier.clone())
            .collect()
    }

    pub(super) async fn preset_screen_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let Some(mut screen) = self.ui.windows.take_preset_screen() else {
            return;
        };
        screen.note = None;
        let page = screen.page.max(1);

        // Delete confirmation eats the next key.
        if screen.confirm_delete.is_some() && !screen.filtering {
            let id = screen.confirm_delete.take().unwrap();
            let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'));
            if yes {
                let mut deleted = false;
                let res = self
                    .mutate_screen_preset(&mut screen, |p| {
                        deleted = p.delete_block(&id);
                    })
                    .await;
                match res {
                    Ok(()) if deleted => {
                        self.bump_prompt_version();
                        screen.note = Some(("block deleted".to_string(), false));
                    }
                    Ok(()) => {
                        screen.note = Some(("that block cannot be deleted".to_string(), true))
                    }
                    Err(e) => screen.note = Some((e, true)),
                }
            }
            self.ui.windows.set_preset_screen(Some(screen));
            return;
        }

        if screen.filtering {
            match k.code {
                KeyCode::Char(c) if !ctrl && !alt => screen.filter.push(c),
                KeyCode::Backspace => {
                    screen.filter.pop();
                }
                KeyCode::Enter | KeyCode::Esc => screen.filtering = false,
                KeyCode::Down => screen.sel = screen.sel.saturating_add(1),
                KeyCode::Up => screen.sel = screen.sel.saturating_sub(1),
                _ => {}
            }
            self.ui.windows.set_preset_screen(Some(screen));
            return;
        }

        // The edit session's pages: Tab / Shift+Tab, ← / → (or h / l) and
        // 1–4 switch pages, like `/prompt`.
        let tab_to: Option<usize> = match k.code {
            KeyCode::Tab | KeyCode::Right if !ctrl => {
                Some((screen.kind.tab_index() + 1) % 4)
            }
            KeyCode::BackTab | KeyCode::Left if !ctrl => {
                Some((screen.kind.tab_index() + 3) % 4)
            }
            KeyCode::Char('l') if !ctrl && !alt => Some((screen.kind.tab_index() + 1) % 4),
            KeyCode::Char('h') if !ctrl && !alt => Some((screen.kind.tab_index() + 3) % 4),
            KeyCode::Char(c @ '1'..='4') if !ctrl && !alt => {
                Some(c as usize - '1' as usize)
            }
            _ => None,
        };
        if let Some(idx) = tab_to {
            self.ui.windows.set_preset_screen(Some(screen));
            self.switch_preset_tab(idx).await;
            return;
        }

        let mut close_to_picker = false;
        let rows_len = match screen.kind {
            PresetScreenKind::Form => 0,
            PresetScreenKind::Blocks => {
                // Clamp against the rows as they are now.
                let n = {
                    let s2 = PresetScreen {
                        filter: screen.filter.clone(),
                        ..PresetScreen::new(screen.kind)
                    };
                    self.preset_block_rows(&s2).len()
                };
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_picker = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home | KeyCode::Char('g') if !ctrl => screen.sel = 0,
                    KeyCode::End | KeyCode::Char('G') if !ctrl => screen.sel = usize::MAX,
                    KeyCode::Char('/') if !ctrl && !alt => screen.filtering = true,
                    KeyCode::Char(' ') if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            // Not in the order at all counts as off: Space enables it.
                            let now = self
                                .screen_preset(&screen)
                                .and_then(|p| p.ordered_blocks().iter().find(|(b, _)| b.identifier == id).map(|(_, e)| *e))
                                .unwrap_or(false);
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.set_block_enabled(&id, !now);
                                })
                                .await
                            {
                                Ok(()) => {
                                    self.bump_prompt_version();
                                    screen.note = Some((
                                        if now { "block off" } else { "block on" }.to_string(),
                                        false,
                                    ));
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            self.ui.windows.set_preset_screen(Some(screen));
                            self.open_preset_block_form(&id).await;
                            return;
                        }
                    }
                    KeyCode::Up if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.move_block(&id, -1);
                                })
                                .await
                            {
                                Ok(()) => screen.sel = screen.sel.saturating_sub(1),
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Down if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.move_block(&id, 1);
                                })
                                .await
                            {
                                Ok(()) => screen.sel = screen.sel.saturating_add(1),
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Char('a') if !ctrl && !alt => {
                        let mut new_id: Option<String> = None;
                        let res = self
                            .mutate_screen_preset(&mut screen, |p| {
                                new_id = Some(p.add_block("New rule", "", "system"));
                            })
                            .await;
                        match res {
                            Ok(()) => {
                                if let Some(new_id) = new_id {
                                    self.bump_prompt_version();
                                    self.ui.windows.set_preset_screen(Some(screen));
                                    self.open_preset_block_form(&new_id).await;
                                    return;
                                }
                            }
                            Err(e) => screen.note = Some((e, true)),
                        }
                    }
                    KeyCode::Char('d') if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            let is_marker = self
                                .screen_preset(&screen)
                                .and_then(|p| p.block(&id))
                                .map(|b| b.marker || crate::preset::PromptBlock::is_marker_name(&id))
                                .unwrap_or(false);
                            if is_marker {
                                screen.note = Some((
                                    "markers cannot be deleted".to_string(),
                                    true,
                                ));
                            } else {
                                screen.confirm_delete = Some(id);
                            }
                        }
                    }
                    _ => {}
                }
                n
            }
            PresetScreenKind::Vars => {
                let names: Vec<String> = self
                    .screen_preset(&screen)
                    .map(|p| p.dry_run_vars().0.iter().map(|(n, _)| n.clone()).collect())
                    .unwrap_or_default();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_picker = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home | KeyCode::Char('g') if !ctrl => screen.sel = 0,
                    KeyCode::End | KeyCode::Char('G') if !ctrl => screen.sel = usize::MAX,
                    KeyCode::Enter | KeyCode::Char(' ') if !ctrl && !alt => {
                        if let Some(name) = names.get(screen.sel).cloned() {
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.toggle_variable(&name);
                                })
                                .await
                            {
                                Ok(()) => {
                                    self.bump_prompt_version();
                                    screen.note = Some((format!("{name} flipped"), false));
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    _ => {}
                }
                names.len()
            }
            PresetScreenKind::Lint => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_picker = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home | KeyCode::Char('g') if !ctrl => screen.sel = 0,
                    KeyCode::End | KeyCode::Char('G') if !ctrl => screen.sel = usize::MAX,
                    _ => {}
                }
                self.lint_rows().len()
            }
        };
        if rows_len > 0 && screen.sel >= rows_len {
            screen.sel = rows_len - 1;
        }
        // Keep the scroll in step at the next draw.
        if screen.sel < screen.scroll {
            screen.scroll = screen.sel;
        }
        if screen.sel >= screen.scroll + page {
            screen.scroll = screen.sel + 1 - page;
        }
        self.ui.windows.set_preset_screen(Some(screen));
        if close_to_picker {
            if self.ui.windows.preset_form_edit().is_some() {
                // Inside the tabbed edit session, Esc/q goes back to the
                // form page; Esc there ends the session (the card modal
                // owns the discard changes guard).
                self.switch_preset_tab(PresetScreenKind::Form.tab_index()).await;
            } else {
                self.ui.windows.set_preset_screen(None);
                self.open_preset_picker().await;
            }
        }
    }

    fn selected_block_id(&self, screen: &PresetScreen) -> Option<String> {
        self.preset_block_rows(screen).get(screen.sel).cloned()
    }

    /// Lint lines for the Lint page (also the picker's sampler notes source).
    pub(super) fn lint_rows(&self) -> Vec<String> {
        let Some(p) = self.chat_session.preset.as_ref() else {
            return Vec::new();
        };
        let provider = self.runtime.backend.connection().and_then(|c| c.provider());
        crate::preset::lint_full(p, provider)
            .iter()
            .map(|l| format!("{}: {}", l.level.word(), l.msg))
            .collect()
    }
}
