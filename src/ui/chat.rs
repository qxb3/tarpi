//! The chat screen, as components: one quiet header row, readable messages,
//! a single bordered composer with border actions, and a shared status line.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use super::ask::AskBox;
use super::editor::{input_row_styled, layout_input};
use super::frame::FrameLayout;
use super::text::{cols_of, fit_cols, group_digits, text_styles};
use super::widgets::{is_hovered, Button, Component};
use crate::app::{App, ChatStats, Layout as AppLayout, RenderState};
use crate::input::Mode;
use crate::theme::{self, Role, Theme};

// ---------------------------------------------------------------- header

/// One quiet row: chat path on the left, connection dot + backend label on
/// the right. No version badge, persona or model clutter.
pub struct TitleBar<'a> {
    pub app: &'a App,
}

impl TitleBar<'_> {
    pub fn render(&mut self, f: &mut Frame, area: Rect, layout: &mut AppLayout) {
        let theme = theme::current();
        let width = area.width as usize;
        layout.title_slots.clear();
        if width == 0 || area.height == 0 {
            return;
        }
        let path = if self.app.ui.startup_pick {
            String::new()
        } else {
            format!(
                "{}/{}",
                self.app.chat_session.character.name,
                self.app.chat_session.chat.file()
            )
        };
        let backend = self.app.backend_label();
        let down = self.app.api_down();
        let dot_style = Style::default().fg(if down { theme.error } else { theme.success });
        let label_style = Style::default().fg(if down { theme.error } else { theme.muted });

        // Breakpoints: wide and medium keep the backend label when it fits;
        // narrow and minimal keep only the connection dot. Drop the label
        // first, then the dot, before crowding the chat path.
        let full = format!("● {backend}");
        let show_label = width >= 100;
        let left_slots = crate::plugins::ui::measure_title_left_slots(self.app, area);
        let slot_total: usize = left_slots.iter().map(|(_, w)| *w as usize).sum();
        let path_need = if path.is_empty() {
            0
        } else {
            cols_of(&path) + 2 + slot_total
        };
        let right_width = |need: usize| -> Option<usize> {
            if show_label && need + cols_of(&full) <= width {
                Some(cols_of(&full))
            } else if path.is_empty() || (width >= 10 && need < width) {
                Some(1)
            } else {
                None
            }
        };
        let mut right_w = right_width(path_need);
        let mut left_room = width
            .saturating_sub(right_w.unwrap_or(0) + if right_w.is_some() { 2 } else { 0 });
        let mut show_slots = !left_slots.is_empty() && !path.is_empty();
        if show_slots && left_room <= slot_total {
            show_slots = false;
            let base_need = cols_of(&path) + 2;
            right_w = right_width(base_need);
            left_room = width
                .saturating_sub(right_w.unwrap_or(0) + if right_w.is_some() { 2 } else { 0 });
        }
        let slot_total_eff = if show_slots { slot_total } else { 0 };
        let path_room = left_room.saturating_sub(slot_total_eff);
        let path_text = if path.is_empty() {
            String::new()
        } else {
            fit_cols(&path, path_room.max(1))
        };
        let path_w = cols_of(&path_text) as u16;
        if !path_text.is_empty() {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    path_text,
                    Style::default().fg(theme.fg),
                ))),
                area,
            );
        }
        if show_slots {
            let mut x = area.x.saturating_add(path_w);
            for (key, size) in &left_slots {
                layout
                    .title_slots
                    .push((key.clone(), Rect::new(x, area.y, *size, 1)));
                x = x.saturating_add(*size);
            }
        }
        if let Some(rw) = right_w {
            let use_label = rw > 1;
            let spans = if use_label {
                vec![
                    Span::styled("● ", dot_style),
                    Span::styled(backend, label_style),
                ]
            } else {
                vec![Span::styled("●", dot_style)]
            };
            f.render_widget(
                Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
                area,
            );
        }
    }
}

// ---------------------------------------------------------------- messages

/// The chat transcript: wrapped messages, centered at a readable measure on
/// wide terminals, scrolled and mapped for the mouse.
pub struct MessageView<'a> {
    pub app: &'a App,
    pub render: &'a mut RenderState,
    pub layout: &'a mut AppLayout,
    pub scroll: &'a mut usize,
    pub reveal_consumed: &'a mut bool,
}

