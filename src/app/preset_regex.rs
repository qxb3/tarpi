//! Preset regex-engine lifecycle: compile/nudge the active preset's display
//! and prompt scripts off the UI task and apply the ready engine by revision.

use super::{App, RenderState};
use super::prompt;

impl App {
    pub(super) fn bump_prompt_version(&mut self) {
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

}
