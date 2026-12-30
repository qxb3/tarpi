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
        let ch = prompt::strip_card_comments(&self.chat_session.character);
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
    #[allow(dead_code)] // convenience wrapper without a depth
    pub(super) fn apply_stored_regex(&self, text: &str, is_user: bool, is_edit: bool) -> String {
        self.apply_stored_regex_at(text, is_user, is_edit, None)
    }

    /// Like [`Self::apply_stored_regex`], with the message's depth from the
    /// end for scripts that set `minDepth` / `maxDepth`.
    pub(super) fn apply_stored_regex_at(
        &self,
        text: &str,
        is_user: bool,
        is_edit: bool,
        depth_from_end: Option<usize>,
    ) -> String {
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
            depth_from_end,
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
        let placement = if is_user { 1 } else { 2 };
        let ctx = self.regex_macro_ctx();
        let local_vars = self.chat_session.chat.header().variables();
        let global_vars = self.runtime.config.global_variables();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        // The same text can render differently at another depth, in a user or
        // character slot, or after settings/macros changed: key on all of it.
        idx.hash(&mut h);
        placement.hash(&mut h);
        depth_from_end.hash(&mut h);
        self.runtime.config.version().hash(&mut h);
        ctx.user.hash(&mut h);
        ctx.char_name.hash(&mut h);
        ctx.description.hash(&mut h);
        ctx.personality.hash(&mut h);
        ctx.scenario.hash(&mut h);
        ctx.persona.hash(&mut h);
        local_vars.hash(&mut h);
        global_vars.hash(&mut h);
        let key = (idx, h.finish());
        if let Some(hit) = render.regex_cached(key) {
            return hit;
        }
        let mut macro_state = prompt::MacroState::from_lists(&local_vars, global_vars);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use crate::preset::{Preset, RegexScript};
    use serde_json::json;

    #[test]
    fn display_cache_rechecks_depth_and_context() {
        let mut script = RegexScript::default();
        script.id = "depth".into();
        script.script_name = "depth".into();
        script.find_regex = "/x/g".into();
        script.replace_string = "near".into();
        script.markdown_only = true;
        script.placement = vec![2];
        script.min_depth = Some(2);
        script.max_depth = Some(4);
        let mut preset = Preset::default();
        preset.name = "T".into();
        preset.regex_scripts = vec![script];

        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.chat_session.preset = Some(preset.clone());
        app.chat_session.regex_engine =
            std::sync::Arc::new(crate::regexscript::RegexEngine::from_preset(&preset));
        let mut render = RenderState::default();
        assert_eq!(app.preset_display_text(&mut render, 0, "x", false, 1), "x");
        assert_eq!(
            app.preset_display_text(&mut render, 0, "x", false, 2),
            "near",
            "a depth change invalidates the cached display transform"
        );
    }

    #[test]
    fn stored_regex_depth_gates_sending_and_editing() {
        let mut script = RegexScript::default();
        script.id = "store-depth".into();
        script.script_name = "store-depth".into();
        script.find_regex = "/x/g".into();
        script.replace_string = "y".into();
        // Plain script (neither markdownOnly nor promptOnly): stored path.
        script.placement = vec![2];
        script.min_depth = Some(1);
        script.run_on_edit = true;
        let mut preset = Preset::default();
        preset.name = "T".into();
        preset.regex_scripts = vec![script];

        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.chat_session.preset = Some(preset.clone());
        app.chat_session.regex_engine =
            std::sync::Arc::new(crate::regexscript::RegexEngine::from_preset(&preset));

        // A brand-new message is at depth 0, below minDepth 1: untouched.
        assert_eq!(app.apply_stored_regex_at("x", false, false, Some(0)), "x");
        // An older message at depth 1 is transformed.
        assert_eq!(app.apply_stored_regex_at("x", false, false, Some(1)), "y");
        assert_eq!(app.apply_stored_regex_at("x", false, true, Some(1)), "y");
    }
}