/// The input box's first visible row when following the cursor: against
/// last frame's `prev`, only scrolling when the cursor reaches within
/// `scroll_off` rows of an edge (`editor.scroll_off`, capped at half the
/// box), and clamped to `max_first`.
fn follow_first_row(
    prev: usize,
    cur_row: usize,
    visible: usize,
    max_first: usize,
    scroll_off: usize,
) -> usize {
    let off = scroll_off.min(visible.saturating_sub(1) / 2);
    let prev = prev.min(max_first);
    let first = if cur_row < prev + off {
        cur_row.saturating_sub(off)
    } else if cur_row >= prev + visible - off {
        cur_row + 1 + off - visible
    } else {
        prev
    };
    first.min(max_first)
}

/// Map a previous first-visible line to its new line after image heights
/// changed, keeping the same message and offset within it.
fn anchored_start(
    old_map: &[(usize, usize, usize)],
    new_map: &[(usize, usize, usize)],
    old_start: usize,
) -> Option<usize> {
    let &(idx, old_s, old_e) = old_map
        .iter()
        .find(|&&(_, s, e)| old_start >= s && old_start < e)
        .or_else(|| old_map.iter().rev().find(|&&(_, s, _)| s <= old_start))?;
    let &(_, new_s, new_e) = new_map.iter().find(|&&(i, _, _)| i == idx)?;
    let old_height = old_e.saturating_sub(old_s);
    let new_height = new_e.saturating_sub(new_s);
    let offset = old_start
        .saturating_sub(old_s)
        .min(old_height.saturating_sub(1))
        .min(new_height.saturating_sub(1));
    Some(new_s.saturating_add(offset))
}

/// The transcript scroll (lines up from the bottom) that reveals lines
/// `s..e`, keeping `scroll_off` lines of context around them where the
/// transcript allows; a message taller than the viewport gets its top
/// aligned (with context above). Unchanged when it is already revealed
/// with its context.
fn revealed_scroll(
    total: usize,
    h: usize,
    scroll: usize,
    s: usize,
    e: usize,
    scroll_off: usize,
) -> usize {
    let max_scroll = total.saturating_sub(h);
    let off = scroll_off.min(h.saturating_sub(1) / 2);
    let end_now = total - scroll.min(max_scroll);
    let start_now = end_now.saturating_sub(h);
    let height = e.saturating_sub(s);
    if s < start_now + off || height > h {
        let above = if height > h {
            off
        } else {
            off.min(h.saturating_sub(height))
        };
        let want_start = s.saturating_sub(above).min(total.saturating_sub(h));
        total.saturating_sub(want_start + h).min(max_scroll)
    } else if e + off > end_now {
        // Keep the whole message visible first; use whatever context is left.
        let below = off.min(h.saturating_sub(height));
        let end = (e + below).min(total);
        total.saturating_sub(end).min(max_scroll)
    } else {
        scroll
    }
}

