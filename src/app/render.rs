//! Turning the chat into the lines the UI draws.

use super::chat;
use super::prompt;
use super::prose;
use super::state::CachedMessage;
use super::ui;
use super::App;
use super::Line;
use super::RenderState;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Compact JSON with spaces after commas/colons, for readable one-line tool
/// results: `{"rolls": [3, 4], "total": 8}`.
fn spaced_json(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()),
                        spaced_json(v)
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        serde_json::Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(spaced_json).collect();
            format!("[{}]", inner.join(", "))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

fn format_tool_result(content: &str) -> String {
    let text = content.trim();
    if text.is_empty() {
        return String::new();
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => spaced_json(&v),
        Err(_) => text.to_string(),
    }
}

fn wrapped_rows(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            out.push(String::new());
        } else {
            out.extend(ui::wrap_rows(line, width));
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// One muted tool-call row: `  ⚙ roll_dice  {"formula":"2d6+1"}`.
fn push_tool_call(lines: &mut Vec<Line<'static>>, call: &crate::tools::ToolCall, width: usize) {
    let theme = crate::theme::current();
    let muted = Style::default().fg(theme.muted);
    let name_style = muted.add_modifier(Modifier::BOLD);
    let head = format!("  \u{2699} {}  ", call.name);
    let head_w = ui::cols_of(&head);
    let args = if call.arguments.trim().is_empty() {
        "{}".to_string()
    } else {
        call.arguments.trim().to_string()
    };
    let avail = width.saturating_sub(head_w).max(1);
    for (i, row) in wrapped_rows(&args, avail).into_iter().enumerate() {
        if i == 0 {
            lines.push(Line::from(vec![
                Span::styled("  \u{2699} ".to_string(), muted),
                Span::styled(call.name.clone(), name_style),
                Span::styled("  ".to_string(), muted),
                Span::styled(row, muted),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(" ".repeat(head_w), muted),
                Span::styled(row, muted),
            ]));
        }
    }
}

/// One muted tool-result row: `    → {"rolls": [3, 4], "total": 8}`.
fn push_tool_result(lines: &mut Vec<Line<'static>>, content: &str, is_error: bool, width: usize) {
    let theme = crate::theme::current();
    let style = if is_error {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.muted)
    };
    let body = if is_error {
        content.trim().to_string()
    } else {
        format_tool_result(content)
    };
    let prefix = "    \u{2192} ";
    let prefix_w = ui::cols_of(prefix);
    let avail = width.saturating_sub(prefix_w).max(1);
    for (i, row) in wrapped_rows(&body, avail).into_iter().enumerate() {
        if i == 0 {
            lines.push(Line::from(vec![
                Span::styled(prefix.to_string(), style),
                Span::styled(row, style),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(" ".repeat(prefix_w), style),
                Span::styled(row, style),
            ]));
        }
    }
}

fn speaker_header_line(name: &str) -> Line<'static> {
    let theme = crate::theme::current();
    Line::from(vec![Span::styled(
        name.to_string(),
        Style::default()
            .fg(theme.character)
            .add_modifier(Modifier::BOLD),
    )])
}

