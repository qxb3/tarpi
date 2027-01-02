//! The `/prompt` window: the exact prompt of the next reply.

use super::prompt;
use super::summary;
use super::textgen;
use super::App;
use super::DefaultHasher;
use super::KeyCode;
use super::KeyEvent;
use super::KeyModifiers;
use super::PromptView;
use crate::tui::{list_jump, ListJump};
use std::hash::{Hash, Hasher};

impl App {
    /// `/prompt`: show the prompt the next reply would be sent with, on two
    /// pages: the pre-prompt (system prompt, character card, persona, examples,
    /// instruct formatting; no messages) and the post-prompt (the latest
    /// `textgen::POST_MESSAGES` messages that fit into the context size, and
    /// the cue).
    pub(super) async fn show_prompt(&mut self) {
        // The same fresh settings, persona and system prompt a reply would use.
        self.refresh_settings().await;
        let mut inputs = self.prompt_inputs(
            self.chat_session.chat.messages().len(),
            false,
            None,
            false,
            false,
        );
        inputs.dry_run = true;
        let key = self.preview_cache_key(&inputs);
        if let Some(view) = self.runtime.metrics.preview_for(key) {
            self.ui.windows.set_prompt_view(Some(view));
            return;
        }
        if self.runtime.inbox_tx.is_none() {
            if self.chat_session.engine_deferred {
                self.refresh_regex_engine();
                inputs = self.prompt_inputs(
                    self.chat_session.chat.messages().len(),
                    false,
                    None,
                    false,
                    false,
                );
                inputs.dry_run = true;
            }
            let tp = textgen::build_prompt_owned(&inputs);
            self.apply_prompt_view(&tp);
            return;
        }
        // Open instantly with the local (keyword/word) prompt, then let the
        // Prompt lane add HTTP embedding matches in the background and cache
        // the finished preview for this prompt state.
        let local = textgen::build_prompt_owned(&inputs);
        self.apply_prompt_view(&local);
        let stamp = self.stamp();
        self.runtime.jobs.set_pending_view(stamp, key);
        self.dispatch_prompt_job(inputs, stamp);
    }

    /// Stable key for the complete prompt state (inputs plus embedding
    /// settings), so the cached `/prompt` preview is reused only when nothing
    /// it depends on changed.
    fn preview_cache_key(&self, inputs: &textgen::PromptInputs) -> u64 {
        let mut h = DefaultHasher::new();
        self.runtime.config.version().hash(&mut h);
        format!("{:?}", inputs.config).hash(&mut h);
        format!("{:?}", inputs.ch).hash(&mut h);
        inputs.user_name.hash(&mut h);
        inputs.persona.hash(&mut h);
        inputs.persona_position.hash(&mut h);
        format!("{:?}", inputs.note).hash(&mut h);
        // The history itself is keyed by the chat's revision/instance
        // (see `prompt_fingerprint`): formatting every message to hash
        // it here would rebuild the whole chat text per views.
        self.chat_session.chat.instance().hash(&mut h);
        self.chat_session.chat.revision().hash(&mut h);
        inputs.history.len().hash(&mut h);
        inputs.chars_per_token.to_bits().hash(&mut h);
        inputs.continue_text.hash(&mut h);
        inputs.nudge.hash(&mut h);
        inputs.avatar.hash(&mut h);
        format!("{:?}", inputs.preset).hash(&mut h);
        inputs.impersonate.hash(&mut h);
        inputs.local_variables.hash(&mut h);
        inputs.global_variables.hash(&mut h);
        inputs.dry_run.hash(&mut h);
        inputs.gen_type.hash(&mut h);
        inputs.vision.hash(&mut h);
        inputs.empty_send.hash(&mut h);
        let root = self.runtime.services.root();
        format!("{:?}", crate::embeddings::load_config_in(&root)).hash(&mut h);
        format!("{:?}", crate::config::load_vector_memory_in(&root)).hash(&mut h);
        h.finish()
    }

