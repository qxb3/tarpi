//! Preset management workflows: deleting a preset and importing a preset file
//! off the UI task.

use super::{App, persona};

impl App {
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
        if self.runtime.services.root().presets_dir().and_then(|d| crate::preset::active_id_in(&d)).as_deref() == Some(id) {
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

}