impl App {
    /// How thinking blocks are shown (`thinking_display` in
    /// `/formatting`): `hidden`, `collapsed` (the default) or `expanded`.
    fn thinking_mode(&self) -> &'static str {
        match self.runtime.config.power_user().thinking_display.as_str() {
            "hidden" => "hidden",
            "expanded" => "expanded",
            _ => "collapsed",
        }
    }

    /// How HTML/Markdown markup is shown in the chat (`markup_render` in
    /// `/formatting` Display). `Preset display: raw` also shows the model's
    /// text as-is, so it maps the default render mode to raw. Display only:
    /// the stored text is untouched and editing a message still shows the
    /// raw markup.
    fn markup_mode(&self) -> crate::markup::MarkupMode {
        let pu = self.runtime.config.power_user();
        if pu.preset_display == "raw" && pu.markup_render == crate::markup::MarkupMode::Render {
            crate::markup::MarkupMode::Raw
        } else {
            pu.markup_render
        }
    }

    /// How embedded images are shown (`image_render` in `/formatting`
    /// Display): `render`, `text` (`[Image]`) or `hide`.
    fn image_mode(&self) -> crate::markup::ImageRenderMode {
        self.runtime.config.power_user().image_render
    }

    /// Dimmed "thinking" lines for a reply's stored/streaming reasoning:
    /// a one-line `▸ thinking…` header when collapsed (the formatting
    /// default, or flipped by clicking the block), the header plus the
    /// wrapped thoughts when expanded, nothing when hidden.
    fn reasoning_lines(
        &self,
        render: &mut RenderState,
        idx: Option<usize>,
        reasoning: &str,
        width: usize,
    ) -> std::sync::Arc<[Line<'static>]> {
        let mode = self.thinking_mode();
        if mode == "hidden" || reasoning.trim().is_empty() {
            return std::sync::Arc::from(Vec::new());
        }
        let default_expanded = mode == "expanded";
        let expanded = match idx {
            Some(i) => default_expanded ^ render.is_toggled(i),
            None => default_expanded ^ render.pending_flipped(),
        };
        let markup = self.markup_mode();
        let mut key_h = DefaultHasher::new();
        reasoning.hash(&mut key_h);
        expanded.hash(&mut key_h);
        width.hash(&mut key_h);
        markup.as_str().hash(&mut key_h);
        let key = key_h.finish();
        if let Some(hit) = render.cached_reasoning(key) {
            return hit;
        }
        let theme = crate::theme::current();
        let style = Style::default().fg(theme.muted);
        let rule_style = Style::default().fg(theme.faint);
        let header = if expanded {
            "  \u{25be} thinking"
        } else {
            "  \u{25b8} thinking"
        };
        let mut out: Vec<Line<'static>> = vec![Line::from(Span::styled(header.to_string(), style))];
        if expanded {
            let rendered = crate::markup::render_plain(reasoning, markup);
            let reasoning = rendered.as_str();
            let w = width.saturating_sub(4).max(8);
            for para in reasoning.lines() {
                for row in ui::wrap_rows(if para.is_empty() { " " } else { para }, w) {
                    out.push(Line::from(vec![
                        Span::styled("  \u{2502} ", rule_style),
                        Span::styled(row, style),
                    ]));
                }
            }
        }
        // One quiet row between thinking and the actual reply. It is part of
        // the thinking block's click range, so clicking it folds/unfolds too.
        out.push(Line::from(""));
        let arc: std::sync::Arc<[Line<'static>]> = std::sync::Arc::from(out);
        render.cache_reasoning(key, arc.clone());
        arc
    }

    #[cfg(test)]
    pub fn build_lines(&mut self, width: usize) -> Vec<Line<'static>> {
        let mut render = std::mem::take(&mut self.ui.render);
        let (lines, map) = self.build_lines_with(&mut render, width);
        self.ui.render = render;
        self.ui.layout.line_map = map;
        lines.flatten()
    }

    /// The pure frame-building half of [`App::build_lines`]: reads the
    /// conversation, writes only the explicit render state, and returns
    /// the shared line segments with the message line map for the
    /// caller to apply. Segments are the cache's `Arc`s themselves:
    /// building a frame clones no lines at all.
    pub fn build_lines_with(
        &self,
        render: &mut RenderState,
        width: usize,
    ) -> (super::state::FrameLines, Vec<(usize, usize, usize)>) {
        render.begin_frame();
        render.sync_render_theme(crate::theme::current());
        let mut out = super::state::FrameLines::default();
        let mut map: Vec<(usize, usize, usize)> = Vec::new();
        let hide_last = self
            .runtime
            .jobs
            .pending()
            .map(|p| {
                p.replace_last
                    && !self
                        .chat_session
                        .chat
                        .messages()
                        .last()
                        .is_some_and(chat::is_tool_trace)
            })
            .unwrap_or(false);
        // While continuing, the last message is shown with the new text appended.
        let cont: Option<(String, String)> = self.runtime.jobs.pending().and_then(|p| {
            p.continue_from
                .clone()
                .map(|o| (o, p.shown_text().to_string()))
        });
        let editing_idx = self.chat_session.editing.as_ref().map(|e| e.idx);
        let count = self.chat_session.chat.messages().len();
        let mode = self.markup_mode();
        let image_mode = self.image_mode();
        // RP-preset display transforms run only on a cache miss below
        // (they need `&mut self` for the cache while the loop borrows the
        // messages); raw/strip modes show the stored text itself.
        let preset_display = mode == crate::markup::MarkupMode::Render
            && !self.chat_session.regex_engine.is_empty()
            && self.preset_display_native();
        let hide_tools = self.chat_session.tools.hide;
        let total_ns = self
            .chat_session
            .chat
            .messages()
            .iter()
            .filter(|m| {
                !chat::is_system(m)
                    && !(hide_tools
                        && (chat::is_tool_result(m)
                            || (chat::has_tool_calls(m) && chat::mes(m).trim().is_empty())))
            })
            .count();
        let mut ns_counter = 0usize;
        // Visible assistant prose in the current turn, and whether the last
        // visible turn ended on a tool result: the reply after a tool result
        // continues that same assistant turn without repeating the header.
        let mut assistant_prose_seen = false;
        let mut after_tool_result = false;
        for (idx, m) in self.chat_session.chat.messages().iter().enumerate() {
            if hide_last && idx + 1 == count {
                break;
            }
            if chat::is_system(m) {
                continue;
            }
            let is_user = chat::is_user(m);
            let is_tool_result = chat::is_tool_result(m);
            let has_tool_calls = chat::has_tool_calls(m);
            let empty_tool_call = has_tool_calls && chat::mes(m).trim().is_empty();
            if hide_tools && (is_tool_result || empty_tool_call) {
                if is_tool_result {
                    after_tool_result = true;
                }
                continue;
            }
            let continuation = !is_user && after_tool_result && assistant_prose_seen;
            if is_tool_result {
                after_tool_result = true;
            } else if has_tool_calls {
                if !chat::mes(m).trim().is_empty() {
                    assistant_prose_seen = true;
                }
                after_tool_result = false;
            } else if is_user {
                assistant_prose_seen = false;
                after_tool_result = false;
            } else {
                assistant_prose_seen = true;
                after_tool_result = false;
            }
            let show_tool_turn = !hide_tools && (is_tool_result || has_tool_calls);
            let next_is_tool = self
                .chat_session
                .chat
                .messages()
                .get(idx + 1)
                .is_some_and(|n| {
                    !chat::is_system(n) && (chat::is_tool_result(n) || chat::has_tool_calls(n))
                });
            let tool_trailing_blank = !next_is_tool;
            // Swipe metadata and controls belong only to the active (last)
            // reply; earlier replies keep their saved swipes but hide the
            // counter until they become last again (for example via /undo).
            let swipe = if is_user
                || chat::is_system(m)
                || is_tool_result
                || has_tool_calls
                || idx + 1 != count
            {
                None
            } else {
                chat::swipe_pos(m)
            };
            let continuing = idx + 1 == count && cont.is_some();
            let my_display = ns_counter;
            ns_counter += 1;
            let editing = editing_idx == Some(idx);
            let msg_mode = if editing {
                crate::markup::MarkupMode::Raw
            } else {
                mode
            };
            let start = out.len();
            let branch = if idx == 0 { chat::branch_pos(m) } else { None };
            // The separator under this message: the configured line
            // under every message (or a blank row when it is off).
            let sep = self.chat_session.msg_sep;
            let stored_reasoning = if is_user { None } else { chat::reasoning_of(m) };
            let stored_name = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let msg_name: &str = if stored_name.trim().is_empty() {
                if is_user {
                    self.runtime.config.user_name()
                } else {
                    &self.chat_session.character.name
                }
            } else {
                stored_name
            };
            // Every input that changes this message's drawn lines goes
            // into the key — above all the chat revision, so a repeat
            // frame (typing, scrolling, hovering, a streaming reply
            // below) reuses the lines without building the display
            // text, hashing it, or even scanning it for images. Image
            // messages key on the image-load generation instead of
            // bypassing the cache, so a finished picture shows at once.
            // The continued last message hashes its streamed chunk
            // (the one text that changes without a revision bump).
            let mut key_h = DefaultHasher::new();
            self.chat_session.chat.instance().hash(&mut key_h);
            self.chat_session.chat.revision().hash(&mut key_h);
            crate::inlineimg::generation().hash(&mut key_h);
            idx.hash(&mut key_h);
            width.hash(&mut key_h);
            msg_name.hash(&mut key_h);
            self.runtime.config.user_name().hash(&mut key_h);
            self.chat_session.character.name.hash(&mut key_h);
            is_user.hash(&mut key_h);
            is_tool_result.hash(&mut key_h);
            has_tool_calls.hash(&mut key_h);
            show_tool_turn.hash(&mut key_h);
            hide_tools.hash(&mut key_h);
            continuation.hash(&mut key_h);
            next_is_tool.hash(&mut key_h);
            swipe.hash(&mut key_h);
            branch.hash(&mut key_h);
            continuing.hash(&mut key_h);
            if continuing {
                if let Some((orig, chunk)) = &cont {
                    orig.hash(&mut key_h);
                    chunk.hash(&mut key_h);
                }
            }
            editing.hash(&mut key_h);
            sep.hash(&mut key_h);
            msg_mode.as_str().hash(&mut key_h);
            mode.as_str().hash(&mut key_h);
            image_mode.as_str().hash(&mut key_h);
            self.runtime.chat_img_res.hash(&mut key_h);
            self.thinking_mode().hash(&mut key_h);
            render.is_toggled(idx).hash(&mut key_h);
            self.runtime.revisions.preset_rev().hash(&mut key_h);
            preset_display.hash(&mut key_h);
            let cache_key = key_h.finish();
            if let Some(hit) = render.cached_message(cache_key) {
                if hit.reasoning_len > 0 {
                    let s = start + hit.header_len;
                    render.push_reasoning_range((idx, s, s + hit.reasoning_len));
                }
                for slot in hit.slots.iter() {
                    let mut slot = slot.clone();
                    slot.line += start;
                    render.push_image_slot(slot);
                }
                out.push(hit.lines.clone());
                map.push((idx, start, out.len()));
                continue;
            }
            // Tool calls and results are quiet transcript rows, not speaker
            // bubbles: muted `⚙ tool args` call lines and `→ result` lines,
            // grouped without blank rows inside one tool turn. Thinking is
            // rendered after the speaker header (or in the continuation body),
            // never above it.
            if show_tool_turn {
                let mut lines: Vec<Line<'static>> = Vec::new();
                let mut slots: Vec<crate::inlineimg::ImageSlot> = Vec::new();
                let mut header_len = 0usize;
                let mut reasoning_len = 0usize;
                if has_tool_calls {
                    let reasoning: std::sync::Arc<[Line<'static>]> = match stored_reasoning {
                        Some(r) => self.reasoning_lines(render, Some(idx), r, width),
                        None => std::sync::Arc::from(Vec::new()),
                    };
                    reasoning_len = reasoning.len();
                    let content = chat::mes(m);
                    if !content.trim().is_empty() {
                        let text = prompt::subst_display(
                            content,
                            self.runtime.config.user_name(),
                            &self.chat_session.character.name,
                        );
                        let (prose, prose_header, prose_slots) = if continuation {
                            ui::continuation_lines_with_image_mode(
                                &text,
                                width,
                                false,
                                sep,
                                msg_mode,
                                image_mode,
                                &reasoning,
                                self.runtime.chat_img_res,
                            )
                        } else {
                            ui::message_lines_with_image_mode(
                                false,
                                msg_name,
                                &text,
                                width,
                                swipe,
                                branch,
                                false,
                                false,
                                sep,
                                msg_mode,
                                image_mode,
                                &reasoning,
                                self.runtime.chat_img_res,
                            )
                        };
                        header_len = prose_header;
                        slots.extend(prose_slots);
                        lines.extend(prose);
                    } else if reasoning_len > 0 {
                        header_len = 1;
                        lines.push(speaker_header_line(msg_name));
                        lines.extend(reasoning.iter().cloned());
                    }
                    for call in chat::tool_calls(m) {
                        push_tool_call(&mut lines, &call, width);
                    }
                }
                if is_tool_result {
                    if let Some(r) = stored_reasoning {
                        let reasoning = self.reasoning_lines(render, Some(idx), r, width);
                        reasoning_len = reasoning.len();
                        lines.extend(reasoning.iter().cloned());
                    }
                    push_tool_result(&mut lines, chat::mes(m), chat::tool_error(m), width);
                }
                if tool_trailing_blank {
                    lines.push(Line::from(""));
                }
                let cached = std::sync::Arc::new(CachedMessage {
                    lines: std::sync::Arc::from(lines),
                    header_len,
                    reasoning_len,
                    slots: std::sync::Arc::from(slots),
                });
                render.cache_message(cache_key, cached.clone());
                if reasoning_len > 0 {
                    let s = start + header_len;
                    render.push_reasoning_range((idx, s, s + reasoning_len));
                }
                for mut slot in cached.slots.iter().cloned() {
                    slot.line += start;
                    render.push_image_slot(slot);
                }
                out.push(cached.lines.clone());
                map.push((idx, start, out.len()));
                continue;
            }
            // Cache miss: build the display text now. {{user}} /
            // {{char}} / <USER> are shown as the names (the stored text
            // is left alone, so editing still shows what was written).
            // The message being edited always shows its raw stored
            // markup, even when the chat renders or strips markup.
            let base_text: String = if editing {
                prompt::subst_display(
                    chat::mes(m),
                    self.runtime.config.user_name(),
                    &self.chat_session.character.name,
                )
            } else if continuing {
                match &cont {
                    Some((orig, chunk)) => {
                        let raw = prose::close_for_display(&chat::join_continuation(orig, chunk));
                        if preset_display {
                            let depth = total_ns.saturating_sub(1 + my_display);
                            self.preset_display_text(render, idx, &raw, is_user, depth)
                        } else {
                            prompt::subst_display(
                                &raw,
                                self.runtime.config.user_name(),
                                &self.chat_session.character.name,
                            )
                        }
                    }
                    None => prompt::subst_display(
                        chat::mes(m),
                        self.runtime.config.user_name(),
                        &self.chat_session.character.name,
                    ),
                }
            } else if preset_display {
                let depth = total_ns.saturating_sub(1 + my_display);
                self.preset_display_text(render, idx, chat::mes(m), is_user, depth)
            } else {
                prompt::subst_display(
                    chat::mes(m),
                    self.runtime.config.user_name(),
                    &self.chat_session.character.name,
                )
            };
            let text = crate::attachment::with_display_attachments(m, &base_text);
            let reasoning: std::sync::Arc<[Line<'static>]> = match stored_reasoning {
                Some(r) => self.reasoning_lines(render, Some(idx), r, width),
                None => std::sync::Arc::from(Vec::new()),
            };
            let reasoning_len = reasoning.len();
            let (mlines, header_len, slots) = if continuation {
                ui::continuation_lines_with_image_mode(
                    &text,
                    width,
                    continuing,
                    sep,
                    msg_mode,
                    image_mode,
                    &reasoning,
                    self.runtime.chat_img_res,
                )
            } else {
                ui::message_lines_with_image_mode(
                    is_user,
                    msg_name,
                    &text,
                    width,
                    swipe,
                    branch,
                    continuing,
                    editing,
                    sep,
                    msg_mode,
                    image_mode,
                    &reasoning,
                    self.runtime.chat_img_res,
                )
            };
            let cached = std::sync::Arc::new(CachedMessage {
                lines: std::sync::Arc::from(mlines),
                header_len,
                reasoning_len,
                slots: std::sync::Arc::from(slots),
            });
            render.cache_message(cache_key, cached.clone());
            if reasoning_len > 0 {
                let s = start + header_len;
                render.push_reasoning_range((idx, s, s + reasoning_len));
            }
            for slot in cached.slots.iter() {
                let mut slot = slot.clone();
                slot.line += start;
                render.push_image_slot(slot);
            }
            out.push(cached.lines.clone());
            map.push((idx, start, out.len()));
        }
        let mut last_in_map = true;
        // A summary is not shown while it is written: it appears whole, as the
        // summary branch, when it is finished (the status row says it is working).
        // An impersonation is not shown here either: it streams into the
        // input box instead (see `sync_impersonate_box`).
        if let Some(p) = self
            .runtime
            .jobs
            .pending()
            .filter(|p| !p.summary && !p.impersonate)
        {
            if p.continue_from.is_none() {
                last_in_map = false;
                let base = out.len();
                // Throttle the re-parse (~10 Hz on long replies): parsing
                // the whole revealed text every frame made a long reply
                // cost grow quadratically. Short replies parse per frame
                // (cheap, and always exact); a long reply reuses its last
                // parse for up to 100 ms while its shown text only grows.
                let job_id = self.runtime.jobs.id();
                let flipped = render.pending_flipped();
                let shown = p.shown_text();
                let reuse = render.pending_cache().is_some_and(|c| {
                    c.job_id == job_id
                        && c.width == width
                        && c.mode == mode
                        && c.image_mode == image_mode
                        && c.flipped == flipped
                        && shown.starts_with(&c.shown_prefix)
                        && c.at.elapsed() < super::state::PENDING_PARSE_THROTTLE
                });
                if reuse {
                    let (lines, slots, header_len, mid_len, refresh_at) = {
                        let c = render.pending_cache().expect("checked above");
                        // The shown text grew while the cached parse was still
                        // fresh: the lines just pushed are slightly behind, so
                        // schedule a frame when the throttle allows the re-parse
                        // (a paused stream sends no other event to wake for it).
                        let refresh_at = (shown != c.shown_prefix.as_str())
                            .then(|| c.at + super::state::PENDING_PARSE_THROTTLE);
                        (
                            c.lines.clone(),
                            c.slots.clone(),
                            c.header_len,
                            c.mid_len,
                            refresh_at,
                        )
                    };
                    if let Some(at) = refresh_at {
                        render.schedule_pending_refresh(at);
                    }
                    if mid_len > 0 {
                        render.set_pending_range((base + header_len, base + header_len + mid_len));
                    }
                    for slot in slots.iter() {
                        let mut slot = slot.clone();
                        slot.line += base;
                        render.push_image_slot(slot);
                    }
                    out.push(lines);
                } else {
                    // Only the revealed part is drawn; `p.text` holds the rest
                    // (and is what gets saved when the reply finishes).
                    let shown = prose::close_for_display(p.shown_text());
                    let raw_text: String = if p.shown_text().is_empty() {
                        "\u{2026}".to_string()
                    } else {
                        shown
                    };
                    // Same display-only mode as saved messages; what will be
                    // saved is still `p.text`, markup and all.
                    let text = raw_text.as_str();
                    let mid = self.reasoning_lines(render, None, &p.reasoning, width);
                    let mid_len = mid.len();
                    let (mlines, header_len, image_slots) = ui::message_lines_with_image_mode(
                        false,
                        &self.chat_session.character.name,
                        text,
                        width,
                        None,
                        None,
                        true,
                        false,
                        // Its trailing separator row is popped below, like
                        // every last message's: no end separator under a
                        // streaming reply (it would vanish when the reply
                        // lands as the last message).
                        self.chat_session.msg_sep,
                        mode,
                        image_mode,
                        &mid,
                        self.runtime.chat_img_res,
                    );
                    if mid_len > 0 {
                        let s = base + header_len;
                        render.set_pending_range((s, s + mid_len));
                    }
                    for slot in image_slots.iter() {
                        let mut slot = slot.clone();
                        slot.line += base;
                        render.push_image_slot(slot);
                    }
                    let lines: std::sync::Arc<[Line<'static>]> = std::sync::Arc::from(mlines);
                    if p.shown_text().len() >= 2048 {
                        render.store_pending_cache(super::state::PendingCache {
                            job_id,
                            width,
                            mode,
                            image_mode,
                            flipped,
                            shown_prefix: p.shown_text().to_string(),
                            at: std::time::Instant::now(),
                            header_len,
                            mid_len,
                            lines: lines.clone(),
                            slots: std::sync::Arc::from(image_slots),
                        });
                    }
                    out.push(lines);
                }
            }
        }
        // No separator line under the very last message: pop the trailing
        // row unconditionally (a streaming reply's included), and only
        // adjust the map when that row belonged to a saved message.
        if out.pop_trailing() && last_in_map {
            if let Some(l) = map.last_mut() {
                l.2 = l.2.saturating_sub(1);
            }
        }
        (out, map)
    }

    /// `(current, total, next_generates)` of the last reply, or `None` when it
    /// cannot be swiped right now.
    pub fn swipe_bar_info(&self) -> Option<(usize, usize, bool)> {
        if self.is_generating() || self.is_editing() {
            return None;
        }
        let m = self.chat_session.chat.messages().last()?;
        if chat::is_user(m)
            || chat::is_system(m)
            || chat::is_tool_result(m)
            || chat::has_tool_calls(m)
        {
            return None;
        }
        let (cur, total) = chat::swipe_pos(m).unwrap_or((0, 1));
        let len = self.chat_session.chat.messages().len();
        let can_generate = len >= 2 || chat::is_generated(m);
        if total > 1 || can_generate {
            Some((cur, total, cur + 1 >= total && can_generate))
        } else {
            None
        }
    }

    /// The pointer position for this frame's button hover checks.
    pub fn hover_pos(&self) -> Option<ratatui::layout::Position> {
        self.ui
            .pointer
            .hover()
            .map(|(col, row)| ratatui::layout::Position::new(col, row))
    }

    /// Draw one frame and apply its measured layout to this screen. The
    /// renderer itself only sees `&self` and its explicit render state.
    pub fn draw_frame(&mut self, f: &mut ratatui::Frame) -> crate::ui::FrameLayout {
        self.prepare_draw();
        let mut render = std::mem::take(&mut self.ui.render);
        let theme = self.ui.theme;
        let frame = crate::theme::scoped(theme, || ui::draw(f, self, &mut render));
        self.ui.render = render;
        self.apply_frame(&frame);
        // Inline image requests were discovered while drawing: start their
        // background loads now (the completion sends `InlineImageReady`).
        self.pump_inline_images();
        frame
    }

    /// Drain image loads queued by the markup renderer. Local and data-URI
    /// images decode on the Parse lane; remote URLs fetch with the shared
    /// HTTP client. Without an inbox (tests) local loads run inline.
    fn pump_inline_images(&mut self) {
        let requests = crate::inlineimg::take_requests();
        if requests.is_empty() {
            return;
        }
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            for req in requests {
                let key = req.key.clone();
                let res = crate::inlineimg::load_request_sync(req);
                crate::inlineimg::complete(&key, res);
            }
            return;
        };
        for req in requests {
            let key = req.key.clone();
            let inbox = inbox.clone();
            let services = self.runtime.services.clone();
            let worker_services = services.clone();
            services.spawn_service(async move {
                let res = crate::inlineimg::load_request(&worker_services.http, req).await;
                crate::inlineimg::complete(&key, res);
                let _ = inbox.send(crate::services::UiMsg::InlineImageReady).await;
            });
        }
    }

    /// Apply the measurements and view adjustments returned by one draw pass.
    pub fn apply_frame(&mut self, frame: &crate::ui::FrameLayout) {
        self.chat_session.scroll = frame.scroll;
        if frame.reveal_consumed {
            self.ui.reveal = None;
        }
        self.ui.layout = frame.layout.clone();
        if let Some(ask) = self.chat_session.pending_ask.as_mut() {
            ask.rows = frame.ask.rows.clone();
        }
        use crate::ui::ModalRender;
        match &frame.modal {
            ModalRender::None => {}
            ModalRender::Card(r) => {
                if let Some(m) = self.ui.windows.card_modal_mut() {
                    m.text_w = r.text_w;
                    m.view_w = r.view_w;
                    m.hscroll = r.hscroll;
                    m.text_x = r.text_x;
                    m.view_h = r.view_h;
                    m.scroll = r.scroll;
                    m.cursor_xy = r.cursor_xy;
                    m.cancel_btn = r.cancel_btn;
                    m.save_btn = r.save_btn;
                    m.hits = r.hits.clone();
                }
            }
            ModalRender::Picker(r) => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    p.window = r.window;
                    p.rows = r.rows;
                    p.page = r.page;
                    p.sel = r.sel;
                    p.first = r.first;
                }
            }
            ModalRender::Prompt(r) => {
                if let Some(v) = self.ui.windows.prompt_view_mut() {
                    v.wrapped = r.wrapped.clone();
                    v.wrapped_w = r.wrapped_w;
                    v.page = r.page;
                    v.scroll = r.scroll;
                }
            }
            ModalRender::PosEdit(r) => {
                if let Some(e) = self.ui.windows.pos_edit_mut() {
                    e.window = r.window;
                    e.rows_area = r.rows_area;
                }
            }
            ModalRender::Search(r) => {
                if let Some(s) = self.ui.windows.search_mut() {
                    s.rows = r.rows;
                    s.first = r.first;
                    s.page = r.page;
                    s.sel = r.sel;
                    s.query_area = r.query_area;
                }
            }
            ModalRender::ImportAsk(r) => {
                if let Some(a) = self.ui.windows.import_ask_mut() {
                    a.window = r.window;
                    a.import_area = r.yes_area;
                    a.cancel_area = r.no_area;
                }
            }
            ModalRender::LoreAsk(r) => {
                if let Some(a) = self.ui.windows.lore_ask_mut() {
                    a.window = r.window;
                    a.yes_area = r.yes_area;
                    a.no_area = r.no_area;
                }
            }
            ModalRender::GreetAsk(r) => {
                if let Some(a) = self.ui.windows.greet_ask_mut() {
                    a.window = r.window;
                    a.yes_area = r.yes_area;
                    a.no_area = r.no_area;
                }
            }
            ModalRender::GreetEdit(r) => {
                if let Some(g) = self.ui.windows.greet_edit_mut() {
                    g.window = r.window;
                    g.save_area = r.save_area;
                    g.cancel_area = r.cancel_area;
                    g.scroll = r.scroll;
                    g.hscroll = r.hscroll;
                    g.text_w = r.text_w;
                }
            }
            ModalRender::Image(r) => {
                if let (Some(want), Some(m)) = (r.want, self.ui.windows.image_modal_mut()) {
                    m.want = Some(want);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::App;
    use super::super::Pending;
    use crate::character::Character;
    use crate::chat::ChatState;
    use std::time::{Duration, Instant};

    fn text(lines: &[ratatui::text::Line<'static>]) -> String {
        lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn reused_streaming_parse_schedules_a_redraw() {
        let chat = ChatState::new_empty("A.png", "Al", "A01");
        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat);
        let long = "a long streamed line of prose\n".repeat(100);
        assert!(long.len() >= 2048);
        a.runtime.jobs.set_pending(Pending::streamed(&long));
        a.build_lines(80);
        assert!(
            a.ui.render.next_redraw_at().is_none(),
            "a fresh parse needs no scheduled redraw"
        );

        let marker = "UNIQUE_TAIL_MARKER";
        let p = a.runtime.jobs.pending_mut().unwrap();
        p.push_chunk(marker, 0);
        p.reveal(0, Instant::now());
        let stale = a.build_lines(80);
        assert!(
            !text(&stale).contains(marker),
            "the throttled frame still reuses the old parse"
        );
        let at =
            a.ui.render
                .next_redraw_at()
                .expect("a reused parse schedules a redraw");
        let now = Instant::now();
        assert!(at >= now && at <= now + Duration::from_millis(100));

        let wait = at.saturating_duration_since(Instant::now()) + Duration::from_millis(2);
        std::thread::sleep(wait);
        let fresh = a.build_lines(80);
        assert!(
            text(&fresh).contains(marker),
            "the scheduled redraw parses the new tokens"
        );
        assert!(a.ui.render.next_redraw_at().is_none());
    }

    #[test]
    fn tool_turns_render_as_compact_muted_call_and_result_rows() {
        let mut chat = ChatState::new_empty("A.png", "Al", "A01");
        chat.push_message(crate::chat::user_message("Bob", "Roll for me"));
        let calls = vec![crate::tools::ToolCall::new(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1"}"#,
        )];
        chat.push_message(crate::chat::assistant_tool_call_message(
            "Al", "", &calls, "m", "t0", "t1",
        ));
        chat.push_message(crate::chat::tool_result_message(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1","rolls":[3,4],"total":8}"#,
            false,
        ));
        chat.push_message(crate::chat::assistant_message(
            "Al", "It is 8.", "m", "t", "t",
        ));
        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat);
        let rendered = a.build_lines(80);
        let out = rendered
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            out.contains("  \u{2699} roll_dice  {\"formula\":\"2d6+1\"}"),
            "{out}"
        );
        assert!(
            out.contains("    \u{2192} {\"formula\": \"2d6+1\", \"rolls\": [3, 4], \"total\": 8}"),
            "{out}"
        );
        // The call and its result sit together, with no blank row between.
        assert!(
            out.contains("{\"formula\":\"2d6+1\"}\n    \u{2192}"),
            "call and result are adjacent: {out}"
        );
        let theme = crate::theme::current();
        for line in rendered.iter() {
            let r: String = line.spans.iter().map(|s| s.content.to_string()).collect();
            if r.starts_with("  \u{2699}") || r.starts_with("    \u{2192}") {
                assert!(
                    line.spans.iter().all(|s| s.style.fg == Some(theme.muted)),
                    "tool row should be muted: {r:?}"
                );
            }
        }
        // A tool error stays readable in the error colour.
        a.chat_session
            .chat
            .push_message(crate::chat::tool_result_message(
                "call_2",
                crate::tools::ROLL_DICE,
                "error: bad formula",
                true,
            ));
        let rendered = a.build_lines(80);
        assert!(rendered.iter().any(|line| {
            let r: String = line.spans.iter().map(|s| s.content.to_string()).collect();
            r.starts_with("    \u{2192} error: bad formula")
                && line.spans.iter().all(|s| s.style.fg == Some(theme.error))
        }));
    }

    #[test]
    fn hiding_tools_removes_tool_rows_but_keeps_the_chat_and_replies() {
        let mut chat = ChatState::new_empty("A.png", "Al", "A01");
        chat.push_message(crate::chat::user_message("Bob", "Roll for me"));
        let calls = vec![crate::tools::ToolCall::new(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1"}"#,
        )];
        chat.push_message(crate::chat::assistant_tool_call_message(
            "Al", "", &calls, "m", "t0", "t1",
        ));
        chat.push_message(crate::chat::tool_result_message(
            "call_1",
            crate::tools::ROLL_DICE,
            r#"{"formula":"2d6+1","rolls":[3,4],"total":8}"#,
            false,
        ));
        chat.push_message(crate::chat::assistant_message(
            "Al", "It is 8.", "m", "t", "t",
        ));
        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat);
        a.chat_session.tools.hide = true;
        let rendered = a.build_lines(80);
        let out = rendered
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!out.contains("\u{2699}"), "tool call hidden: {out}");
        assert!(!out.contains("\u{2192}"), "tool result hidden: {out}");
        assert!(out.contains("Roll for me"), "{out}");
        assert!(out.contains("It is 8."), "{out}");
        assert_eq!(
            a.chat_session.chat.messages().len(),
            4,
            "internals untouched"
        );
        assert!(crate::chat::has_tool_calls(
            &a.chat_session.chat.messages()[1]
        ));
        assert!(crate::chat::is_tool_result(
            &a.chat_session.chat.messages()[2]
        ));

        // An assistant message with prose alongside a tool call keeps its
        // prose visible while the tool call itself is hidden.
        a.chat_session
            .chat
            .push_message(crate::chat::assistant_tool_call_message(
                "Al",
                "Let me check that.",
                &calls,
                "m",
                "t0",
                "t1",
            ));
        let out = a
            .build_lines(80)
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(out.contains("Let me check that."), "{out}");
        assert!(!out.contains("\u{2699}"), "{out}");
    }

    #[test]
    fn a_reply_after_a_tool_result_continues_the_same_assistant_turn() {
        let mut chat = ChatState::new_empty("A.png", "Al", "A01");
        chat.push_message(crate::chat::user_message("Bob", "Guess what I picked."));
        let calls = vec![crate::tools::ToolCall::new(
            "call_1",
            crate::tools::RANDOM_CHOICE,
            r#"{"options":["snack","coffee"]}"#,
        )];
        chat.push_message(crate::chat::assistant_tool_call_message(
            "Al",
            "Alright, got it. Guess away.",
            &calls,
            "m",
            "t0",
            "t1",
        ));
        chat.push_message(crate::chat::tool_result_message(
            "call_1",
            crate::tools::RANDOM_CHOICE,
            r#"{"choices":["coffee"]}"#,
            false,
        ));
        chat.push_message(crate::chat::assistant_message(
            "Al",
            "Come on, one guess.",
            "m",
            "t",
            "t",
        ));
        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat);
        let rendered = a.build_lines(80);
        let joined: Vec<String> = rendered
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        let out = joined.join("\n");
        assert_eq!(
            joined.iter().filter(|l| l.as_str() == "Al").count(),
            1,
            "only one speaker header for the tool-continued turn:\n{out}"
        );
        assert!(out.contains("Alright, got it. Guess away."), "{out}");
        assert!(out.contains("\u{2699} random_choice"), "{out}");
        assert!(out.contains("Come on, one guess."), "{out}");

        // With tools hidden the prose still reads as one uninterrupted turn.
        a.chat_session.tools.hide = true;
        let rendered = a.build_lines(80);
        let joined: Vec<String> = rendered
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        let out = joined.join("\n");
        assert_eq!(joined.iter().filter(|l| l.as_str() == "Al").count(), 1);
        assert!(!out.contains("\u{2699}"), "{out}");
        assert!(out.contains("Alright, got it. Guess away."), "{out}");
        assert!(out.contains("Come on, one guess."), "{out}");
    }

    #[test]
    fn tool_call_thinking_stays_under_the_assistant_header_not_the_user() {
        let mut chat = ChatState::new_empty("A.png", "Al", "A01");
        chat.push_message(crate::chat::user_message("Bob", "Pick one."));
        let calls = vec![crate::tools::ToolCall::new(
            "call_1",
            crate::tools::RANDOM_CHOICE,
            r#"{"options":["Pencil","Window"]}"#,
        )];
        let mut first = crate::chat::assistant_tool_call_message(
            "Al",
            "Al blinks at the bet.",
            &calls,
            "m",
            "t0",
            "t1",
        );
        crate::chat::set_reasoning(&mut first, Some("first thought"));
        chat.push_message(first);
        chat.push_message(crate::chat::tool_result_message(
            "call_1",
            crate::tools::RANDOM_CHOICE,
            r#"{"choices":["Pencil"]}"#,
            false,
        ));
        let mut second = crate::chat::assistant_message("Al", "Al fans the slips.", "m", "t", "t");
        crate::chat::set_reasoning(&mut second, Some("second thought"));
        chat.push_message(second);

        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat);
        let rendered = a.build_lines(80);
        let rows: Vec<String> = rendered
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        let header = rows.iter().position(|r| r == "Al").expect("speaker header");
        let first_body = rows
            .iter()
            .position(|r| r.contains("Al blinks at the bet."))
            .unwrap();
        let thinking: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.contains("thinking"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(thinking.len(), 2, "both thinking blocks render: {rows:?}");
        assert!(
            header < thinking[0] && thinking[0] < first_body,
            "first thought sits after the speaker header and before the prose: {rows:?}"
        );
        let result = rows
            .iter()
            .position(|r| r.contains("\u{2192}"))
            .expect("tool result row");
        let second_body = rows
            .iter()
            .position(|r| r.contains("Al fans the slips."))
            .unwrap();
        assert!(
            first_body < result && result < thinking[1] && thinking[1] < second_body,
            "second thought and prose follow the tool result: {rows:?}"
        );
        assert_eq!(
            rows.iter().filter(|r| r.as_str() == "Al").count(),
            1,
            "one speaker header for the whole tool turn: {rows:?}"
        );
    }
}
