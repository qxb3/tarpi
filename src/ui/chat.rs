//! The chat screen, as components: the title bar, the messages, the composer
//! and the status row (`draw_chat` stacks them): a badge title bar, a boxed
//! input with buttons beside it and a status row under it.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use super::editor::{input_row, layout_input};
use super::frame::FrameLayout;
use super::text::{cols_of, group_digits};
use super::widgets::{draw_button, draw_flat_button, Component};
use crate::app::{
    App, ChatStats, Layout as AppLayout, RenderState,
};
use crate::input::Mode;
use crate::theme::{self, Theme};

/// Width of the Send button next to the input box.
pub const BTN_W: u16 = 10;
/// Wider button column while the extra "Card save" button is shown.
pub const CARD_BTN_W: u16 = 13;
/// Button column on narrow screens (4 letters and the border).
pub const NARROW_BTN_W: u16 = 6;

// ---------------------------------------------------------------- title bar

/// The one row above the chat: a filled version badge and the rest in grey.
pub struct TitleBar<'a> {
    pub app: &'a App,
}

impl TitleBar<'_> {
    /// The badge and grey text, with the API in red when it
    /// does not answer.
    fn badge_spans(&self, theme: Theme, width: usize) -> Vec<Span<'static>> {
        let badge_full: &'static str = concat!(" tarpi ", env!("CARGO_PKG_VERSION"), " ");
        let badge_short: &'static str = " tarpi ";
        // Start-up (see `App::startup_pick`): no chat is open yet, so no name.
        let who = if self.app.ui.startup_pick {
            String::new()
        } else {
            format!(" {}/{}", self.app.chat_session.character.name, self.app.chat_session.chat.file())
        };
        let opts = if self.app.ui.startup_pick {
            [who.clone(), who.clone(), who.clone()]
        } else {
            [
                format!(
                    "{} \u{2022} {} \u{2022} {}",
                    who,
                    self.app.persona_label(),
                    self.app.model_label()
                ),
                format!("{} \u{2022} {}", who, self.app.persona_label()),
                who.clone(),
            ]
        };
        let mut pick: Option<(&'static str, String)> = None;
        for b in [badge_full, badge_short] {
            for r in opts.iter() {
                if cols_of(b) + cols_of(r) <= width {
                    pick = Some((b, r.clone()));
                    break;
                }
            }
            if pick.is_some() {
                break;
            }
        }
        let (badge, rest) = pick.unwrap_or(("", who.clone()));
        let mut spans = vec![Span::styled(
            badge,
            Style::default()
                .fg(theme.badge_fg)
                .bg(theme.badge_bg)
                .add_modifier(Modifier::BOLD),
        )];
        // The connection string (the last part) is red while the API is not alive.
        let label = self.app.model_label();
        match rest.strip_suffix(label.as_str()) {
            Some(head) if self.app.api_down() && !label.is_empty() => {
                spans.push(Span::styled(
                    head.to_string(),
                    Style::default().fg(theme.soft),
                ));
                spans.push(Span::styled(label, Style::default().fg(theme.error)));
            }
            _ => spans.push(Span::styled(rest, Style::default().fg(theme.soft))),
        }
        spans
    }
}

impl Component for TitleBar<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let width = area.width as usize;
        let spans = self.badge_spans(theme, width);
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }
}

// ---------------------------------------------------------------- messages

/// The chat itself: the wrapped messages, scrolled. It keeps the scroll
/// position while text streams in below, and remembers where each message
/// went for the mouse (`app.ui.layout.line_map`, `app.ui.layout.msg_area`).
pub struct MessageView<'a> {
    pub app: &'a App,
    pub render: &'a mut RenderState,
    pub layout: &'a mut AppLayout,
    pub scroll: &'a mut usize,
    pub reveal_consumed: &'a mut bool,
}

