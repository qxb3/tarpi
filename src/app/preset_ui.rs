//! Applying an RP preset chosen in the `/presets` screen to the chat's active
//! connection.

use super::conn;
use super::App;

impl App {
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
        let root = self.runtime.services.root();
        let id_owned = id.to_string();
        let load_root = root.clone();
        let activated =
            tokio::task::spawn_blocking(move || -> anyhow::Result<crate::preset::Preset> {
                let dir = load_root
                    .presets_dir()
                    .ok_or_else(|| anyhow::anyhow!("no config directory on this system"))?;
                let p = crate::preset::load_in(&dir, &id_owned)
                    .ok_or_else(|| anyhow::anyhow!("no preset '{}'", id_owned))?;
                crate::preset::set_active_in(&dir, Some(&id_owned))?;
                Ok(p)
            })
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
                let fp = root
                    .presets_dir()
                    .and_then(|d| crate::preset::disk_fingerprint_in(&d, &p.id));
                self.runtime.config.files_mut().set_preset_fingerprint(fp);
                self.refresh_regex_engine();
                self.bump_prompt_version();
                let mut report = format!("preset {name} on");
                // Switching presets clears the previous preset's stamped
                // samplers first (item 2), whether or not the new one applies.
                let old_stamp = self
                    .runtime
                    .backend
                    .connection()
                    .map(|c| c.preset_stamp.clone())
                    .unwrap_or_default();
                if self.runtime.backend.has_connection() && !old_stamp.is_empty() {
                    if let Some(c) = self.runtime.backend.connection_mut() {
                        if let Some(dir) = root.presets_dir() {
                            crate::preset::clear_preset_samplers_in(&dir, c, &old_stamp);
                        } else {
                            crate::preset::clear_preset_samplers(c, &old_stamp);
                        }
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
                            Err(e) => {
                                report.push_str(&format!(" \u{b7} could not save api.yaml: {e:#}"))
                            }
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
                // Samplers may have changed the connection's limits (context,
                // reply tokens): refresh the typed runtime config right away.
                self.apply_runtime();
                self.set_status(report, false);
            }
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    #[tokio::test]
    async fn activating_a_preset_uses_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-preset-activate-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let pdir = root.presets_dir().unwrap();
        let mut preset = crate::preset::Preset::default();
        preset.name = "Mine".into();
        crate::preset::save_in(&pdir, &mut preset).unwrap();
        let id = preset.id.clone();

        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        app.activate_preset(&id).await;
        assert_eq!(
            app.chat_session.preset.as_ref().map(|p| p.id.as_str()),
            Some(id.as_str())
        );
        assert_eq!(
            crate::preset::active_id_in(&pdir).as_deref(),
            Some(id.as_str())
        );
        let status = app.ui.status.as_ref().unwrap();
        assert!(
            !status.1 && status.0.contains("preset Mine on"),
            "{status:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn editing_none_with_no_active_pointer_makes_the_edit_apply_and_persist() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-preset-none-edit-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let pdir = root.presets_dir().unwrap();
        let mut none = crate::preset::none_preset();
        none.block_mut("main").unwrap().content = "EDITED_MAIN".into();
        crate::preset::save_in(&pdir, &mut none).unwrap();
        assert_eq!(crate::preset::active_id_in(&pdir), None);

        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        app.presets_closed(
            Ok(crate::presetstui::PresetExit {
                activated: None,
                edited_active: true,
                note: None,
            }),
            24,
        )
        .await;
        let p = app
            .chat_session
            .preset
            .as_ref()
            .expect("the edited none preset is loaded");
        assert_eq!(p.id, "none");
        assert_eq!(
            p.block("main").map(|b| b.content.as_str()),
            Some("EDITED_MAIN")
        );
        assert_eq!(crate::preset::active_id_in(&pdir).as_deref(), Some("none"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