impl MessageView<'_> {
    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        let pad: u16 = if area.height >= 5 { 1 } else { 0 };
        // Readable max measure (~90 columns) on wide terminals; a one-cell
        // gutter on narrower ones.
        const MAX_MEASURE: u16 = 90;
        let (mx, mw) = if area.width > MAX_MEASURE + 2 {
            (area.x + (area.width - MAX_MEASURE) / 2, MAX_MEASURE)
        } else {
            (area.x + 1, area.width.saturating_sub(2).max(1))
        };
        let msg_h = area.height.saturating_sub(2 * pad);
        let msg_area = Rect::new(mx, area.y + pad, mw, msg_h);
        // The whole transcript band (including the centering gutter) is a
        // click target; only the text itself is centered to the measure.
        let hit_area = Rect::new(area.x, area.y + pad, area.width, msg_h);
        let prev_total = self.layout.last_total;
        let prev_start = self.layout.view_start;
        let prev_gen = self.layout.last_image_gen;
        let mut anchored: Option<usize> = None;
        let lines = if self.app.ui.startup_pick {
            crate::app::FrameLines::default()
        } else {
            let (lines, map) = self
                .app
                .build_lines_with(self.render, msg_area.width as usize);
            anchored = anchored_start(&self.layout.line_map, &map, prev_start);
            self.layout.line_map = map;
            lines
        };
        let h = msg_area.height as usize;
        self.layout.viewport_h = h;
        let total = lines.len();
        let image_gen = crate::inlineimg::generation();
        let image_rendered = image_gen != prev_gen;
        self.layout.last_image_gen = image_gen;
        if image_rendered && prev_total > 0 && total != prev_total && anchored.is_some() {
            // An image just resolved and changed the transcript height:
            // keep the viewport on the content it was showing instead of
            // following the bottom (or jumping to the newly sized picture).
            if let Some(anchor) = anchored {
                *self.scroll = total.saturating_sub(anchor.saturating_add(h));
            }
        } else if *self.scroll > 0 && prev_total > 0 && total != prev_total {
            *self.scroll = (*self.scroll as i64 + total as i64 - prev_total as i64).max(0) as usize;
        }
        self.layout.last_total = total;
        let max_scroll = total.saturating_sub(h);
        if *self.scroll > max_scroll {
            *self.scroll = max_scroll;
        }
        if let Some(idx) = self.app.ui.reveal {
            *self.reveal_consumed = true;
            if let Some(&(_, s, e)) = self.layout.line_map.iter().find(|(i, _, _)| *i == idx) {
                *self.scroll = revealed_scroll(
                    total,
                    h,
                    *self.scroll,
                    s,
                    e,
                    self.app.chat_session.input.scroll_off(),
                );
            }
        }
        let end = total - *self.scroll;
        let start = end.saturating_sub(h);
        // Only the viewport's lines are materialized; the frame's
        // segments are the render cache's shared `Arc`s.
        let visible: Vec<Line<'static>> = lines.visible(start, end);
        f.render_widget(Paragraph::new(visible), msg_area);
        self.layout.msg_area = hit_area;
        self.layout.msg_text_x = mx;
        self.layout.view_start = start;
        // Reserve terminal graphics placements for the visible part of the
        // transcript, cropping pictures that straddle a viewport edge;
        // Blocks protocol pictures are already in the text lines.
        self.layout.inline_images.clear();
        self.layout.image_hits.clear();
        let row_end = msg_area.y.saturating_add(msg_area.height);
        let area_rows = msg_area.height as usize;
        for slot in self.render.image_slots() {
            let slot_end = slot.line + slot.rows as usize;
            let x = mx + 2 + slot.indent;
            let max_x = msg_area.x + msg_area.width;
            if x >= max_x || slot.cols == 0 || slot.rows == 0 {
                continue;
            }
            let cols = slot.cols.min(max_x - x);
            // The part of the picture inside both the scroll viewport and
            // the message area.
            let vis_start = slot.line.max(start);
            let vis_end = slot_end.min(end).min(start.saturating_add(area_rows));
            if vis_start >= vis_end {
                continue;
            }
            let y = msg_area.y + (vis_start - start) as u16;
            let rows = (vis_end - vis_start) as u16;
            // Clickable hit rectangle: the visible part of the picture.
            self.layout.image_hits.push(crate::inlineimg::ImageHit {
                rect: Rect::new(x, y, cols, rows),
                key: slot.key.clone(),
                title: slot.title.clone(),
            });
            if !slot.graphic || y >= row_end {
                continue;
            }
            let crop = if vis_start == slot.line && vis_end == slot_end {
                None
            } else {
                Some(((vis_start - slot.line) as u16, slot.rows))
            };
            self.layout
                .inline_images
                .push(crate::inlineimg::ImagePlacement {
                    rect: Rect::new(x, y, cols, rows.min(row_end - y)),
                    key: slot.key.clone(),
                    crop,
                });
        }
    }
}

// --------------------------------------------------------------- composer

/// The bordered composer. Its bottom border carries only the mode and the
/// action(s): Send / Stop / Save (plus Card save while editing a greeting).
pub struct InputBox<'a> {
    app: &'a App,
    inner_w: usize,
    theme: Theme,
    narrow: bool,
    card_btn: bool,
    text_chars: Vec<char>,
    lines: Vec<String>,
    starts: Vec<usize>,
    cur_row: usize,
    cur_col: usize,
    visible: usize,
    chrome: u16,
    has_attachments: bool,
    first_row: usize,
    selection: Option<(usize, usize)>,
    found: Vec<(usize, usize)>,
    misspelled: Vec<(usize, usize)>,
    replaced: bool,
}