    /// Render a built prompt into the `/prompt` window (two pages).
    pub(crate) fn apply_prompt_view(&mut self, tp: &textgen::TgPrompt) {
        let view = self.build_prompt_view(tp);
        self.ui.windows.set_prompt_view(Some(view));
    }

    /// Build the two-page `/prompt` view for `tp` without opening it.
    pub(crate) fn build_prompt_view(&self, tp: &textgen::TgPrompt) -> PromptView {
        let chars = tp.prompt.chars().count();
        let tokens = prompt::est_tokens(&tp.prompt, self.runtime.chars_per_token)
            + crate::media::attached_tokens(&tp.messages);
        let tidy = |t: &str| -> String {
            let mut text = String::new();
            for c in t.chars() {
                match c {
                    '\n' => text.push('\n'),
                    '\t' => text.push_str("    "),
                    '\r' => {}
                    c if c.is_control() => text.push(' '),
                    c => text.push(c),
                }
            }
            text
        };
        let split = if tp.prompt.is_char_boundary(tp.split) {
            tp.split
        } else {
            0
        };
        let view = if tp.prompt.is_char_boundary(tp.view) {
            tp.view.max(split)
        } else {
            split
        };
        // Page 1: no messages. Page 2: the latest ones and the cue; older
        // messages that are in the request are left out of both pages.
        let pre = &tp.prompt[..split];
        let post = &tp.prompt[view..];
        let mut post_text = tidy(post);
        if tp.hidden > 0 {
            post_text = format!(
                "[{} earlier message{} in the prompt, not shown here]\n{}",
                tp.hidden,
                if tp.hidden == 1 { "" } else { "s" },
                post_text
            );
        }
        let mut title = format!(
            " \u{b7} {} chars \u{b7} ~{} tokens ",
            chars,
            summary::fmt_tokens(tokens)
        );
        if let Some(p) = &self.chat_session.preset {
            title.push_str(&format!("\u{b7} preset {} ", p.name));
        }
        if let Some(w) = &tp.warn {
            title.push_str(&format!("\u{b7} {w} "));
        }
        PromptView {
            texts: [tidy(pre), post_text],
            tab: 0,
            title,
            scroll: 0,
            page: 10,
            pending_g: false,
            wrapped: Vec::new(),
            wrapped_w: 0,
        }
    }

    /// Keys in the `/prompt` window: scroll, Esc / q / Enter close.
    pub(super) fn prompt_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let mut close = false;
        let vim = self.chat_session.input.vim_enabled();
        if let Some(v) = self.ui.windows.prompt_view_mut() {
            let page = v.page.max(1);
            let half = (page / 2).max(1);
            match list_jump(&mut v.pending_g, &k, vim) {
                ListJump::Pending => return,
                ListJump::First => {
                    v.scroll = 0;
                    return;
                }
                ListJump::Last => {
                    v.scroll = usize::MAX;
                    return;
                }
                ListJump::None => {}
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter if !ctrl => close = true,
                KeyCode::Char('c') if ctrl => close = true,
                KeyCode::Up | KeyCode::Char('k') if !ctrl => v.scroll = v.scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') if !ctrl => {
                    v.scroll = v.scroll.saturating_add(1)
                }
                KeyCode::PageUp => v.scroll = v.scroll.saturating_sub(page),
                KeyCode::PageDown | KeyCode::Char(' ') => v.scroll = v.scroll.saturating_add(page),
                KeyCode::Char('u') if ctrl => v.scroll = v.scroll.saturating_sub(half),
                KeyCode::Char('d') if ctrl => v.scroll = v.scroll.saturating_add(half),
                KeyCode::Home => v.scroll = 0,
                KeyCode::End => v.scroll = usize::MAX,
                // The two pages: pre-prompt and post-prompt.
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') if !ctrl => v.set_tab(1),
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') if !ctrl => v.set_tab(0),
                KeyCode::Char('1') if !ctrl => v.set_tab(0),
                KeyCode::Char('2') if !ctrl => v.set_tab(1),
                _ => {}
            }
        }
        if close {
            self.ui.windows.set_prompt_view(None);
        }
    }
}
