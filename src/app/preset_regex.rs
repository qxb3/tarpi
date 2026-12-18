//! Preset regex-engine lifecycle: compile/nudge the active preset's display
//! and prompt scripts off the UI task and apply the ready engine by revision.

use super::prompt;
use super::{App, RenderState};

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
            self.apply_regex_ready_sync(preset.as_ref());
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

    fn apply_regex_ready_sync(&mut self, preset: Option<&crate::preset::Preset>) {
        self.chat_session.regex_engine = std::sync::Arc::new(match preset {
            Some(p) => crate::regexscript::RegexEngine::from_preset(p),
            None => crate::regexscript::RegexEngine::default(),
        });
        self.chat_session.engine_deferred = false;
        let _ = self.chat_session.engine_watch.send_replace((
            self.runtime.revisions.preset_rev(),
            self.chat_session.regex_engine.clone(),
        ));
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
        if stamp.session == self.runtime.session.id
            && stamp.preset_rev == self.runtime.revisions.preset_rev()
        {
            self.chat_session.regex_engine = engine;
            self.chat_session.engine_deferred = false;
            let _ = self
                .chat_session
                .engine_watch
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
    /// Macro context for regex scripts (ST `substituteParams` inside a
    /// regex find/replace uses the current chat's card/persona values).
    fn regex_macro_ctx(&self) -> prompt::Ctx {
        let ch = &self.chat_session.character;
        let mut ctx = prompt::Ctx {
            user: self.runtime.config.user_name().to_string(),
            char_name: ch.name.clone(),
            ..Default::default()
        };
        ctx.description = prompt::subst(&ch.description, &ctx).trim().to_string();
        ctx.personality = prompt::subst(&ch.personality, &ctx).trim().to_string();
        ctx.scenario = prompt::subst(&ch.scenario, &ctx).trim().to_string();
        ctx.persona = prompt::subst(self.runtime.config.persona_text(), &ctx)
            .trim()
            .to_string();
        ctx
    }

    /// Plain regex scripts (neither markdownOnly nor promptOnly) run on
    /// stored content: on send, on a finished reply, and on edit (honoring
    /// `runOnEdit`).
    pub(super) fn apply_stored_regex(&self, text: &str, is_user: bool, is_edit: bool) -> String {
        if self.chat_session.regex_engine.is_empty() {
            return text.to_string();
        }
        let placement = if is_user { 1 } else { 2 };
        let ctx = self.regex_macro_ctx();
        let mut macro_state = prompt::MacroState::from_lists(
            &self.chat_session.chat.header().variables(),
            self.runtime.config.global_variables(),
        );
        self.chat_session.regex_engine.apply_stored_state(
            text,
            placement,
            None,
            is_edit,
            &ctx,
            &mut macro_state,
        )
    }

    pub(super) fn preset_display_native(&self) -> bool {
        self.runtime.config.power_user().preset_display != "raw"
    }

    /// One saved message's display text: name macros substituted, then
    /// the preset's display scripts applied. The result may contain HTML
    /// from the script replacements; the chat renderer turns it into
    /// terminal styling. Cached per (index, text hash); the stored chat
    /// text is never touched.
    pub(super) fn preset_display_text(
        &self,
        render: &mut RenderState,
        idx: usize,
        raw: &str,
        is_user: bool,
        depth_from_end: usize,
    ) -> String {
        let text = prompt::subst_display(
            raw,
            self.runtime.config.user_name(),
            &self.chat_session.character.name,
        );
        if self.chat_session.regex_engine.is_empty() || !self.preset_display_native() {
            return text;
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let key = (idx, h.finish());
        if let Some(hit) = render.regex_cached(key) {
            return hit;
        }
        let placement = if is_user { 1 } else { 2 };
        let ctx = self.regex_macro_ctx();
        let mut macro_state = prompt::MacroState::from_lists(
            &self.chat_session.chat.header().variables(),
            self.runtime.config.global_variables(),
        );
        let transformed = self.chat_session.regex_engine.apply_display_state(
            &text,
            placement,
            Some(depth_from_end),
            &ctx,
            &mut macro_state,
        );
        render.cache_regex(key, transformed.clone());
        transformed
    }
}
