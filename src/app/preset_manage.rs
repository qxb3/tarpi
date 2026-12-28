//! Preset management workflows: importing a preset file off the UI task.

use super::{persona, App};

impl App {
    /// Import an RP preset from already-fetched bytes (the unified
    /// `/import`): the write + reload + lint run on the blocking pool
    /// under a Save-lane permit in a session job, and the composed
    /// status text returns over the inbox. No-inbox (tests) awaits
    /// the same blocking closure inline.
    pub(super) async fn dispatch_preset_import(&mut self, bytes: Vec<u8>, stem: String) {
        let root = self.runtime.services.root();
        let work = move || -> Result<String, String> {
            let dir = root
                .presets_dir()
                .ok_or_else(|| "no config directory on this system".to_string())?;
            let outcome = crate::preset::import_bytes_in(&dir, &bytes, &stem, None, false)
                .map_err(|e| format!("{e:#}"))?;
            let id = outcome.id().to_string();
            let (verb, name) = match &outcome {
                persona::Imported::Added(id) => ("added", id.clone()),
                persona::Imported::Updated(id) => ("updated", id.clone()),
                persona::Imported::Skipped(id) => {
                    ("skipped (identical one already here)", id.clone())
                }
            };
            let loaded = crate::preset::load_in(&dir, &id);
            let display = loaded.as_ref().map(|p| p.name.clone()).unwrap_or(name);
            let notes = loaded.map(|p| crate::preset::lint(&p).len()).unwrap_or(0);
            Ok(format!(
                "preset {verb}: {display}{}",
                if notes > 0 {
                    format!(
                        " ({notes} lint note{}; l in /presets shows them)",
                        if notes == 1 { "" } else { "s" }
                    )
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
                    format!(
                        "preset import {}",
                        crate::services::describe_join_failure(e)
                    ),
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
            let _ = inbox
                .send(crate::services::UiMsg::PresetImported(out))
                .await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    #[tokio::test]
    async fn preset_import_writes_into_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-preset-import-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        let bytes = br#"{"name":"MyPreset","prompts":[]}"#.to_vec();
        app.dispatch_preset_import(bytes, "MyPreset".into()).await;
        let pdir = root.presets_dir().unwrap();
        let list = crate::preset::list_in(&pdir);
        assert_eq!(list.len(), 1, "preset saved in the services root");
        assert_eq!(list[0].name, "MyPreset");
        let status = app.ui.status.as_ref().unwrap();
        assert!(!status.1 && status.0.contains("preset added"), "{status:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
