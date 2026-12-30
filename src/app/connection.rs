//! The API connection the replies come from: setting it up, reloading it
//! after the `/api`, `/formatting` and `/lore` windows close, and the settings
//! that go with it.

use super::conn;
use super::formatting;
use super::App;
use super::NO_CONNECTION;

/// `(source, model, label for the title bar)` for the active API. The title
/// bar shows the configured model name when there is one, whatever the API
/// type; otherwise it falls back to the API type.
pub(super) fn backend_info(api: &crate::settings::ApiSettings) -> (String, String, String) {
    let (source, fallback) = match api.main_api.as_str() {
        "textgenerationwebui" => (api.textgen_type.clone(), api.textgen_type.clone()),
        other => (other.to_string(), format!("{} (unsupported)", other)),
    };
    let model = api.model.trim().to_string();
    let label = if model.is_empty() {
        fallback
    } else {
        model.clone()
    };
    (source, model, label)
}

impl App {
    /// At start-up: say how to get going when there is no API connection yet.
    pub fn hint_if_no_connection(&mut self) {
        if !self.runtime.backend.has_connection() {
            self.set_status(NO_CONNECTION, false);
        }
    }

    /// The API manager (`/api`) was closed: use whatever it saved right away
    /// (title bar, token counts), not only from the next reply on.
    pub async fn api_closed(&mut self, res: anyhow::Result<()>, rows: u16) {
        self.on_resize(rows);
        self.reload_connection().await;
        match res {
            Err(e) => self.set_status(format!("API settings: {:#}", e), true),
            Ok(()) => match self.runtime.backend.connection() {
                Some(c) => {
                    let msg = format!("back in the chat, using API connection '{}'", c.name);
                    self.set_status(msg, false);
                }
                None => self.set_status(NO_CONNECTION, true),
            },
        }
    }

    /// The formatting editor (`/formatting`) was closed: use whatever it saved
    /// right away (prompt token counts), not only from the next reply on.
    pub fn formatting_closed(&mut self, res: anyhow::Result<()>, rows: u16) {
        self.on_resize(rows);
        // Re-read the formatting snapshot, then adapt the runtime config.
        let f = formatting::Formatting::load_in(&self.runtime.services.root())
            .ok()
            .flatten()
            .unwrap_or_default();
        self.runtime.config.files_mut().set_formatting(f);
        self.apply_runtime();
        match res {
            Err(e) => self.set_status(format!("formatting: {:#}", e), true),
            Ok(()) => self.set_status("back in the chat, using your formatting".to_string(), false),
        }
    }

    /// The lorebook manager (`/lore`) was closed: the books it saved are used
    /// from now on (prompt token counts too), not only from the next reply.
    pub fn lore_closed(&mut self, res: anyhow::Result<()>, rows: u16) {
        self.on_resize(rows);
        self.runtime.config.bump_version();
        match res {
            Err(e) => self.set_status(format!("lorebooks: {:#}", e), true),
            Ok(()) => self.set_status("back in the chat, using your lorebooks".to_string(), false),
        }
    }

    /// The embedding manager (`/embedding`, `/embed`) was closed: prompt
    /// building reloads `embeddings.yaml`, so saved settings apply from the
    /// next reply on.
    pub fn embedding_closed(&mut self, rows: u16) {
        self.on_resize(rows);
        self.runtime.config.bump_version();
        self.set_status(
            "back in the chat, using your embedding settings".to_string(),
            false,
        );
    }