impl MessageView<'_> {
    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        // One blank row above and below the messages, to space them off the top
        // bar and the input box (skipped when the terminal is too short): a
        // message starting flush with the top edge reads as clipped.
        let pad: u16 = if area.height >= 5 { 1 } else { 0 };
        // The messages sit one column in, with a margin either side.
        let (mx, mw) = (area.x + 1, area.width.saturating_sub(2));
        let msg_area = Rect::new(
            mx,
            area.y + pad,
            mw,
            area.height.saturating_sub(2 * pad),
        );
        // Start-up: the character window is all there is; no chat shows behind it.
        let lines = if self.app.ui.startup_pick {
            Vec::new()
        } else {
            let (lines, map) = self.app.build_lines_with(self.render, msg_area.width as usize);
            self.layout.line_map = map;
            lines
        };
        let h = msg_area.height as usize;
        self.layout.viewport_h = h;
        let total = lines.len();
        // Scrolled up while text streams in below: keep what is on screen where
        // it is (the view grows downwards) instead of letting it ride upwards.
        if *self.scroll > 0 && self.layout.last_total > 0 && total != self.layout.last_total {
            *self.scroll = (*self.scroll as i64 + total as i64 - self.layout.last_total as i64)
                .max(0) as usize;
        }
        self.layout.last_total = total;
        let max_scroll = total.saturating_sub(h);
        if *self.scroll > max_scroll {
            *self.scroll = max_scroll;
        }
        // Bring a just-selected / just-opened message into view.
        if let Some(idx) = self.app.ui.reveal {
            *self.reveal_consumed = true;
            if let Some(&(_, s, e)) = self.layout.line_map.iter().find(|(i, _, _)| *i == idx) {
                let end_now = total - *self.scroll;
                let start_now = end_now.saturating_sub(h);
                if s < start_now || e - s > h {
                    *self.scroll = total.saturating_sub(s + h).min(max_scroll);
                } else if e > end_now {
                    *self.scroll = total - e;
                }
            }
        }
        let end = total - *self.scroll;
        let start = end.saturating_sub(h);
        let visible: Vec<Line<'static>> = lines[start..end].to_vec();
        f.render_widget(Paragraph::new(visible), msg_area);
        self.layout.msg_area = msg_area;
        self.layout.view_start = start;
    }
}

// --------------------------------------------------------------- composer

/// The input box and its buttons beside it.
/// [`InputBox::new`] works out the height it wants, so the screen can be laid
/// out before it draws.
pub struct InputBox<'a> {
    app: &'a App,
    inner_w: usize,
    theme: Theme,
    narrow: bool,
    card_btn: bool,
    flat_card: bool,
    btn_w: u16,
    btn_label: &'static str,
    btn_color: ratatui::style::Color,
    text_chars: Vec<char>,
    lines: Vec<String>,
    starts: Vec<usize>,
    cur_row: usize,
    cur_col: usize,
    visible: usize,
    chrome: u16,
    first_row: usize,
    selection: Option<(usize, usize)>,
    found: Vec<(usize, usize)>,
    misspelled: Vec<(usize, usize)>,
    replaced: bool,
}

impl<'a> InputBox<'a> {
    pub fn new(
        app: &'a App,
        width: u16,
        height: u16,
        narrow: bool,
        short: bool,
    ) -> InputBox<'a> {
        let theme = theme::current();
        let card_btn = app.card_edit_available();
        // Flat buttons take one row each on short screens.
        let flat_card = card_btn && short;
        let btn_w = if narrow {
            NARROW_BTN_W
        } else if card_btn {
            CARD_BTN_W
        } else {
            BTN_W
        };
        let inner_w = width.saturating_sub(2 + btn_w).max(1) as usize;
        // A `:s/pat/new` being typed shows the text as it would look afterwards.
        let live = app.chat_session.input.command_live();
        let view_text: String = match live.as_ref().and_then(|l| l.text.as_deref()) {
            Some(t) => t.to_string(),
            None => app.chat_session.input.text.clone(),
        };
        let (lines, (cur_row, cur_col), starts) =
            layout_input(&view_text, app.chat_session.input.cursor, inner_w);
        // Editing an existing message gets a taller box,
        // but never so tall that fewer than two message rows are left.
        let room = (height as usize).saturating_sub(6).max(1);
        let wanted_rows = if app.is_editing() {
            ((height as usize).saturating_sub(5) * 2 / 3).max(6)
        } else {
            6
        };
        let max_rows = wanted_rows.min(room).max(1);
        // Two stacked bordered buttons need 6 rows (3 each), so the box is at
        // least 4 text rows.
        let wanted_min = if flat_card {
            2
        } else if card_btn {
            4
        } else {
            1
        };
        let min_rows = wanted_min.min(max_rows);
        let visible = lines.len().clamp(min_rows, max_rows);
        let chrome = 2;

        let selection = app.chat_session.input.selection();
        let found: Vec<(usize, usize)> = live.as_ref().map(|l| l.marks.clone()).unwrap_or_default();
        let replaced = live.as_ref().map_or(false, |l| l.text.is_some());
        // Spell check only the plain text, not a `:s` preview being typed.
        let misspelled = if live.is_none() {
            app.spell_marks(&view_text)
        } else {
            Vec::new()
        };
        let text_chars: Vec<char> = view_text.chars().collect();

        let editing = app.is_editing();
        let generating = app.is_generating();
        let (btn_label, btn_color) = {
            // Buttons are labels on a block: the wide ones keep a space
            // each side, the narrow ones do not.
            let label = if editing {
                if narrow {
                    "Save"
                } else {
                    " Save "
                }
            } else if generating {
                if narrow {
                    "Stop"
                } else {
                    " Stop "
                }
            } else if narrow {
                "Send"
            } else {
                " Send "
            };
            (
                label,
                if editing {
                    theme.success
                } else if generating {
                    theme.warning
                } else {
                    theme.accent
                },
            )
        };

