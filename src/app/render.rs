//! Turning the chat into the lines the UI draws.

use super::*;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

impl App {
    /// How thinking blocks are shown (`thinking_display` in
    /// `/formatting`): `hidden`, `collapsed` (the default) or `expanded`.
    fn thinking_mode(&self) -> &'static str {
        let null = Value::Null;
        let pu = self.settings.get("power_user").unwrap_or(&null);
        match crate::jv::jstr(pu, "thinking_display").as_str() {
            "hidden" => "hidden",
            "expanded" => "expanded",
            _ => "collapsed",
        }
    }

    /// Dimmed "thinking" lines for a reply's stored/streaming reasoning:
    /// a one-line `▸ thinking…` header when collapsed (the formatting
    /// default, or flipped by clicking the block), the header plus the
    /// wrapped thoughts when expanded, nothing when hidden. Only under a
    /// preset that shows thoughts (the storage gate, see `show_reasoning`).
    fn reasoning_lines(
        &self,
        idx: Option<usize>,
        reasoning: &str,
        width: usize,
    ) -> Vec<Line<'static>> {
        let mode = self.thinking_mode();
        let preset_shows = self
            .preset
            .as_ref()
            .map(|p| p.show_thoughts)
            .unwrap_or(false);
        if mode == "hidden" || !preset_shows || reasoning.trim().is_empty() {
            return Vec::new();
        }
        let default_expanded = mode == "expanded";
        let expanded = match idx {
            Some(i) => default_expanded ^ self.thinking_toggled.contains(&i),
            None => default_expanded ^ self.pending_thinking_flipped,
        };
        let theme = crate::theme::current();
        let style = Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::DIM);
        let header = if expanded {
            "thinking\u{2026} \u{25be}"
        } else {
            "thinking\u{2026} \u{25b8}"
        };
        let mut out: Vec<Line<'static>> =
            vec![Line::from(Span::styled(header.to_string(), style))];
        if !expanded {
            return out;
        }
        let w = width.saturating_sub(2).max(8);
        for para in reasoning.lines() {
            for row in ui::wrap_rows(if para.is_empty() { " " } else { para }, w) {
                out.push(Line::from(Span::styled(format!("  {row}"), style)));
            }
        }
        out
    }

    pub fn build_lines(&mut self, width: usize) -> Vec<Line<'static>> {
        self.reasoning_ranges.clear();
        self.pending_reasoning_range = None;
        let mut out: Vec<Line<'static>> = Vec::new();
        let mut map: Vec<(usize, usize, usize)> = Vec::new();
        let hide_last = self
            .pending
            .as_ref()
            .map(|p| p.replace_last)
            .unwrap_or(false);
        // While continuing, the last message is shown with the new text appended.
        let cont: Option<(String, String)> = self
            .pending
            .as_ref()
            .and_then(|p| p.continue_from.clone().map(|o| (o, p.shown_text().to_string())));
        let editing_idx = self.editing.as_ref().map(|e| e.idx);
        let modern = crate::theme::current().header == crate::theme::Header::Plain;
        let count = self.chat.messages.len();
        // RP-preset display transforms, precomputed (they need `&mut self`
        // for the cache while the loop below borrows the messages). Empty
        // unless a preset with display scripts is active: the loop then
        // takes the classic path unchanged.
        let display_texts: Vec<(String, Vec<crate::regexscript::TextRange>)> =
            if self.regex_engine.is_empty() || !self.preset_display_native() {
                Vec::new()
            } else {
                let total_ns = self
                    .chat
                    .messages
                    .iter()
                    .filter(|m| !chat::is_system(m))
                    .count();
                // Collect first, transform second: the transform needs
                // `&mut self` (the cache) while the messages are borrowed.
                let mut jobs: Vec<(usize, String, bool, usize)> = Vec::new();
                let mut counter = 0usize;
                for (idx, m) in self.chat.messages.iter().enumerate() {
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
                        self.preset_display_text(*idx, raw, *is_user, *depth)
                    })
                    .collect()
            };
        let mut ns_counter = 0usize;
        for (idx, m) in self.chat.messages.iter().enumerate() {
            if hide_last && idx + 1 == count {
                break;
            }
            if chat::is_system(m) {
                continue;
            }
            let is_user = chat::is_user(m);
            let swipe = if is_user { None } else { chat::swipe_pos(m) };
            let continuing = idx + 1 == count && cont.is_some();
            let my_display = ns_counter;
            ns_counter += 1;
            // {{user}} / {{char}} / <USER> are shown as the names (the stored
            // text is left alone, so editing still shows what was written).
            let (text, colors): (String, Vec<crate::regexscript::TextRange>) =
                if let Some(hit) = display_texts.get(my_display) {
                    hit.clone()
                } else {
                    let t = match &cont {
                        Some((orig, chunk)) if continuing => prompt::subst_display(
                            &prose::close_for_display(&chat::join_continuation(orig, chunk)),
                            &self.user_name,
                            &self.character.name,
                        ),
                        _ => prompt::subst_display(
                            chat::mes(m),
                            &self.user_name,
                            &self.character.name,
                        ),
                    };
                    (t, Vec::new())
                };
            let start = out.len();
            let branch = if idx == 0 { chat::branch_pos(m) } else { None };
            // The separator under this message. The Default theme puts the
            // configured line under every message; the Modern theme keeps a
            // blank row, except between two LLM messages in a row, where
            // the configured line applies.
            let sep = if !modern {
                self.msg_sep
            } else if is_user {
                None
            } else {
                // A reply still streaming in (not in the chat yet) counts
                // as the LLM message after this one, too.
                let next_llm = self.chat.messages[idx + 1..]
                    .iter()
                    .find(|n| !chat::is_system(n))
                    .is_some_and(|n| !chat::is_user(n))
                    || (self
                        .chat
                        .messages
                        .iter()
                        .skip(idx + 1)
                        .all(|n| chat::is_system(n))
                        && self.pending.as_ref().is_some_and(|p| {
                            !p.summary && p.continue_from.is_none()
                        }));
                if next_llm {
                    self.msg_sep
                } else {
                    None
                }
            };
            let reasoning: Vec<Line<'static>> = if is_user {
                Vec::new()
            } else {
                match chat::reasoning_of(m) {
                    Some(r) => {
                        let r = r.to_string();
                        self.reasoning_lines(Some(idx), &r, width)
                    }
                    None => Vec::new(),
                }
            };
            let (mlines, header_len) = ui::message_lines_colored(
                is_user,
                &text,
                width,
                swipe,
                branch,
                continuing,
                editing_idx == Some(idx),
                sep,
                &colors,
                &reasoning,
            );
            if !reasoning.is_empty() {
                let s = start + header_len;
                self.reasoning_ranges.push((idx, s, s + reasoning.len()));
            }
            out.extend(mlines);
            map.push((idx, start, out.len()));
        }
        let mut last_in_map = true;
        // A summary is not shown while it is written: it appears whole, as the
        // summary branch, when it is finished (the status row says it is working).
        if let Some(p) = self.pending.as_ref().filter(|p| !p.summary) {
            if p.continue_from.is_none() {
                last_in_map = false;
                // Only the revealed part is drawn; `p.text` holds the rest
                // (and is what gets saved when the reply finishes).
                let shown = prose::close_for_display(p.shown_text());
                let text = if p.shown_text().is_empty() {
                    "\u{2026}"
                } else {
                    shown.as_str()
                };
                let pending_reasoning = p.reasoning.clone();
                let mid = self.reasoning_lines(None, &pending_reasoning, width);
                let base = out.len();
                let (mlines, header_len) = ui::message_lines_colored(
                    false,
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
                    self.msg_sep,
                    &[],
                    &mid,
                );
                if !mid.is_empty() {
                    let s = base + header_len;
                    self.pending_reasoning_range = Some((s, s + mid.len()));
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
        self.line_map = map;
        out
    }

    /// `(current, total, next_generates)` of the last reply, or `None` when it
    /// cannot be swiped right now.
    pub fn swipe_bar_info(&self) -> Option<(usize, usize, bool)> {
        if self.is_generating() || self.is_editing() || self.chat.is_one_shot() {
            return None;
        }
        let m = self.chat.messages.last()?;
        if chat::is_user(m) || chat::is_system(m) {
            return None;
        }
        let (cur, total) = chat::swipe_pos(m).unwrap_or((0, 1));
        let len = self.chat.messages.len();
        let can_generate = len >= 2 || chat::is_generated(m);
        if total > 1 || can_generate {
            Some((cur, total, cur + 1 >= total && can_generate))
        } else {
            None
        }
    }
}
