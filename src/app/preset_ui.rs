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
        let id_owned = id.to_string();
        let activated =
            tokio::task::spawn_blocking(move || crate::preset::activate(&id_owned)).await;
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
                self.runtime
                    .config
                    .files_mut()
                    .set_preset_fingerprint(crate::preset::disk_fingerprint(&p.id));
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
                self.set_status(report, false);
            }
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }
}
