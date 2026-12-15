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

    /// Whether HTML/Markdown markup is hidden in the chat display
    /// (`hide_markup` in `/formatting` Display). Display only: the stored
    /// text is untouched and editing a message still shows the raw markup.
    fn hide_markup(&self) -> bool {
        let null = Value::Null;
        let pu = self.settings.get("power_user").unwrap_or(&null);
        crate::jv::jbool(pu, "hide_markup", false)
            || matches!(
                pu.get("hide_markup").and_then(|v| v.as_str()),
                Some(s) if matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "on" | "yes")
            )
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
        // The built-in `none` preset is the classic prompt, not a
        // thoughts veto: provider reasoning shows per thinking-display.
        let preset_shows = match &self.preset {
            Some(p) if p.id != crate::preset::NONE_ID => p.show_thoughts,
            _ => true,
        };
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
        let stripped;
        let reasoning: &str = if self.hide_markup() {
            stripped = ui::strip_markup(reasoning);
            &stripped
        } else {
            reasoning
        };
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
        let count = self.chat.messages.len();
        // RP-preset display transforms, precomputed (they need `&mut self`
        // for the cache while the loop below borrows the messages). Empty
        // unless a preset with display scripts is active: the loop then
        // takes the classic path unchanged. `hide_markup` wins over them:
        // the transforms would turn markup blocks (tracker comments)
        // back into rendered panels, and hiding means gone, not rendered.
        let hide_markup = self.hide_markup();
        let display_texts: Vec<(String, Vec<crate::regexscript::TextRange>)> =
            if hide_markup || self.regex_engine.is_empty() || !self.preset_display_native() {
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
            let (mut text, mut colors): (String, Vec<crate::regexscript::TextRange>) =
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
            // Hide HTML/Markdown for reading only. The message being
            // edited keeps its raw markup here (and, of course, in the
            // input box it was loaded into); colour ranges from a preset
            // display transform no longer line up after stripping.
            if hide_markup && editing_idx != Some(idx) {
                text = ui::strip_markup(&text);
                colors.clear();
            }
            let start = out.len();
            let branch = if idx == 0 { chat::branch_pos(m) } else { None };
            // The separator under this message: the configured line
            // under every message (or a blank row when it is off).
            let sep = self.msg_sep;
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
            let stored_name = chat::name(m);
            let msg_name: String = {
                let n = stored_name.clone();
                if n.trim().is_empty() {
                    if is_user {
                        self.user_name.clone()
                    } else {
                        self.character.name.clone()
                    }
                } else {
                    n
                }
            };
            let (mlines, header_len) = ui::message_lines_colored(
                is_user,
                &msg_name,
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
        // An impersonation is not shown here either: it streams into the
        // input box instead (see `sync_impersonate_box`).
        if let Some(p) = self
            .pending
            .as_ref()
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
                // Same display-only stripping as saved messages; what
                // will be saved is still `p.text`, markup and all.
                let text: String = if self.hide_markup() {
                    ui::strip_markup(&raw_text)
                } else {
                    raw_text
                };
                let text = text.as_str();
                let pending_reasoning = p.reasoning.clone();
                let mid = self.reasoning_lines(None, &pending_reasoning, width);
                let base = out.len();
                let (mlines, header_len) = ui::message_lines_colored(
                    false,
                    &self.character.name.clone(),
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