impl<'a> InputBox<'a> {
    pub fn new(app: &'a App, width: u16, height: u16, narrow: bool, _short: bool) -> InputBox<'a> {
        let theme = theme::current();
        let card_btn = app.card_edit_available();
        let inner_w = width.saturating_sub(2).max(1) as usize;
        let live = app.chat_session.input.command_live();
        let view_text: String = match live.as_ref().and_then(|l| l.text.as_deref()) {
            Some(t) => t.to_string(),
            None => app.chat_session.input.text.clone(),
        };
        let (lines, (cur_row, cur_col), starts) =
            layout_input(&view_text, app.chat_session.input.cursor, inner_w);
        let has_attachments = !app.chat_session.attachments.is_empty();
        let strip_rows = usize::from(has_attachments);
        // Editing an existing message gets a taller box, but never so tall
        // that fewer than two message rows are left.
        let room = (height as usize)
            .saturating_sub(6 + strip_rows)
            .max(1);
        let wanted_rows = if app.is_editing() {
            ((height as usize).saturating_sub(5) * 2 / 3).max(6)
        } else {
            6
        };
        let max_rows = wanted_rows.min(room).max(1);
        let wanted_min = if app.is_editing() { 4 } else { 1 };
        let min_rows = wanted_min.min(max_rows);
        let visible = lines.len().clamp(min_rows, max_rows);
        let chrome = 2 + strip_rows as u16;
        let selection = app.chat_session.input.selection();
        let found: Vec<(usize, usize)> = live.as_ref().map(|l| l.marks.clone()).unwrap_or_default();
        let replaced = live.as_ref().is_some_and(|l| l.text.is_some());
        let misspelled = if live.is_none() {
            app.spell_marks(&view_text)
        } else {
            Vec::new()
        };
        let text_chars: Vec<char> = view_text.chars().collect();
        InputBox {
            app,
            inner_w,
            theme,
            narrow,
            card_btn,
            text_chars,
            lines,
            starts,
            cur_row,
            cur_col,
            visible,
            chrome,
            has_attachments,
            first_row: 0,
            selection,
            found,
            misspelled,
            replaced,
        }
    }

    /// Rows the composer takes, chrome included.
    pub fn height(&self) -> u16 {
        self.visible as u16 + self.chrome
    }

    /// The mode label and its semantic role colour.
    fn mode_tag(&self) -> Option<(&'static str, Color)> {
        if !self.app.chat_session.vim {
            return None;
        }
        if self.app.impersonating() {
            return Some(("IMPERSONATING", self.theme.warning));
        }
        Some(match self.app.chat_session.input.mode {
            Mode::Insert => ("INSERT", self.theme.success),
            Mode::Normal => ("NORMAL", self.theme.special),
            Mode::Command => ("COMMAND", self.theme.info),
            Mode::Visual => {
                if self.app.chat_session.input.visual_linewise() {
                    ("V-LINE", self.theme.warning)
                } else {
                    ("VISUAL", self.theme.warning)
                }
            }
        })
    }

    fn action_label(&self) -> &'static str {
        if self.app.is_editing() {
            if self.narrow {
                "Save"
            } else {
                " Save "
            }
        } else if self.app.is_generating() {
            if self.narrow {
                "Stop"
            } else {
                " Stop "
            }
        } else {
            " Send \u{21b5} "
        }
    }

    /// The action's role colour: cyan idle, yellow Stop, green Save. The
    /// composer border itself stays quiet in every state.
    fn action_color(&self) -> Color {
        if self.app.is_editing() {
            self.theme.success
        } else if self.app.is_generating() {
            self.theme.warning
        } else {
            self.theme.accent
        }
    }

    fn card_label(&self) -> &'static str {
        if self.narrow {
            "Card"
        } else {
            " Card save "
        }
    }

    /// The click rect of a label on the composer's bottom border.
    fn border_rect(area: Rect, start: usize, text: &str) -> Rect {
        let y = area.y + area.height.saturating_sub(1);
        let x = area.x + 1 + start as u16;
        Rect::new(x, y, cols_of(text) as u16, 1)
    }

    /// Put a non-button label on the composer's bottom border and return its
    /// rect.
    fn border_label(f: &mut Frame, area: Rect, start: usize, text: &str, style: Style) -> Rect {
        let r = Self::border_rect(area, start, text);
        f.render_widget(Paragraph::new(Span::styled(text.to_string(), style)), r);
        r
    }
}