        InputBox {
            app,
            inner_w,
            theme,
            narrow,
            card_btn,
            flat_card,
            btn_w,
            btn_label,
            btn_color,
            text_chars,
            lines,
            starts,
            cur_row,
            cur_col,
            visible,
            chrome,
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

    /// The mode tag shown at the bottom-left of the boxed field, with its colour.
    fn mode_tag(&self) -> (&'static str, ratatui::style::Color) {
        // While an impersonation streams into the box it owns it,
        // whatever vim mode the box is in underneath.
        if self.app.impersonating() {
            return (" IMPERSONATING ", self.theme.warning);
        }
        match self.app.chat_session.input.mode {
            Mode::Insert => (" INSERT ", self.theme.success),
            Mode::Normal => (" NORMAL ", self.theme.special),
            Mode::Command => (" COMMAND ", self.theme.info),
            Mode::Visual => {
                if self.app.chat_session.input.visual_linewise() {
                    (" V-LINE ", self.theme.warning)
                } else {
                    (" VISUAL ", self.theme.warning)
                }
            }
        }
    }

    /// The boxed frame of the Default theme. Its colour says what the box is
    /// doing: editing, generating, or neither.
    fn frame_block(&self) -> Block<'static> {
        let color = if self.app.is_editing() {
            self.theme.success
        } else if self.app.is_generating() {
            self.theme.warning
        } else {
            self.theme.accent
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(self.theme.border)
            .border_style(Style::default().fg(color));
        // The mode tag only exists with vim mode (config `vim.enabled`).
        if self.app.chat_session.vim {
            let (tag, tag_color) = self.mode_tag();
            block = block.title_bottom(Line::from(Span::styled(
                tag,
                Style::default()
                    .fg(self.theme.badge_fg)
                    .bg(tag_color)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        block
    }
}

impl InputBox<'_> {
    pub fn render(&mut self, f: &mut Frame, area: Rect, layout: &mut AppLayout) {
        let row =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(self.btn_w)]).split(area);
        let input_area = row[0];
        let btn_area = row[1];
        let block = self.frame_block();
        let text_area = self.theme.input_inner(input_area);
        let max_first = self.lines.len().saturating_sub(self.visible);
        let first_row = match self.app.input_scroll() {
            // Scrolled by hand (mouse wheel over the box): the cursor may be out of view.
            Some(s) => s.min(max_first),
            None if self.lines.len() > self.visible => (self.cur_row + 1)
                .saturating_sub(self.visible)
                .min(max_first),
            None => 0,
        };
        self.first_row = first_row;
        layout.input_rows = (self.lines.len(), self.visible);
        let text_rows = text_area.height.max(1) as usize;
        let shown: Vec<Line<'static>> = (first_row..first_row + text_rows)
            .map(|r| match (self.lines.get(r), self.starts.get(r)) {
                (Some(text), Some(&start)) => input_row(
                    text,
                    start,
                    &self.text_chars,
                    self.selection,
                    &self.found,
                    self.replaced,
                    &self.misspelled,
                    &[],
                ),
                // The box is taller than its text (the "Card save" button and
                // short screens set a minimum height): the rows below are blank.
                _ => Line::from(""),
            })
            .collect();
        f.render_widget(block, input_area);
        f.render_widget(Paragraph::new(shown), text_area);

        // Send / Stop / Save button, vertically centred beside the box.
        if self.flat_card {
            // Short screen (or flat buttons): two one-row buttons.
            let parts = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(btn_area);
            let card_label = if self.narrow { "Card" } else { " Card save " };
            draw_flat_button(f, parts[0], card_label, self.theme.special);
            draw_flat_button(f, parts[1], self.btn_label, self.btn_color);
            layout.card_btn = parts[0];
            layout.send_btn = parts[1];
        } else if self.card_btn {
            let parts =
                Layout::vertical([Constraint::Length(3), Constraint::Min(3)]).split(btn_area);
            draw_button(
                f,
                parts[0],
                if self.narrow { "Card" } else { " Card save " },
                self.theme.special,
            );
            draw_button(f, parts[1], self.btn_label, self.btn_color);
            layout.card_btn = parts[0];
            layout.send_btn = parts[1];
        } else {
            draw_button(f, btn_area, self.btn_label, self.btn_color);
            layout.card_btn = Rect::default();
            layout.send_btn = btn_area;
        }
        layout.input_area = input_area;
        layout.input_text_area = text_area;
        layout.input_first_row = first_row;
    }
}

impl InputBox<'_> {
    /// Where the text cursor goes, when it is on screen.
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

/// The quiet row under the composer: the status and the chat totals on the
/// right. A message (an error, a scroll position) takes the left end.
pub struct StatusBar<'a> {
    pub app: &'a App,
}

impl StatusBar<'_> {
    /// `Some(pos)` when the `:` command line is open: where the cursor goes.
    pub fn render(&mut self, f: &mut Frame, area: Rect, layout: &mut AppLayout) -> Option<(u16, u16)> {
        let theme = theme::current();
        layout.scroll_below_area = Rect::default();
        let (status, is_err) = self.app.status_line();
        // The "↓ n lines below" prefix, clickable (see `on_mouse`), drawn
        // in the same style as the rest of the status line.
        let below = (self.app.chat_session.scroll > 0)
            .then(|| format!("\u{2193} {} lines below", self.app.chat_session.scroll));
        let status_line = match (&below, status.is_empty()) {
            (Some(b), true) => b.clone(),
            (Some(b), false) => format!("{b}  \u{b7}  {status}"),
            (None, _) => status.clone(),
        };
        // The `:` command line takes over this row while it is open.
        if self.app.chat_session.input.mode == Mode::Command {
            let w = area.width as usize;
            // Keep the end of a long command in view (one column for the ':').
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
            let cursor = (area.x + 1 + used as u16, area.y);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", Style::default().fg(theme.info)),
                    Span::raw(cmd_str),
                ])),
                area,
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
                        area,
                    );
                }
            }
            return Some(cursor);
        }

        // The chat totals on the right are worked out first, so the session
        // line on the left can leave room for them.
        let ChatStats {
            messages: msgs,
            tokens,
            exact,
        } = self.app.stats();
        // Exact counts (from the server's tokenizer) show in full; estimates as ~1.2k.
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
        let stats_w = cols_of(&stats);

        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut left_w = 0usize;
        let mut tag_w = 0usize;
        if self.app.chat_session.chat.is_one_shot() {
            let tag = "ONE SHOT MODE";
            tag_w += cols_of(tag);
            spans.push(Span::styled(tag, Style::default().fg(theme.muted)));
            if !status_line.is_empty() {
                let sep = "  \u{b7}  ";
                tag_w += cols_of(sep);
                spans.push(Span::styled(sep, Style::default().fg(theme.muted)));
            }
        }
        left_w += tag_w + cols_of(&status_line);
        let rest_style = if is_err {
            Style::default().fg(theme.error)
        } else {
            Style::default().fg(theme.muted)
        };
        if let Some(b) = &below {
            let bw = (cols_of(b) as u16).min(area.width.saturating_sub(tag_w as u16));
            layout.scroll_below_area =
                Rect::new(area.x + tag_w as u16, area.y, bw, area.height.min(1));
        }
        spans.push(Span::styled(status_line, rest_style));
        f.render_widget(Paragraph::new(Line::from(spans)), area);

        // The totals on the right of the same row, when there is room.
        if left_w + 3 + stats_w <= area.width as usize {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    stats,
                    Style::default().fg(theme.muted),
                )))
                .alignment(Alignment::Right),
                area,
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
    /// The input box itself, without the buttons beside it (menus open above it).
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
    // Small screens: narrow ones get shorter buttons and a shorter title bar,
    // short ones a flat "Card save" button and a smaller input box.
    let narrow = area.width < 44;
    let short = area.height < 16;

    let mut input = InputBox::new(app, area.width, area.height, narrow, short);
    let input_h = input.height();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .split(area);

    let mut title = TitleBar { app };
    title.render(f, chunks[0]);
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
    {
        let layout = &mut frame.layout;
        layout.input_w = input.inner_w;
        input.render(f, chunks[2], layout);
    }
    let input_cursor = input.cursor(&frame.layout);
    let input_area = frame.layout.input_area;
    let mut status = StatusBar { app };
    let cmd_cursor = status.render(f, chunks[3], &mut frame.layout);
    ChatAreas {
        modal: modal_area(chunks[1]),
        input_area,
        menu_top: chunks[1].y,
        input_cursor,
        cmd_cursor,
    }
}

/// The window area the dialogs sit in: the messages' rows, with a margin on
/// each side (one row above and below when there is room), so the title bar
/// and the input box stay visible around them. On a very small screen the
/// dialogs get the whole screen.
pub fn modal_area(area: Rect) -> Rect {
    let c = area;
    if c.height >= 6 && c.width >= 12 {
        let vm = if c.height >= 8 { 1 } else { 0 };
        Rect::new(c.x + 1, c.y + vm, c.width - 2, c.height - 2 * vm)
    } else {
        area
    }
}
