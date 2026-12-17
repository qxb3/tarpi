//! Turning the chat into the lines the UI draws.

use super::App;
use super::Line;
use super::RenderState;
use super::chat;
use super::prompt;
use super::prose;
use super::state::CachedMessage;
use super::ui;
use ratatui::style::Style;
use ratatui::text::Span;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Does `text` contain Markdown/HTML image syntax? Messages with pictures
/// bypass the render cache so an image that finishes loading is shown at once.
fn has_image_syntax(text: &str) -> bool {
    text.contains("![")
        || text
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"<img"))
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

    /// Dimmed "thinking" lines for a reply's stored/streaming reasoning:
    /// a one-line `▸ thinking…` header when collapsed (the formatting
    /// default, or flipped by clicking the block), the header plus the
    /// wrapped thoughts when expanded, nothing when hidden. Only under a
    /// preset that shows thoughts (the storage gate, see `show_reasoning`).
    fn reasoning_lines(
        &self,
        render: &mut RenderState,
        idx: Option<usize>,
        reasoning: &str,
        width: usize,
    ) -> Vec<Line<'static>> {
        let mode = self.thinking_mode();
        // The built-in `none` preset is the classic prompt, not a
        // thoughts veto: provider reasoning shows per thinking-display.
        let preset_shows = match &self.chat_session.preset {
            Some(p) if p.id != crate::preset::NONE_ID => p.show_thoughts,
            _ => true,
        };
        if mode == "hidden" || !preset_shows || reasoning.trim().is_empty() {
            return Vec::new();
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
            return hit.clone();
        }
        let theme = crate::theme::current();
        let style = Style::default().fg(theme.muted);
        let rule_style = Style::default().fg(theme.faint);
        let header = if expanded { "  \u{25be} thinking" } else { "  \u{25b8} thinking" };
        let mut out: Vec<Line<'static>> =
            vec![Line::from(Span::styled(header.to_string(), style))];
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
        render.cache_reasoning(key, out.clone());
        out
    }

    #[cfg(test)]
    pub fn build_lines(&mut self, width: usize) -> Vec<Line<'static>> {
        let mut render = std::mem::take(&mut self.ui.render);
        let (lines, map) = self.build_lines_with(&mut render, width);
        self.ui.render = render;
        self.ui.layout.line_map = map;
        lines
    }

    /// The pure frame-building half of [`App::build_lines`]: reads the
    /// conversation, writes only the explicit render state, and returns the
    /// lines with the message line map for the caller to apply.
    pub fn build_lines_with(
        &self,
        render: &mut RenderState,
        width: usize,
    ) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
        render.begin_frame();
        render.sync_render_theme(crate::theme::current());
        let mut out: Vec<Line<'static>> = Vec::new();
        let mut map: Vec<(usize, usize, usize)> = Vec::new();
        let hide_last = self
            .runtime.jobs.pending()
            .map(|p| p.replace_last)
            .unwrap_or(false);
        // While continuing, the last message is shown with the new text appended.
        let cont: Option<(String, String)> = self
            .runtime.jobs.pending()
            .and_then(|p| p.continue_from.clone().map(|o| (o, p.shown_text().to_string())));
        let editing_idx = self.chat_session.editing.as_ref().map(|e| e.idx);
        let count = self.chat_session.chat.messages().len();
        // RP-preset display transforms, precomputed (they need `&mut self`
        // for the cache while the loop below borrows the messages). Empty
        // unless a preset with display scripts is active and markup is
        // being rendered: raw/strip modes show the stored text itself, and
        // rendered transforms are parsed by the same HTML/Markdown renderer.
        let mode = self.markup_mode();
        let display_texts: Vec<String> =
            if mode != crate::markup::MarkupMode::Render
                || self.chat_session.regex_engine.is_empty()
                || !self.preset_display_native()
            {
                Vec::new()
            } else {
                let total_ns = self
                    .chat_session.chat.messages()
                    .iter()
                    .filter(|m| !chat::is_system(m))
                    .count();
                // Collect first, transform second: the transform needs
                // `&mut self` (the cache) while the messages are borrowed.
                let mut jobs: Vec<(usize, String, bool, usize)> = Vec::new();
                let mut counter = 0usize;
                for (idx, m) in self.chat_session.chat.messages().iter().enumerate() {
                    if chat::is_system(m) {
                        continue;
                    }
                    let depth = total_ns.saturating_sub(1 + counter);
                    counter += 1;
                    let continuing = idx + 1 == count && cont.is_some();
                    let raw = match &cont {
                        Some((orig, chunk)) if continuing => {
                            prose::close_for_display(&chat::join_continuation(orig, chunk))
                        }
                        _ => chat::mes(m).to_string(),
                    };
                    jobs.push((idx, raw, chat::is_user(m), depth));
                }
                jobs.iter()
                    .map(|(idx, raw, is_user, depth)| {
                        self.preset_display_text(render, *idx, raw, *is_user, *depth)
                    })
                    .collect()
            };
        let mut ns_counter = 0usize;
        for (idx, m) in self.chat_session.chat.messages().iter().enumerate() {
            if hide_last && idx + 1 == count {
                break;
            }
            if chat::is_system(m) {
                continue;
            }
            let is_user = chat::is_user(m);
            // Swipe metadata is only useful on the active (last) reply.
            let swipe = if is_user || idx + 1 != count {
                None
            } else {
                chat::swipe_pos(m)
            };
            let continuing = idx + 1 == count && cont.is_some();
            let my_display = ns_counter;
            ns_counter += 1;
            let editing = editing_idx == Some(idx);
            // {{user}} / {{char}} / <USER> are shown as the names (the stored
            // text is left alone, so editing still shows what was written).
            // The message being edited always shows its raw stored markup,
            // even when the chat renders or strips markup for reading.
            let text: String = if editing {
                prompt::subst_display(
                    chat::mes(m),
                    self.runtime.config.user_name(),
                    &self.chat_session.character.name,
                )
            } else if let Some(hit) = display_texts.get(my_display) {
                hit.clone()
            } else {
                match &cont {
                    Some((orig, chunk)) if continuing => prompt::subst_display(
                        &prose::close_for_display(&chat::join_continuation(orig, chunk)),
                        self.runtime.config.user_name(),
                        &self.chat_session.character.name,
                    ),
                    _ => prompt::subst_display(
                        chat::mes(m),
                        self.runtime.config.user_name(),
                        &self.chat_session.character.name,
                    ),
                }
            };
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
            let stored_name = chat::name(m);
            let msg_name: String = {
                let n = stored_name.clone();
                if n.trim().is_empty() {
                    if is_user {
                        self.runtime.config.user_name().to_string()
                    } else {
                        self.chat_session.character.name.clone()
                    }
                } else {
                    n
                }
            };
            let markup = self.markup_mode();
            let preset_shows = match &self.chat_session.preset {
                Some(p) if p.id != crate::preset::NONE_ID => p.show_thoughts,
                _ => true,
            };
            // Every input that changes this message's drawn lines goes into
            // the key; a repeat frame (typing, scrolling, hovering, a
            // streaming reply below) reuses the lines instead of parsing the
            // whole chat's Markup again.
            let mut key_h = DefaultHasher::new();
            idx.hash(&mut key_h);
            width.hash(&mut key_h);
            text.hash(&mut key_h);
            msg_name.hash(&mut key_h);
            is_user.hash(&mut key_h);
            swipe.hash(&mut key_h);
            branch.hash(&mut key_h);
            continuing.hash(&mut key_h);
            editing.hash(&mut key_h);
            sep.hash(&mut key_h);
            msg_mode.as_str().hash(&mut key_h);
            markup.as_str().hash(&mut key_h);
            stored_reasoning.hash(&mut key_h);
            self.thinking_mode().hash(&mut key_h);
            preset_shows.hash(&mut key_h);
            render.is_toggled(idx).hash(&mut key_h);
            let cache_key = key_h.finish();
            let cacheable = !has_image_syntax(&text);
            let build = |render: &mut RenderState| {
                let reasoning: Vec<Line<'static>> = match stored_reasoning {
                    Some(r) => self.reasoning_lines(render, Some(idx), r, width),
                    None => Vec::new(),
                };
                let reasoning_len = reasoning.len();
                let (mlines, header_len, slots) = ui::message_lines_with_images(
                    is_user,
                    &msg_name,
                    &text,
                    width,
                    swipe,
                    branch,
                    continuing,
                    editing,
                    sep,
                    msg_mode,
                    &[],
                    &reasoning,
                );
                (mlines, header_len, reasoning_len, slots)
            };
            let (mlines, header_len, reasoning_len, mut image_slots) = if cacheable {
                if let Some(hit) = render.cached_message(cache_key) {
                    (
                        hit.lines.clone(),
                        hit.header_len,
                        hit.reasoning_len,
                        hit.slots.clone(),
                    )
                } else {
                    let built = build(render);
                    render.cache_message(
                        cache_key,
                        CachedMessage {
                            lines: built.0.clone(),
                            header_len: built.1,
                            reasoning_len: built.2,
                            slots: built.3.clone(),
                        },
                    );
                    built
                }
            } else {
                build(render)
            };
            if reasoning_len > 0 {
                let s = start + header_len;
                render.push_reasoning_range((idx, s, s + reasoning_len));
            }
            for slot in &mut image_slots {
                slot.line += start;
                render.push_image_slot(slot.clone());
            }
            out.extend(mlines);
            map.push((idx, start, out.len()));
        }
        let mut last_in_map = true;
        // A summary is not shown while it is written: it appears whole, as the
        // summary branch, when it is finished (the status row says it is working).
        // An impersonation is not shown here either: it streams into the
        // input box instead (see `sync_impersonate_box`).
        if let Some(p) = self
            .runtime.jobs.pending()
            .filter(|p| !p.summary && !p.impersonate)
        {
            if p.continue_from.is_none() {
                last_in_map = false;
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
                let pending_reasoning = p.reasoning.clone();
                let mid = self.reasoning_lines(render, None, &pending_reasoning, width);
                let base = out.len();
                let (mlines, header_len, mut image_slots) = ui::message_lines_with_images(
                    false,
                    &self.chat_session.character.name.clone(),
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
                    &[],
                    &mid,
                );
                if !mid.is_empty() {
                    let s = base + header_len;
                    render.set_pending_range((s, s + mid.len()));
                }
                for slot in &mut image_slots {
                    slot.line += base;
                    render.push_image_slot(slot.clone());
                }
                out.extend(mlines);
            }
        }
        // No separator line under the very last message: pop the trailing
        // row unconditionally (a streaming reply's included), and only
        // adjust the map when that row belonged to a saved message.
        if out.pop().is_some() && last_in_map {
            if let Some(l) = map.last_mut() {
                l.2 = l.2.saturating_sub(1);
            }
        }
        (out, map)
    }

    /// `(current, total, next_generates)` of the last reply, or `None` when it
    /// cannot be swiped right now.
    pub fn swipe_bar_info(&self) -> Option<(usize, usize, bool)> {
        if self.is_generating() || self.is_editing() || self.chat_session.chat.is_one_shot() {
            return None;
        }
        let m = self.chat_session.chat.messages().last()?;
        if chat::is_user(m) || chat::is_system(m) {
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
                let _ = inbox
                    .send(crate::services::UiMsg::InlineImageReady)
                    .await;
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
        use crate::ui::ModalRender;
        match &frame.modal {
            ModalRender::None => {}
            ModalRender::Card(r) => {
                if let Some(m) = self.ui.windows.card_modal_mut() {
                    m.text_w = r.text_w;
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