impl InputBox<'_> {
    pub fn render(&mut self, f: &mut Frame, area: Rect, layout: &mut AppLayout) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(self.theme.border)
            .border_style(self.theme.window_border(true));
        // The attachment chips sit as a row above the composer box; the box
        // itself takes the rows below it.
        let strip_rows = if self.has_attachments {
            1u16.min(area.height)
        } else {
            0
        };
        let attachment_area = Rect::new(area.x, area.y, area.width, strip_rows);
        let box_area = Rect::new(
            area.x,
            area.y + strip_rows,
            area.width,
            area.height.saturating_sub(strip_rows),
        );
        let text_area = self.theme.input_inner(box_area);
        let max_first = self.lines.len().saturating_sub(self.visible);
        let first_row = match self.app.input_scroll() {
            Some(s) => s.min(max_first),
            None if self.lines.len() > self.visible => follow_first_row(
                layout.input_first_row,
                self.cur_row,
                self.visible,
                max_first,
                self.app.chat_session.input.scroll_off(),
            ),
            None => 0,
        };
        self.first_row = first_row;
        layout.input_rows = (self.lines.len(), self.visible);
        let text_rows = text_area.height.max(1) as usize;
        let styles = text_styles(&self.text_chars);
        let shown: Vec<Line<'static>> = (first_row..first_row + text_rows)
            .map(|r| match (self.lines.get(r), self.starts.get(r)) {
                (Some(text), Some(&start)) => input_row_styled(
                    text,
                    start,
                    &self.text_chars,
                    &styles,
                    self.selection,
                    &self.found,
                    self.replaced,
                    &self.misspelled,
                    &[],
                ),
                _ => Line::from(""),
            })
            .collect();
        f.render_widget(block, box_area);
        layout.attachment_area = attachment_area;
        layout.attachment_hits.clear();
        if strip_rows > 0 {
            let chips_theme = theme::current();
            let hover = self.app.hover_pos();
            let items = self.app.chat_session.attachments.items();
            let avail = attachment_area.width as usize;
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut x = 0usize;
            for (i, att) in items.iter().enumerate() {
                let label_w = cols_of(att.kind_label()) + 3 + cols_of(att.name()) + 3;
                if x + label_w > avail {
                    let rest = items.len() - i;
                    let more = format!("+{rest} more");
                    if x + cols_of(&more) <= avail {
                        spans.push(Span::styled(more, chips_theme.muted_style()));
                    }
                    break;
                }
                let rect = Rect::new(
                    attachment_area.x + x as u16,
                    attachment_area.y,
                    label_w as u16,
                    1,
                );
                let hovered = is_hovered(rect, hover);
                let kind_style = if hovered {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else if att.is_image() {
                    Style::default()
                        .fg(chips_theme.accent)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(chips_theme.info)
                        .add_modifier(Modifier::BOLD)
                };
                let name_style = if hovered {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default().fg(chips_theme.fg)
                };
                spans.push(Span::styled(
                    format!("[{}] ", att.kind_label()),
                    kind_style,
                ));
                spans.push(Span::styled(format!("{} × ", att.name()), name_style));
                layout.attachment_hits.push((rect, i));
                x += label_w;
            }
            f.render_widget(Paragraph::new(Line::from(spans)), attachment_area);
        }
        f.render_widget(Paragraph::new(shown), text_area);
        layout.input_area = area;
        layout.input_text_area = text_area;
        layout.input_first_row = first_row;
        layout.send_btn = Rect::default();
        layout.card_btn = Rect::default();

        // Border actions: only the essentials live here.
        let inner_w = box_area.width.saturating_sub(2) as usize;
        if inner_w == 0 {
            return;
        }
        let hover = self.app.hover_pos();
        let mut action = self.action_label();
        if cols_of(action) > inner_w {
            let trimmed = action.trim();
            action = if cols_of(trimmed) <= inner_w {
                trimmed
            } else {
                Box::leak(fit_cols(trimmed, inner_w).into_boxed_str())
            };
        }
        let mut right = cols_of(action);
        let action_start = inner_w.saturating_sub(right);
        let action_rect = Self::border_rect(box_area, action_start, action);
        let mut action_button =
            Button::primary(action, self.action_color()).hovered(is_hovered(action_rect, hover));
        action_button.render(f, action_rect);
        layout.send_btn = action_rect;
        right = action_start;

        // Card save appears only while editing a greeting; drop it before
        // crowding the action.
        if self.card_btn && self.app.is_editing() {
            let card = self.card_label();
            let padding = 1usize;
            if right >= cols_of(card) + padding + 2 {
                let start = right - padding - cols_of(card);
                let rect = Self::border_rect(box_area, start, card);
                let mut card_button =
                    Button::primary(card, self.theme.accent).hovered(is_hovered(rect, hover));
                card_button.render(f, rect);
                layout.card_btn = rect;
                right = start;
            }
        }

        // Mode tag at the left, only if there is room around it.
        if let Some((tag, color)) = self.mode_tag() {
            let label = format!(" {tag} ");
            if cols_of(&label) + 3 <= right {
                let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                Self::border_label(f, box_area, 1, &label, style);
            }
        }
    }
}

