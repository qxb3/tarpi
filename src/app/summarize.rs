//! `/summarize`: a summary of a long chat, written in passes and kept as a new
//! branch next to the original. This is tarpi's quiet generation path:
//! `quiet`-triggered preset blocks are included in each summary request.

use super::chat;
use super::chatstore;
use super::conn;
use super::summary;
use super::textgen;
use super::App;
use super::Instant;
use super::Outcome;
use super::Pending;
use super::NO_CONNECTION;

impl App {
    /// `/summarize`: write an in-depth summary of the whole chat. While it is
    /// written nothing is shown but the status row; when it is done it
    /// appears whole as a new summary branch of the chat (the summary is the only
    /// message), and branch 1 stays the conversation as it was. The chat is
    /// also saved whole under another name, and nothing changes if the
    /// summary is stopped or fails.
    pub(super) async fn summarize(&mut self) {
        if self.one_shot_blocks("branching (summarize)") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            self.set_status("finish what you are doing first, then /summarize", false);
            return;
        }
        let blocks = summary::transcript(
            self.chat_session.chat.messages(),
            self.runtime.config.user_name(),
            &self.chat_session.character.name,
        );
        if blocks.len() < 3 {
            self.set_status("nothing to summarize yet", false);
            return;
        }
        // The context size and the connection may have changed since the last reply.
        self.refresh_settings().await;
        let ctx = self.runtime.config.api().context_window().max(512);
        let plan = match summary::plan(&blocks, ctx, self.runtime.chars_per_token) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(e, true);
                return;
            }
        };
        self.runtime.jobs.set_summary_job(summary::Job {
            plan,
            count: blocks.len(),
            next: 0,
            so_far: String::new(),
        });
        self.start_summary_pass().await;
    }

    /// Start request `job.next` of the running `/summarize`.
    pub(super) async fn start_summary_pass(&mut self) {
        let Some((part, so_far, target, pass, passes)) =
            self.runtime.jobs.summary_job().and_then(|j| {
                (j.next < j.plan.parts.len()).then(|| {
                    (
                        j.plan.parts[j.next].clone(),
                        j.so_far.clone(),
                        j.plan.target,
                        j.next,
                        j.plan.parts.len(),
                    )
                })
            })
        else {
            self.runtime.jobs.clear_summary_job();
            return;
        };
        let Some(c) = self.runtime.backend.connection_cloned() else {
            self.runtime.jobs.clear_summary_job();
            self.set_status(NO_CONNECTION, true);
            return;
        };
        let pt = summary::pass_target(target, pass, passes);
        // The prompt `/summarize-prompt` saved (the built-in default until
        // then); re-read per pass, like the other settings files.
        let template = crate::config::load_summarize_prompt_in(&self.runtime.services.root());
        let body = summary::body(
            &template,
            self.runtime.config.user_name(),
            &self.chat_session.character.name,
            &part,
            &so_far,
            pass,
            passes,
        );
        let local_variables = self.chat_session.chat.header().variables();
        let tp = textgen::build_summary_prompt_with_vars(
            self.runtime.config.prompt(),
            self.runtime.config.user_name(),
            &self.chat_session.character.name,
            &body,
            self.chat_session.preset.as_ref(),
            Some(&self.chat_session.character),
            self.runtime.config.persona_text(),
            &local_variables,
            self.runtime.config.global_variables(),
        );
        let c = conn::for_summary(&c, summary::reply_cap(pt));
        let direct = match conn::build_request(&c, &tp.prompt, &tp.messages, &tp.stop) {
            Ok(r) => r,
            Err(e) => {
                self.runtime.jobs.clear_summary_job();
                self.set_status(format!("{:#}", e), true);
                return;
            }
        };
        let id = self.runtime.jobs.bump_id();
        let tx = self.runtime.gen_tx.clone();
        let handle = self.runtime.session.spawn(conn::run(
            direct,
            id,
            tx,
            self.runtime.services.http.clone(),
            Some(self.runtime.services.stats.clone()),
        ));
        self.runtime.jobs.begin(
            Pending {
                text: String::new(),
                shown: 0,
                queue: std::collections::VecDeque::new(),
                credit: 0.0,
                shown_at: Instant::now(),
                replace_last: false,
                reset: false,
                started: chat::now_iso(),
                continue_from: None,
                summary: true,
                impersonate: false,
                box_before: String::new(),
                reasoning: String::new(),
                end: None,
                imp: super::types::ImpState::new(),
                tool_calls: Vec::new(),
            },
            handle,
        );
        self.chat_session.scroll = 0;
        self.ui.status = None;
    }

    /// A request of `/summarize` ended: go on with the next one, or put the
    /// finished summary into the chat.
    pub(super) async fn finish_summary_pass(&mut self, p: Pending, outcome: Outcome) {
        let Some(mut job) = self.runtime.jobs.take_summary_job() else {
            return;
        };
        match outcome {
            Outcome::Done => {}
            Outcome::Stopped => {
                self.set_status("summary stopped \u{2014} the chat is unchanged", false);
                return;
            }
            Outcome::Failed(e) => {
                self.set_status(
                    format!("summary failed: {} \u{2014} the chat is unchanged", e),
                    true,
                );
                return;
            }
        }
        let text = self.clean_summary(&p.text);
        if text.is_empty() {
            self.set_status(
                "the model returned an empty summary \u{2014} the chat is unchanged",
                true,
            );
            return;
        }
        job.so_far = text;
        job.next += 1;
        if job.next < job.plan.parts.len() {
            self.runtime.jobs.set_summary_job(job);
            self.start_summary_pass().await;
        } else {
            self.apply_summary(job, p.started).await;
        }
    }

    /// Tidy a finished summary: no name cue in front, and nothing after the
    /// last full sentence (a reply that hit its length limit stops mid-sentence).
    pub(super) fn clean_summary(&self, text: &str) -> String {
        let mut out = chat::tidy(&crate::leakguard::scrub(text));
        let cue = format!("{}:", self.chat_session.character.name);
        if let Some(rest) = out.strip_prefix(cue.as_str()) {
            out = rest.trim_start().to_string();
        }
        if let Some(rest) = out.strip_prefix("SUMMARY:") {
            out = rest.trim_start().to_string();
        }
        // No synthetic closers in stored text (display-only, as for replies).
        textgen::trim_to_end_sentence(&out)
    }

    /// Put the finished summary into the chat as its summary branch (see `summarize`).
    pub(super) async fn apply_summary(&mut self, job: summary::Job, started: String) {
        let summary::Job {
            plan,
            count,
            so_far,
            ..
        } = job;
        let before = plan.before;
        let after = summary::est_tokens(so_far.chars().count(), self.runtime.chars_per_token);
        if after >= before {
            self.set_status(
                "the summary is not shorter than the chat \u{2014} the chat is unchanged",
                true,
            );
            return;
        }
        // Keep the whole chat under another name first: a summary can lose
        // details, the story must not be lost with them.
        let backup = match self.backup_chat().await {
            Ok(name) => name,
            Err(e) => {
                self.set_status(
                    format!(
                        "could not keep a copy of the chat, so nothing was changed: {:#}",
                        e
                    ),
                    true,
                );
                return;
            }
        };
        let finished = chat::now_iso();
        let messages = chat::with_summary_branch(
            self.chat_session.chat.messages(),
            &self.chat_session.character.name,
            &so_far,
            self.runtime.backend.model(),
            &started,
            &finished,
        );
        self.chat_session.chat.set_messages(messages);
        self.chat_session.scroll = 0;
        self.ui.reveal = Some(0);
        self.save().await;
        let cut = 100usize.saturating_sub(after * 100 / before.max(1));
        let branch_no = self
            .chat_session
            .chat
            .messages()
            .first()
            .and_then(chat::branch_pos)
            .map(|(a, _)| a + 1)
            .unwrap_or(2);
        self.set_status(
            format!(
                "summarized {} messages: ~{} \u{2192} ~{} tokens (-{}%). Added as summary branch {}/{}; branch 1 is the whole conversation, and a copy is saved as {}",
                count,
                summary::fmt_tokens(before),
                summary::fmt_tokens(after),
                cut,
                branch_no,
                branch_no,
                backup
            ),
            false,
        );
    }

    /// Save the chat as it is now under a new name (`<chat>_before-summary`,
    /// then `...2`, `...3`), and return that name.
    pub(super) async fn backup_chat(&self) -> anyhow::Result<String> {
        let existing: Vec<String> =
            chatstore::list_async(&self.runtime.services, self.chat_session.chat.avatar())
                .await?
                .iter()
                .map(|c| c.file_id.clone())
                .collect();
        let base = format!("{}_before-summary", self.chat_session.chat.file());
        let mut name = base.clone();
        let mut n = 2;
        while existing.iter().any(|e| e.eq_ignore_ascii_case(&name)) {
            name = format!("{}{}", base, n);
            n += 1;
        }
        chatstore::save_async(
            &self.runtime.services,
            self.chat_session.chat.avatar(),
            &name,
            &self.chat_session.chat.copy_lines(),
        )
        .await?;
        Ok(name)
    }
}
