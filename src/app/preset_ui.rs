//! The `/preset` windows: choose an RP preset, edit it and its format
//! strings, manage its prompt blocks, flip its variables and read its
//! lint. The block/var/lint screen itself is drawn in `ui::draw_preset_screen`.

use super::*;


impl App {
    /// `/preset`: choose, create, edit or delete an RP preset. `e` opens
    /// the tabbed edit session (form / blocks / variables / lint); a file
    /// is imported with `/preset-import`.
    pub(super) async fn open_preset_picker(&mut self) {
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
        for p in crate::preset::list() {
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
        let picker = Picker::new("presets", items);
        self.picker = Some((PickKind::Presets, picker));
    }

    /// `e` on a preset row: the tabbed edit session, opening on the form
    /// page. Blocks / variables / lint are its other pages (Tab switches,
    /// like `/prompt`).
    pub(super) async fn open_preset_edit(&mut self, id: String) {
        let Some(p) = crate::preset::load(&id) else {
            self.set_status(format!("no preset '{id}'"), true);
            return;
        };
        let mut screen = PresetScreen::new(PresetScreenKind::Form);
        screen.preset_id = Some(id.clone());
        let mut form = CardModal::preset_form(&p, &self.input);
        form.set_tabs(
            PresetScreenKind::TABS.to_vec(),
            PresetScreenKind::Form.tab_index(),
        );
        self.card_modal = Some(form);
        self.preset_form_edit = Some(Some(id));
        self.preset_screen = Some(screen);
    }

    /// Show page `index` of the preset edit session (0 preset, 1 blocks,
    /// 2 variables, 3 lint), keeping the form page — and its unsaved
    /// edits — intact while another page shows. The blocks / variables /
    /// lint pages work on the active preset, so showing one activates
    /// the preset being edited first; when that fails the form stays.
    pub(super) async fn switch_preset_tab(&mut self, index: usize) {
        let Some(mut screen) = self.preset_screen.take() else {
            return;
        };
        let target = PresetScreenKind::at_tab(index);
        if screen.kind == target {
            self.preset_screen = Some(screen);
            return;
        }
        // Leaving the form page: stash its modal with whatever is typed.
        if screen.kind == PresetScreenKind::Form {
            if let Some(m) = self.card_modal.as_mut() {
                m.sync();
            }
            screen.form = self.card_modal.take();
        }
        if target != PresetScreenKind::Form {
            let id = screen.preset_id.clone().unwrap_or_default();
            let want_active = crate::preset::active_id().as_deref() == Some(id.as_str());
            if !want_active {
                self.activate_preset(&id).await;
                if crate::preset::active_id().as_deref() != Some(id.as_str()) {
                    // Back to the form page, edits intact.
                    screen.kind = PresetScreenKind::Form;
                    if let Some(mut m) = screen.form.take() {
                        m.set_tabs(
                            PresetScreenKind::TABS.to_vec(),
                            PresetScreenKind::Form.tab_index(),
                        );
                        self.card_modal = Some(m);
                    }
                    self.preset_screen = Some(screen);
                    return;
                }
            }
        } else if let Some(mut m) = screen.form.take() {
            m.set_tabs(
                PresetScreenKind::TABS.to_vec(),
                PresetScreenKind::Form.tab_index(),
            );
            self.card_modal = Some(m);
        }
        screen.kind = target;
        screen.sel = 0;
        screen.scroll = 0;
        screen.filter.clear();
        screen.filtering = false;
        screen.confirm_delete = None;
        self.preset_screen = Some(screen);
    }

    fn bump_prompt_version(&mut self) {
        self.settings_ver += 1;
        self.prompt_fp = None;
    }

    /// Rebuild the regex engine from the active preset in the background
    /// (Phase 3): compile on the Prompt lane, swap the `Arc` when the
    /// stamped result lands; the old engine serves until then. Falls
    /// back to a synchronous build when no inbox is attached (tests).
    /// Kick the deferred background engine build (called by `main`
    /// right after the inbox is attached, before the first frame).
    pub(crate) fn kick_regex_engine(&mut self) {
        if self.engine_deferred {
            self.refresh_regex_engine();
        }
    }

    pub(super) fn refresh_regex_engine(&mut self) {
        self.preset_rev += 1;
        self.engine_deferred = true;
        let preset = self.preset.clone();
        let stamp = self.stamp();
        let Some(tx) = self.inbox_tx.clone() else {
            self.apply_regex_ready_sync(preset);
            return;
        };
        let services = self.services.clone();
        self.session.spawn(async move {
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
        self.regex_engine = std::sync::Arc::new(match &preset {
            Some(p) => crate::regexscript::RegexEngine::from_preset(p),
            None => crate::regexscript::RegexEngine::default(),
        });
        self.engine_deferred = false;
        let _ = self
            .engine_watch
            .send_replace((self.preset_rev, self.regex_engine.clone()));
        self.regex_cache.clear();
        self.prompt_fp = None;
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
        if stamp.session == self.session.id && stamp.preset_rev == self.preset_rev {
            self.regex_engine = engine;
            self.engine_deferred = false;
            let _ = self
                .engine_watch
                .send_replace((stamp.preset_rev, self.regex_engine.clone()));
            self.regex_cache.clear();
            // Stats were computed against the pre-swap engine's prompt.
            self.prompt_fp = None;
            true
        } else {
            false
        }
    }

    /// Whether preset display transforms render natively (`native`) or
    /// the model's raw text is shown (`raw`, `/formatting` Display).
    pub(super) fn preset_display_native(&self) -> bool {
        let null = Value::Null;
        let pu = self.settings.get("power_user").unwrap_or(&null);
        crate::jv::jstr(pu, "preset_display") != "raw"
    }

    /// One saved message's display text: name macros substituted, then
    /// the preset's display scripts applied and their HTML converted to
    /// terminal text with colour ranges. Cached per (index, text hash);
    /// the stored chat text is never touched.
    pub(super) fn preset_display_text(
        &mut self,
        idx: usize,
        raw: &str,
        is_user: bool,
        depth_from_end: usize,
    ) -> (String, Vec<crate::regexscript::TextRange>) {
        let text = prompt::subst_display(raw, &self.user_name, &self.character.name);
        if self.regex_engine.is_empty() || !self.preset_display_native() {
            return (text, Vec::new());
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let key = (idx, h.finish());
        if let Some(hit) = self.regex_engine_cache_get(key) {
            return hit;
        }
        let placement = if is_user { 1 } else { 2 };
        let transformed = self
            .regex_engine
            .apply_display(&text, placement, Some(depth_from_end));
        let rendered = crate::regexscript::html_to_text(&transformed);
        if self.regex_cache.len() > 512 {
            self.regex_cache.clear();
        }
        self.regex_cache.insert(key, rendered.clone());
        rendered
    }

    fn regex_engine_cache_get(
        &self,
        key: (usize, u64),
    ) -> Option<(String, Vec<crate::regexscript::TextRange>)> {
        self.regex_cache.get(&key).cloned()
    }

    /// Persist the connection this App holds (after sampler application).
    async fn persist_connection(&self) -> anyhow::Result<()> {
        let Some(c) = &self.conn else {
            return Ok(());
        };
        let mut store = conn::Store::load_async(&self.services).await?;
        if let Some(slot) = store.connections.iter_mut().find(|x| x.name == c.name) {
            *slot = c.clone();
        }
        store.save_async(&self.services).await
    }

    /// Make `id` the active preset: snapshot it, apply its samplers to the
    /// active connection when the preset says so, and say what happened.
    pub(super) async fn activate_preset(&mut self, id: &str) {
        match crate::preset::activate(id) {
            Ok(p) => {
                let name = p.name.clone();
                let apply = p.apply_samplers;
                self.preset = Some(p.clone());
                self.refresh_regex_engine();
                self.bump_prompt_version();
                let mut report = format!("preset {name} on");
                if apply {
                    if self.conn.is_some() {
                        let map = match self.conn.as_mut() {
                            Some(c) => crate::preset::apply_to_connection(&p, c),
                            None => crate::preset::SamplerMap::default(),
                        };
                        match self.persist_connection().await {
                            Ok(()) => report.push_str(&format!(" \u{b7} {}", map.summary())),
                            Err(e) => report.push_str(&format!(" \u{b7} could not save api.yaml: {e:#}")),
                        }
                        if !map.dropped.is_empty() || !map.clamped.is_empty() {
                            report.push_str(" (its lint tab in /preset shows what)");
                        }
                    } else {
                        report.push_str(" \u{b7} no connection: samplers not applied");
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
            if let Some((_, p)) = self.picker.as_mut() {
                p.note = Some((
                    "the built-in none preset cannot be deleted".to_string(),
                    true,
                ));
            }
            return;
        }
        if crate::preset::active_id().as_deref() == Some(id) {
            if let Some((_, p)) = self.picker.as_mut() {
                p.note = Some((
                    "that preset is in use \u{2014} switch to another one (or none) first"
                        .to_string(),
                    true,
                ));
            }
            return;
        }
        match crate::preset::remove_async(&self.services, id).await {
            Ok(()) => {
                if let Some((_, p)) = self.picker.as_mut() {
                    p.remove(id);
                    p.note = Some((format!("deleted preset {id}"), false));
                }
            }
            Err(e) => {
                if let Some((_, p)) = self.picker.as_mut() {
                    p.note = Some((format!("{:#}", e), true));
                }
            }
        }
    }

    /// `/preset-import <file>` (also the picker's `i` key).
    pub(super) async fn import_preset_path(&mut self, arg: &str) {
        // As typed in the box: quotes, `\ ` escapes and `~/` are the
        // shell's job nowhere here (see `import::expand_path`).
        let path = crate::import::expand_path(arg);
        match crate::preset::import_file(&path, None, false) {
            Ok(outcome) => {
                let id = outcome.id().to_string();
                let (verb, name) = match &outcome {
                    persona::Imported::Added(id) => ("added", id.clone()),
                    persona::Imported::Updated(id) => ("updated", id.clone()),
                    persona::Imported::Skipped(id) => ("skipped (identical one already here)", id.clone()),
                };
                let display = crate::preset::load(&id).map(|p| p.name).unwrap_or(name);
                let notes = crate::preset::load(&id)
                    .map(|p| crate::preset::lint(&p).len())
                    .unwrap_or(0);
                self.set_status(
                    format!(
                        "preset {verb}: {display}{}",
                        if notes > 0 {
                            format!(" ({notes} lint note{}; l in /preset shows them)", if notes == 1 { "" } else { "s" })
                        } else {
                            String::new()
                        }
                    ),
                    false,
                );
            }
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }

    // ---- the preset form ------------------------------------------------

    pub(super) async fn open_preset_form(&mut self, id: Option<String>) {
        let p = match &id {
            Some(id) => match crate::preset::load(id) {
                Some(p) => p,
                None => {
                    self.set_status(format!("no preset '{id}'"), true);
                    return;
                }
            },
            None => crate::preset::Preset::default(),
        };
        self.card_modal = Some(CardModal::preset_form(&p, &self.input));
        self.preset_form_edit = Some(id);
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
    }

    pub(super) async fn save_preset_form(&mut self, close: bool) {
        let Some(edit) = self.preset_form_edit.clone() else {
            return;
        };
        let name = self
            .card_modal
            .as_ref()
            .map(|m| m.value("name").trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            self.card_note("give the preset a name", true);
            return;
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
                if let Some(m) = self.card_modal.as_ref() {
                    Self::apply_preset_form_fields(&mut p, m);
                }
                if let Err(e) = crate::preset::save_async(&self.services, &p).await {
                    self.card_note(format!("{:#}", e), true);
                    return;
                }
                id.clone()
            }
            None => {
                let mut p = crate::preset::Preset::default();
                if let Some(m) = self.card_modal.as_ref() {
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
        if let Some(m) = self.card_modal.as_mut() {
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
            self.preset = crate::preset::current_in(&dir);
            self.refresh_regex_engine();
            self.bump_prompt_version();
        }
        let msg = format!("saved preset {name}");
        if close {
            self.card_modal = None;
            self.preset_form_edit = None;
            // `:wq` ends the whole tabbed edit session, back to the picker.
            self.preset_screen = None;
            self.open_preset_picker().await;
        } else {
            self.card_note(msg.clone(), false);
        }
        self.set_status(msg, false);
    }

    // ---- block editing ----------------------------------------------------

    /// Save the active preset snapshot to its file.
    async fn save_active_preset(&mut self) -> Result<(), String> {
        let Some(p) = self.preset.as_ref() else {
            return Err("no preset is active".to_string());
        };
        crate::preset::save_async(&self.services, p).await.map_err(|e| format!("{:#}", e))
    }

    pub(super) async fn open_preset_block_form(&mut self, identifier: &str) {
        let Some(p) = self.preset.as_ref() else {
            return;
        };
        let Some(block) = p.block(identifier) else {
            return;
        };
        if block.marker {
            if let Some(s) = self.preset_screen.as_mut() {
                s.note = Some((
                    "a marker: filled from the card, persona and chat".to_string(),
                    false,
                ));
            }
            return;
        }
        let block = block.clone();
        self.card_modal = Some(CardModal::preset_block(&block, &self.input));
        self.preset_block_edit = Some(identifier.to_string());
    }

    pub(super) async fn save_preset_block_form(&mut self, close: bool) {
        let Some(identifier) = self.preset_block_edit.clone() else {
            return;
        };
        let (name, content, role, position, depth, order) = match self.card_modal.as_mut() {
            Some(m) => {
                m.sync();
                (
                    m.value("name"),
                    m.value("content"),
                    m.value("role"),
                    m.value("position"),
                    m.value("depth").trim().parse::<i64>().ok(),
                    m.value("order").trim().parse::<i64>().ok(),
                )
            }
            None => return,
        };
        let saved = {
            let Some(p) = self.preset.as_mut() else {
                return;
            };
            let Some(block) = p.prompts.iter_mut().find(|b| b.identifier == identifier) else {
                self.card_note("that block is gone", true);
                return;
            };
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
            crate::preset::save_async(&self.services, p).await.map_err(|e| format!("{:#}", e))
        };
        if let Err(e) = saved {
            self.card_note(e, true);
            return;
        }
        self.bump_prompt_version();
        if let Some(m) = self.card_modal.as_mut() {
            for key in ["name", "content", "role", "position", "depth", "order"] {
                m.mark_saved(key);
            }
        }
        if close {
            self.card_modal = None;
            self.preset_block_edit = None;
        } else {
            self.card_note("saved block", false);
        }
        self.set_status("saved preset block", false);
    }

    // ---- the blocks / variables / lint screen -----------------------------

    /// Display rows' block identifiers (after the filter), for the Blocks page.
    pub(super) fn preset_block_rows(&self, screen: &PresetScreen) -> Vec<String> {
        let Some(p) = self.preset.as_ref() else {
            return Vec::new();
        };
        let filter = screen.filter.to_lowercase();
        p.ordered_blocks()
            .iter()
            .filter(|(b, _)| {
                filter.is_empty()
                    || b.name.to_lowercase().contains(&filter)
                    || b.identifier.to_lowercase().contains(&filter)
            })
            .map(|(b, _)| b.identifier.clone())
            .collect()
    }

    pub(super) async fn preset_screen_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let Some(mut screen) = self.preset_screen.take() else {
            return;
        };
        screen.note = None;
        let page = screen.page.max(1);

        // Delete confirmation eats the next key.
        if screen.confirm_delete.is_some() && !screen.filtering {
            let id = screen.confirm_delete.take().unwrap();
            let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'));
            if yes {
                let deleted = self
                    .preset
                    .as_mut()
                    .map(|p| p.delete_block(&id))
                    .unwrap_or(false);
                if deleted {
                    match self.save_active_preset().await {
                        Ok(()) => {
                            self.bump_prompt_version();
                            screen.note = Some(("block deleted".to_string(), false));
                        }
                        Err(e) => screen.note = Some((e, true)),
                    }
                } else {
                    screen.note = Some(("that block cannot be deleted".to_string(), true));
                }
            }
            self.preset_screen = Some(screen);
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
            self.preset_screen = Some(screen);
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
            self.preset_screen = Some(screen);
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
                            let now = self
                                .preset
                                .as_ref()
                                .and_then(|p| p.ordered_blocks().iter().find(|(b, _)| b.identifier == id).map(|(_, e)| *e))
                                .unwrap_or(true);
                            if let Some(p) = self.preset.as_mut() {
                                p.set_block_enabled(&id, !now);
                            }
                            match self.save_active_preset().await {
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
                            self.preset_screen = Some(screen);
                            self.open_preset_block_form(&id).await;
                            return;
                        }
                    }
                    KeyCode::Up if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            if let Some(p) = self.preset.as_mut() {
                                p.move_block(&id, -1);
                            }
                            let _ = self.save_active_preset().await;
                            screen.sel = screen.sel.saturating_sub(1);
                        }
                    }
                    KeyCode::Down if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            if let Some(p) = self.preset.as_mut() {
                                p.move_block(&id, 1);
                            }
                            let _ = self.save_active_preset().await;
                            screen.sel = screen.sel.saturating_add(1);
                        }
                    }
                    KeyCode::Char('a') if !ctrl && !alt => {
                        let new_id = self
                            .preset
                            .as_mut()
                            .map(|p| p.add_block("New rule", "", "system"));
                        if let Some(new_id) = new_id {
                            let _ = self.save_active_preset().await;
                            self.bump_prompt_version();
                            self.preset_screen = Some(screen);
                            self.open_preset_block_form(&new_id).await;
                            return;
                        }
                    }
                    KeyCode::Char('d') if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            let is_marker = self
                                .preset
                                .as_ref()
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
                    .preset
                    .as_ref()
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
                            if let Some(p) = self.preset.as_mut() {
                                p.toggle_variable(&name);
                            }
                            match self.save_active_preset().await {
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
        self.preset_screen = Some(screen);
        if close_to_picker {
            if self.preset_form_edit.is_some() {
                // Inside the tabbed edit session, Esc/q goes back to the
                // form page; Esc there ends the session (the card modal
                // owns the discard changes guard).
                self.switch_preset_tab(PresetScreenKind::Form.tab_index()).await;
            } else {
                self.preset_screen = None;
                self.open_preset_picker().await;
            }
        }
    }

    fn selected_block_id(&self, screen: &PresetScreen) -> Option<String> {
        self.preset_block_rows(screen).get(screen.sel).cloned()
    }

    /// Lint lines for the Lint page (also the picker's sampler notes source).
    pub(super) fn lint_rows(&self) -> Vec<String> {
        let Some(p) = self.preset.as_ref() else {
            return Vec::new();
        };
        let provider = self.conn.as_ref().and_then(|c| c.provider());
        crate::preset::lint_full(p, provider)
            .iter()
            .map(|l| format!("{}: {}", l.level.word(), l.msg))
            .collect()
    }
}