impl InputBox<'_> {
    fn cursor(&self, layout: &AppLayout) -> Option<(u16, u16)> {
        if self.app.chat_session.input.mode == Mode::Command {
            return None;
        }
        if self.cur_row >= self.first_row && self.cur_row < self.first_row + self.visible {
            let inner = layout.input_text_area;
            Some((
                inner.x + self.cur_col as u16,
                inner.y + (self.cur_row - self.first_row) as u16,
            ))
        } else {
            None
        }
    }
}

// ------------------------------------------------------------ status row

/// The quiet row under the composer: transient status/connection on the left,
/// message/token totals on the right. Errors use the red role plus text.
pub struct StatusBar<'a> {
    pub app: &'a App,
}

impl StatusBar<'_> {
    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        layout: &mut AppLayout,
    ) -> Option<(u16, u16)> {
        let theme = theme::current();
        layout.scroll_below_area = Rect::default();
        let (mut status, is_err) = self.app.status_line();
        // Quiet generation state when no more important message is showing.
        if status.is_empty() && self.app.is_generating() {
            status = if self.app.impersonating() {
                "generating impersonation\u{2026}".to_string()
            } else {
                "generating\u{2026}".to_string()
            };
        }
        let below = (self.app.chat_session.scroll > 0)
            .then(|| format!("\u{2193} {} lines below", self.app.chat_session.scroll));

        // Plugin status slots reserve their own columns at the row's edges so
        // the built-in scroll button/status/stats stay readable beside them.
        let (slot_left, slot_right) =
            crate::plugins::ui::measure_status_slots(self.app, area);
        let left_pad = if slot_left > 0 {
            slot_left.saturating_add(2).min(area.width)
        } else {
            0
        };
        let right_pad = if slot_right > 0 {
            slot_right
                .saturating_add(2)
                .min(area.width.saturating_sub(left_pad))
        } else {
            0
        };
        let content_w = area.width.saturating_sub(left_pad).saturating_sub(right_pad);
        let content_x = area.x.saturating_add(left_pad);
        let content_area = Rect::new(content_x, area.y, content_w, 1);

        // The `:` command line takes over this row while it is open.
        if self.app.chat_session.input.mode == Mode::Command {
            let w = content_w as usize;
            let mut shown_cmd: Vec<char> = Vec::new();
            let mut used = 0usize;
            for c in self.app.chat_session.input.command_text().chars().rev() {
                let cw = super::text::char_width(c);
                if used + cw + 2 > w {
                    break;
                }
                used += cw;
                shown_cmd.push(c);
            }
            shown_cmd.reverse();
            let cmd_str: String = shown_cmd.into_iter().collect();
            let cursor = (content_x + 1 + used as u16, area.y);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", theme.role_style(Role::Info)),
                    Span::raw(cmd_str),
                ])),
                content_area,
            );
            if let Some(l) = self.app.chat_session.input.command_live() {
                let info = match l.count {
                    0 => "no match".to_string(),
                    1 => "1 match".to_string(),
                    n => format!("{n} matches"),
                };
                let iw = cols_of(&info);
                if used + 2 + iw + 2 <= w {
                    let color = if l.count == 0 {
                        theme.error
                    } else {
                        theme.warning
                    };
                    f.render_widget(
                        Paragraph::new(Line::from(Span::styled(info, Style::default().fg(color))))
                            .alignment(Alignment::Right),
                        content_area,
                    );
                }
            }
            return Some(cursor);
        }

        let ChatStats {
            messages: msgs,
            tokens,
            exact,
        } = self.app.stats();
        let tok = if exact {
            group_digits(tokens)
        } else if tokens >= 1_000_000 {
            format!("~{:.2}M", tokens as f32 / 1_000_000.0)
        } else if tokens >= 1000 {
            format!("~{:.1}k", tokens as f32 / 1000.0)
        } else {
            format!("~{tokens}")
        };
        let stats = format!(
            "{} {} \u{b7} {} tokens",
            msgs,
            if msgs == 1 { "message" } else { "messages" },
            tok
        );
        // Narrow screens hide the counters; the status message has the row.
        let show_stats = area.width >= 60;

        let has_status = !status.is_empty();
        let mut left_w = left_pad as usize;
        let mut cursor_x = content_x;

        // The "↓ n lines below" jump is a real button: hovering it lights it up.
        if let Some(b) = &below {
            let bw = (cols_of(b) as u16).min(content_w);
            let rect = Rect::new(cursor_x, area.y, bw, 1);
            let mut button = Button::secondary(b).hovered(is_hovered(rect, self.app.hover_pos()));
            button.render(f, rect);
            layout.scroll_below_area = rect;
            left_w += bw as usize;
            cursor_x += bw;
        }

        let rest_style = if is_err {
            theme.role_style(Role::Error)
        } else {
            theme.muted_style()
        };
        let mut tail: Vec<Span<'static>> = Vec::new();
        if below.is_some() && has_status {
            let sep = "  \u{b7}  ";
            left_w += cols_of(sep);
            tail.push(Span::styled(sep, theme.muted_style()));
        }
        if has_status {
            if is_err {
                left_w += 2;
                tail.push(Span::styled("! ", rest_style));
            }
            left_w += cols_of(&status);
            tail.push(Span::styled(status, rest_style));
        }
        if !tail.is_empty() && cursor_x < content_x + content_w {
            let avail = (content_x + content_w).saturating_sub(cursor_x);
            f.render_widget(
                Paragraph::new(Line::from(tail)),
                Rect::new(cursor_x, area.y, avail, 1),
            );
        }
        if show_stats && left_w + 3 + cols_of(&stats) <= content_w as usize {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(stats, theme.muted_style())))
                    .alignment(Alignment::Right),
                content_area,
            );
        }
        None
    }
}