    /// The preset manager (`/presets`) was closed: apply any activation or
    /// edits to the active preset from the next reply on.
    pub async fn presets_closed(
        &mut self,
        res: anyhow::Result<crate::presetstui::PresetExit>,
        rows: u16,
    ) {
        self.on_resize(rows);
        match res {
            Ok(exit) => {
                if let Some(id) = exit.activated {
                    self.activate_preset(&id).await;
                    return;
                }
                if exit.edited_active {
                    let root = self.runtime.services.root();
                    let pdir = root.presets_dir();
                    let active = pdir.as_deref().and_then(crate::preset::active_id_in);
                    self.chat_session.preset = match (pdir.as_deref(), active.as_deref()) {
                        (Some(dir), Some(id)) => crate::preset::load_in(dir, id),
                        (Some(dir), None) => {
                            // With no pointer written, the editor treats the
                            // built-in none preset as the active one; saving an
                            // edit to it makes that choice explicit so the edit
                            // survives a restart too.
                            let _ = crate::preset::set_active_in(dir, Some(crate::preset::NONE_ID));
                            Some(crate::preset::none_preset_in(dir))
                        }
                        _ => None,
                    };
                    let fp = pdir.as_deref().and_then(|d| {
                        self.chat_session
                            .preset
                            .as_ref()
                            .and_then(|p| crate::preset::disk_fingerprint_in(d, &p.id))
                    });
                    self.runtime.config.files_mut().set_preset_fingerprint(fp);
                    self.refresh_regex_engine();
                    self.bump_prompt_version();
                    self.runtime.config.bump_version();
                }
                if let Some((msg, err)) = exit.note {
                    self.set_status(msg, err);
                }
            }
            Err(e) => self.set_status(format!("presets: {:#}", e), true),
        }
    }

