//! The API connection the replies come from: setting it up, reloading it
//! after the `/api`, `/formatting` and `/lore` windows close, and the settings
//! that go with it.

use super::*;

/// `(source, model, api type for the title bar)` for the active API.
pub(super) fn backend_info(settings: &Value) -> (String, String, String) {
    let api = crate::settings::ApiSettings::from_settings(settings);
    match api.main_api.as_str() {
        "textgenerationwebui" => {
            let label = api.textgen_type.clone();
            (api.textgen_type, String::new(), label)
        }
        other => (
            other.to_string(),
            String::new(),
            format!("{} (unsupported)", other),
        ),
    }
}

impl App {
    /// At start-up: say how to get going when there is no API connection yet.
    pub fn hint_if_no_connection(&mut self) {
        if !self.backend.has_connection() {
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
            Ok(()) => match self.backend.connection() {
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
        formatting::normalize(&mut self.settings);
        self.settings_ver += 1;
        match res {
            Err(e) => self.set_status(format!("formatting: {:#}", e), true),
            Ok(()) => self.set_status("back in the chat, using your formatting".to_string(), false),
        }
    }

    /// The lorebook manager (`/lore`) was closed: the books it saved are used
    /// from now on (prompt token counts too), not only from the next reply.
    pub fn lore_closed(&mut self, res: anyhow::Result<()>, rows: u16) {
        self.on_resize(rows);
        self.settings_ver += 1;
        match res {
            Err(e) => self.set_status(format!("lorebooks: {:#}", e), true),
            Ok(()) => self.set_status("back in the chat, using your lorebooks".to_string(), false),
        }
    }

    /// Use `c` from now on (with `None` there is no way to generate).
    /// The title bar then shows the connection's backend and address.
    pub fn set_connection(&mut self, c: Option<conn::Connection>) {
        self.backend.replace(c);
        if let Some(c) = self.backend.connection() {
            conn::overlay(&mut self.settings, c);
        }
        self.backend.apply_labels(&self.settings);
        self.settings_ver += 1;
    }

    /// Re-read `api.yaml` so changes made in `/api` (even in another
    /// terminal) apply to the next reply. An unreadable file keeps the
    /// connection as it was.
    pub(super) async fn reload_connection(&mut self) {
        let Ok(store) = conn::Store::load_async(&self.services).await else {
            return;
        };
        let fresh = store.active_connection();
        let changed = match (self.backend.connection(), &fresh) {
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
        self.apply_settings(config::base_settings());
    }

    pub(super) fn apply_settings(&mut self, mut settings: Value) {
        // Pure in-memory: persona/sysprompt come from the snapshots
        // (refreshed off-thread by `kick_file_snapshot_check`), the
        // preset is the in-memory active one. No directory scans, no
        // file reads, no hashing on the UI thread — hand edits and
        // other terminals' changes arrive via the background check
        // kicked below and apply from the next tick/reply.
        let persona_snap = self.files.persona().clone();
        self.files.apply_to(&mut settings);
        if let Some(c) = self.backend.connection() {
            conn::overlay(&mut settings, c);
        }
        self.user_name = persona_snap.name.clone();
        self.persona_title = persona_snap.title.clone();
        let pi = crate::settings::PersonaInjection::from_settings(&settings);
        self.persona = pi.description;
        self.persona_position = pi.position;
        self.backend.apply_labels(&settings);
        self.settings = settings;
        self.settings_ver += 1;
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
        let Some(inbox) = self.inbox_tx.clone() else {
            return;
        };
        if !self.files.begin_check() {
            return;
        }
        let services = self.services.clone();
        let persona_snap = self.files.persona().clone();
        let sys_snap = self.files.sysprompt().cloned();
        let preset_snap = self.preset.clone();
        let preset_fp = self.files.preset_fingerprint();
        let formatting_snap = self.files.formatting().clone();
        self.session.spawn(async move {
            let persona_now = services
                .store_worker("persona")
                .run(|| Ok(crate::persona::current()))
                .await
                .unwrap_or_else(|_| persona_snap.clone());
            let sys_now = services
                .store_worker("sysprompt")
                .run(|| Ok(crate::sysprompt::current()))
                .await
                .unwrap_or_else(|_| sys_snap.clone());
            let (preset_now, fp_now, formatting_now) = tokio::task::spawn_blocking(move || {
                let active = crate::preset::active_id();
                let fp = active.as_deref().and_then(crate::preset::disk_fingerprint);
                let unchanged = fp == preset_fp
                    && matches!(&preset_snap, Some(p) if Some(p.id.as_str()) == active.as_deref());
                let preset = if unchanged {
                    None
                } else {
                    crate::preset::current()
                };
                let formatting = crate::formatting::Formatting::load()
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
            let payload = changed.then(|| crate::services::FileSnapshots {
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
        self.files.finish_check();
        let Some(snap) = payload else {
            return false;
        };
        self.files.install(
            snap.persona,
            snap.sysprompt,
            snap.formatting,
            snap.preset_fingerprint,
        );
        if let Some(fresh) = snap.preset {
            let changed = match (&self.preset, &fresh) {
                (None, _) => true,
                (Some(a), b) => a.id != b.id || a.canonical() != b.canonical(),
            };
            self.preset = Some(fresh);
            if changed {
                self.refresh_regex_engine();
            }
        }
        // Re-apply the held settings value over the new snapshots
        // (this also kicks the confirming no-change check).
        let settings = self.settings.clone();
        self.apply_settings(settings);
        true
    }
}