// ------------------------------------------------------------- the screen

/// Where the components of the chat screen went, and where the cursor goes.
pub struct ChatAreas {
    /// The space the dialogs sit in (the messages' rows, with a small margin).
    pub modal: Rect,
    /// The input box itself (menus open above it).
    pub input_area: Rect,
    /// The top row menus may use (the top of the messages).
    pub menu_top: u16,
    /// The text cursor of the input box, when it is on screen.
    pub input_cursor: Option<(u16, u16)>,
    /// The `:` command line's cursor, while it is open.
    pub cmd_cursor: Option<(u16, u16)>,
}

/// Everything between "the terminal is big enough" and "the windows go over
/// it": the rows of the chat screen, in order.
pub fn draw_chat(
    f: &mut Frame,
    app: &App,
    render: &mut RenderState,
    frame: &mut FrameLayout,
) -> ChatAreas {
    let area = f.area();
    // Breakpoints: wide >=100, medium 60..99 (compact labels), narrow <60
    // (compact composer actions, no counters), minimal keeps core actions.
    let narrow = area.width < 60;
    let short = area.height < 16;

    let ask_box = app
        .chat_session
        .pending_ask
        .as_ref()
        .map(|ask| AskBox::new(ask, area.width, area.height));
    let input_h = match &ask_box {
        Some(b) => b.height(),
        None => InputBox::new(app, area.width, area.height, narrow, short).height(),
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .split(area);

    let mut title = TitleBar { app };
    title.render(f, chunks[0], &mut frame.layout);
    let mut scroll = app.chat_session.scroll;
    let mut reveal_consumed = false;
    let mut messages = MessageView {
        app,
        render,
        layout: &mut frame.layout,
        scroll: &mut scroll,
        reveal_consumed: &mut reveal_consumed,
    };
    messages.render(f, chunks[1]);
    frame.scroll = scroll;
    frame.reveal_consumed = reveal_consumed;
    let input_cursor = if let Some(mut ask) = ask_box {
        let (cursor, render) = ask.render(f, chunks[2], &mut frame.layout);
        frame.ask = render;
        cursor
    } else {
        let mut input = InputBox::new(app, area.width, area.height, narrow, short);
        {
            let layout = &mut frame.layout;
            layout.input_w = input.inner_w;
            input.render(f, chunks[2], layout);
        }
        input.cursor(&frame.layout)
    };
    let input_area = frame.layout.input_area;
    let mut status = StatusBar { app };
    let cmd_cursor = status.render(f, chunks[3], &mut frame.layout);
    ChatAreas {
        modal: modal_area(area),
        input_area,
        menu_top: chunks[1].y,
        input_cursor,
        cmd_cursor,
    }
}

/// The area a modal dialog uses: the screen with a one-cell margin when
/// there is room, or the whole screen on very small terminals. The modal
/// backdrop blocks everything behind it.
pub fn modal_area(area: Rect) -> Rect {
    if area.width >= 12 && area.height >= 8 {
        Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2)
    } else {
        area
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_first_row_keeps_scroll_off_context_around_the_cursor() {
        // 40 rows, 10 visible, scroll_off 3 (max_first = 30).
        // Cursor deep below: scrolls so 3 rows stay below it.
        let first = follow_first_row(0, 29, 10, 30, 3);
        assert_eq!(first, 23);
        assert_eq!(29 - first, 6, "3 rows below the cursor");
        // Already inside the margins: no scrolling.
        assert_eq!(follow_first_row(23, 27, 10, 30, 3), 23);
        // Cursor up into the top margin: 3 rows above it.
        assert_eq!(follow_first_row(23, 21, 10, 30, 3), 18);
        // Near the text start there is no context to keep: first row 0.
        assert_eq!(follow_first_row(0, 2, 10, 30, 3), 0);
        // Near the end the last page is full (0 rows below the last row).
        assert_eq!(follow_first_row(0, 39, 10, 30, 3), 30);
        // scroll_off 0: the cursor may sit on the edge row.
        assert_eq!(follow_first_row(0, 29, 10, 30, 0), 20);
        assert_eq!(follow_first_row(20, 20, 10, 30, 0), 20);
    }

    #[test]
    fn revealed_scroll_keeps_scroll_off_context_around_the_message() {
        // 100 lines, 20 visible, scroll_off 3.
        // Message below the viewport: 3 lines of context below it.
        let scroll = revealed_scroll(100, 20, 80, 30, 35, 3);
        assert_eq!(scroll, 62);
        let start = 100 - scroll - 20;
        assert_eq!(35 + 3, 100 - scroll, "end context");
        assert!(start <= 30);
        // Message above: 3 lines above it.
        let scroll = revealed_scroll(100, 20, 0, 5, 10, 3);
        assert_eq!(100 - scroll - 20, 2, "start two lines above the message");
        // Already revealed with context: unchanged.
        assert_eq!(revealed_scroll(100, 20, 60, 25, 30, 3), 60);
        // At the very end there is no context below to keep.
        assert_eq!(revealed_scroll(100, 20, 80, 95, 100, 3), 0);
        // Taller than the viewport: top aligned, with context above.
        let scroll = revealed_scroll(100, 20, 80, 50, 90, 3);
        assert_eq!(100 - scroll - 20, 47);
        // scroll_off 0 is the old behavior.
        assert_eq!(revealed_scroll(100, 20, 80, 95, 100, 0), 0);
        assert_eq!(revealed_scroll(100, 20, 0, 5, 10, 0), 75);
        // A message exactly as tall as the viewport is kept whole even
        // when scroll_off is on (no top line cut off).
        let scroll = revealed_scroll(100, 20, 80, 50, 70, 3);
        assert!(100 - scroll - 20 <= 50, "viewport starts before s");
        assert!(100 - scroll >= 70, "viewport reaches the message end");
    }
}