    /// The `/char` screen closed: apply whatever fields were saved to the card
    /// held in memory and report the screen's last message.
    pub fn char_closed(&mut self, exit: crate::edittui::CharExit, rows: u16) {
        self.on_resize(rows);
        for (key, value) in &exit.saved {
            self.apply_card_field(key, value);
        }
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            self.set_status("character card: changes discarded", false);
        }
    }

    /// The `/persona` or `/system` manager closed: use any saved or activated
    /// persona/system prompt from the next reply on.
    pub fn pick_closed(
        &mut self,
        scope: crate::edittui::PickScope,
        exit: crate::edittui::PickExit,
        rows: u16,
    ) {
        self.on_resize(rows);
        if exit.changed {
            self.apply_runtime();
        }
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            let what = match scope {
                crate::edittui::PickScope::Persona => "persona",
                crate::edittui::PickScope::System => "system prompt",
            };
            self.set_status(format!("{}: changes discarded", what), false);
        }
    }

    /// The Author's Note screen closed: store what was saved in the chat file
    /// and use it from the next reply on.
    pub async fn note_closed(&mut self, exit: crate::edittui::NoteExit, rows: u16) {
        self.on_resize(rows);
        if let Some(n) = exit.saved {
            n.store(&mut self.chat_session.chat);
            self.save().await;
            self.runtime.config.bump_version();
        }
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            self.set_status("author's note: changes discarded", false);
        }
    }

    /// The vector memory screen closed: apply any saved settings.
    pub fn memory_closed(&mut self, exit: crate::edittui::MemoryExit, rows: u16) {
        self.on_resize(rows);
        if exit.changed {
            self.runtime.config.bump_version();
        }
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            self.set_status("vector memory: changes discarded", false);
        }
    }

    /// The `/summarize-prompt` screen closed: the prompt is re-read from
    /// `summarize-prompt.yaml` by every `/summarize` pass, so a saved one
    /// applies to the next run (and only there).
    pub fn summarize_prompt_closed(
        &mut self,
        exit: crate::edittui::SummarizePromptExit,
        rows: u16,
    ) {
        self.on_resize(rows);
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            self.set_status("summarize prompt: changes discarded", false);
        }
    }

    /// The `/config` screen closed: apply any saved configuration right away.
    pub fn config_closed(&mut self, exit: crate::edittui::ConfigExit, rows: u16) {
        self.on_resize(rows);
        if let Some(cfg) = exit.cfg {
            self.apply_config(&cfg);
        }
        if let Some((msg, err)) = exit.note {
            self.set_status(msg, err);
        } else if exit.discarded {
            self.set_status("config: changes discarded", false);
        }
    }

    /// The `/models` picker closed: save a picked model to the active
    /// connection in `api.yaml` and apply it right away (so the next reply and
    /// the Model setting in `/api` both show it). Cancelling changes nothing.
    pub async fn models_closed(
        &mut self,
        res: anyhow::Result<crate::modelpick::ModelsExit>,
        rows: u16,
    ) {
        self.on_resize(rows);
        let exit = match res {
            Ok(exit) => exit,
            Err(e) => {
                self.set_status(format!("/models: {:#}", e), true);
                return;
            }
        };
        let Some(id) = exit.model else {
            if let Some((msg, err)) = exit.note {
                self.set_status(msg, err);
            }
            return;
        };
        let saved = self
            .save_active_model(
                &exit.connection,
                &id,
                exit.entry.as_ref(),
                exit.reasoning_effort.as_deref(),
            )
            .await;
        match saved {
            Ok(msg) => {
                self.reload_connection().await;
                self.set_status(msg, false);
            }
            Err(e) => self.set_status(format!("could not save the model: {:#}", e), true),
        }
    }

    async fn save_active_model(
        &mut self,
        connection: &str,
        id: &str,
        entry: Option<&crate::conn::ModelEntry>,
        reasoning_effort: Option<&str>,
    ) -> anyhow::Result<String> {
        let mut store = conn::Store::load_async(&self.runtime.services).await?;
        let idx = store
            .connections
            .iter()
            .position(|c| c.name == connection)
            .ok_or_else(|| {
                anyhow::anyhow!("connection '{}' is no longer in api.yaml", connection)
            })?;
        let msg = crate::modelpick::apply_model_choice_with_effort(
            &mut store.connections[idx],
            id,
            entry,
            reasoning_effort,
        );
        store.save_async(&self.runtime.services).await?;
        Ok(msg)
    }

    /// Use `c` from now on (with `None` there is no way to generate).
    /// The title bar then shows the connection's backend and address.
    pub fn set_connection(&mut self, c: Option<conn::Connection>) {
        self.runtime.backend.replace(c);
        self.apply_runtime();
        self.runtime.config.bump_version();
    }

    /// Re-read `api.yaml` so changes made in `/api` (even in another
    /// terminal) apply to the next reply. An unreadable file keeps the
    /// connection as it was.
    pub(super) async fn reload_connection(&mut self) {
        let Ok(store) = conn::Store::load_async(&self.runtime.services).await else {
            return;
        };
        let fresh = store.active_connection();
        let changed = match (self.runtime.backend.connection(), &fresh) {
            (None, None) => false,
            (Some(a), Some(b)) => {
                a.name != b.name
                    || a.kind != b.kind
                    || a.url != b.url
                    || a.api_key != b.api_key
                    || a.params != b.params
            }
            _ => true,
        };
        if changed {
            self.set_connection(fresh);
        }
    }

    /// Rebuild the settings the next reply is made from: the base settings
    /// with the current persona, system prompt, formatting and API connection
    /// written over them, so changes made in the windows (or by hand in the
    /// files, even from another terminal) apply to the next reply.
    pub(super) async fn refresh_settings(&mut self) {
        self.reload_connection().await;
        self.apply_runtime();
    }

    /// Rebuild the typed runtime config from the held snapshots and the
    /// active connection directly (no settings.json blob or overlay).
    pub(super) fn apply_runtime(&mut self) {
        let persona_snap = self.runtime.config.files().persona().clone();
        let sys = crate::settings::SysPromptSettings::from_prompt(
            self.runtime.config.files().sysprompt(),
        );
        let formatting = self.runtime.config.files().formatting().clone();
        let api = crate::settings::ApiSettings::from_connection(self.runtime.backend.connection());
        let pi = crate::settings::PersonaInjection {
            description: persona_snap.description.clone(),
            position: persona_snap.position,
            depth: persona_snap.depth,
            role: persona_snap.role,
            lorebook: persona_snap.lorebook.clone(),
        };
        let runtime = crate::settings::PromptConfig::from_domain(&pi, sys, &formatting, api);
        let changed = self.runtime.config.prompt() != &runtime
            || self.runtime.config.user_name() != persona_snap.name
            || self.runtime.config.persona_title() != persona_snap.title
            || self.runtime.config.persona_text() != pi.description
            || self.runtime.config.persona_position() != pi.position;
        self.runtime.config.set_persona(
            &persona_snap.name,
            &persona_snap.title,
            &pi.description,
            pi.position,
        );
        self.runtime.backend.apply_labels(&runtime.api);
        self.runtime.config.replace_runtime(runtime);
        if changed {
            self.runtime.config.bump_version();
        }
        self.kick_file_snapshot_check();
    }

    /// Kick a background check of the persona / sysprompt / active
    /// preset files: persona and sysprompt on their store workers
    /// (queued behind any in-flight mutation on the same worker, so
    /// the check sees post-mutation state), the preset fingerprint +
    /// conditional reload on the blocking pool. A no-change result
    /// clears the running flag silently; changed snapshots return as
    /// `UiMsg::FileSnapshotsReady` and are applied by
    /// `apply_file_snapshots`. At most one check runs at a time.
    pub(crate) fn kick_file_snapshot_check(&mut self) {
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            return;
        };
        if !self.runtime.config.files_mut().begin_check() {
            return;
        }
        let services = self.runtime.services.clone();
        let persona_snap = self.runtime.config.files().persona().clone();
        let sys_snap = self.runtime.config.files().sysprompt().cloned();
        let preset_snap = self.chat_session.preset.clone();
        let preset_fp = self.runtime.config.files().preset_fingerprint();
        let formatting_snap = self.runtime.config.files().formatting().clone();
        let root = services.root();
        self.runtime.session.spawn(async move {
            let persona_now = services
                .store_worker("persona")
                .run({
                    let root = root.clone();
                    move || Ok(crate::persona::current_in(&root))
                })
                .await
                .unwrap_or_else(|_| persona_snap.clone());
            let sys_now = services
                .store_worker("sysprompt")
                .run({
                    let root = root.clone();
                    move || Ok(crate::sysprompt::current_in(&root))
                })
                .await
                .unwrap_or_else(|_| sys_snap.clone());
            let preset_root = root.clone();
            let (preset_now, fp_now, formatting_now) = tokio::task::spawn_blocking(move || {
                let pdir = preset_root.presets_dir();
                let active = pdir.as_deref().and_then(crate::preset::active_id_in);
                let fp = pdir
                    .as_deref()
                    .zip(active.as_deref())
                    .and_then(|(d, id)| crate::preset::disk_fingerprint_in(d, id));
                let unchanged = fp == preset_fp
                    && matches!(&preset_snap, Some(p) if Some(p.id.as_str()) == active.as_deref());
                let preset = if unchanged {
                    None
                } else {
                    pdir.as_deref().and_then(crate::preset::current_in)
                };
                let formatting = crate::formatting::Formatting::load_in(&preset_root)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                (preset, fp, formatting)
            })
            .await
            .unwrap_or_else(|_| (None, preset_fp, formatting_snap.clone()));
            let changed = persona_now != persona_snap
                || sys_now != sys_snap
                || formatting_now != formatting_snap
                || preset_now.is_some();
            let payload = changed.then_some(crate::services::FileSnapshots {
                persona: persona_now,
                sysprompt: sys_now,
                preset: preset_now,
                formatting: formatting_now,
                preset_fingerprint: fp_now,
            });
            let _ = inbox
                .send(crate::services::UiMsg::FileSnapshotsReady(payload))
                .await;
        });
    }

    /// Apply a finished background snapshot check. Returns whether
    /// anything visible changed (the caller then redraws). The preset
    /// reload only replaces the in-memory active preset (and rebuilds
    /// the regex engine) when its canonical form actually moved —
    /// unsaved in-memory edits are never clobbered by a fingerprint
    /// that merely moved.
    pub(crate) fn apply_file_snapshots(
        &mut self,
        payload: Option<crate::services::FileSnapshots>,
    ) -> bool {
        self.runtime.config.files_mut().finish_check();
        let Some(snap) = payload else {
            return false;
        };
        self.runtime.config.files_mut().install(
            snap.persona,
            snap.sysprompt,
            snap.formatting,
            snap.preset_fingerprint,
        );
        if let Some(fresh) = snap.preset {
            let changed = match (&self.chat_session.preset, &fresh) {
                (None, _) => true,
                (Some(a), b) => a.id != b.id || a.canonical() != b.canonical(),
            };
            self.chat_session.preset = Some(fresh);
            if changed {
                self.refresh_regex_engine();
            }
        }
        // Rebuild the runtime config from the new snapshots (this also
        // kicks the confirming no-change check).
        self.apply_runtime();
        true
    }
}
