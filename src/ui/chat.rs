//! The chat screen, as components: the title bar, the messages, the composer
//! and the status row (`draw_chat` stacks them). Each one asks the theme what
//! it should look like, so the Default and Modern themes share the same code:
//!
//! * Default: a badge title bar, a boxed input with buttons and a status row.
//! * Modern (after opencode's TUI): a shaded, borderless composer with a `┃`
//!   rail, the mode as plain coloured text and the send label on the same row,
//!   and under it (after an empty row) the session line that the Default theme
//!   keeps on top, with the chat totals at the right. Nothing is boxed, and the
//!   header row on top is gone.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph};
use ratatui::Frame;

use super::editor::{input_row, layout_input};
use super::text::{cols_of, fit_cols, group_digits};
use super::widgets::{draw_button, draw_flat_button, Component};
use crate::app::{App, ChatStats};
use crate::input::Mode;
use crate::theme::{self, Buttons, Frame as ThemeFrame, Theme};

/// Width of the Send button next to the input box.
pub const BTN_W: u16 = 10;
/// Wider button column while the extra "Card save" button is shown.
pub const CARD_BTN_W: u16 = 13;
/// Button column on narrow screens (4 letters and the border).
pub const NARROW_BTN_W: u16 = 6;

/// The version of the program, as the title bar shows it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------- title bar

/// The one row above the chat in the Default theme: a filled version badge and
/// the rest in grey. The Modern theme writes opencode's session line here too
/// (a `┃` rail in the agent colour, the character/chat in bold, then the
/// persona and the model quietly), but that theme has no row above the chat:
/// [`StatusBar`](StatusBar) draws the line under the composer instead.
pub struct TitleBar<'a> {
    pub app: &'a App,
}

impl TitleBar<'_> {
    fn modern_spans(&self, theme: Theme, width: usize) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        // The version is the first thing to go on a narrow screen.
        let version: Vec<Span<'static>> = if width >= 20 {
            vec![Span::styled(
                format!("{VERSION} "),
                Style::default().fg(theme.muted),
            )]
        } else {
            Vec::new()
        };
        let budget =
            width.saturating_sub(version.iter().map(|s| cols_of(&s.content)).sum::<usize>());
        if self.app.startup_pick {
            return (
                vec![
                    Span::styled("\u{2503} ", Style::default().fg(theme.accent)),
                    Span::styled(
                        fit_cols("tarpi", budget.saturating_sub(2)),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                ],
                version,
            );
        }
        let who = format!("{}/{}", self.app.character.name, self.app.chat.file);
        let persona = self.app.persona_label();
        let model = self.app.model_label();
        let mut show_persona = !persona.trim().is_empty();
        let mut show_model = !model.trim().is_empty();
        loop {
            let mut spans = vec![
                Span::styled("\u{2503} ", Style::default().fg(theme.accent)),
                Span::styled(
                    fit_cols(&who, budget.saturating_sub(2)),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
            ];
            if show_persona {
                spans.push(Span::styled("  \u{b7}  ", Style::default().fg(theme.faint)));
                spans.push(Span::styled(
                    persona.clone(),
                    Style::default().fg(theme.muted),
                ));
            }
            if show_model {
                spans.push(Span::styled("  \u{b7}  ", Style::default().fg(theme.faint)));
                spans.push(Span::styled(
                    model.clone(),
                    Style::default().fg(if self.app.api_down() {
                        theme.error
                    } else {
                        theme.muted
                    }),
                ));
            }
            let used: usize = spans.iter().map(|s| cols_of(&s.content)).sum();
            if used <= budget || (!show_persona && !show_model) {
                return (spans, version);
            }
            if show_model {
                show_model = false;
            } else {
                show_persona = false;
            }
        }
    }

    /// The Default theme's badge and grey text, with the API in red when it
    /// does not answer.
    fn badge_spans(&self, theme: Theme, width: usize) -> Vec<Span<'static>> {
        let badge_full: &'static str = concat!(" tarpi ", env!("CARGO_PKG_VERSION"), " ");
        let badge_short: &'static str = " tarpi ";
        // Start-up (see `App::startup_pick`): no chat is open yet, so no name.
        let who = if self.app.startup_pick {
            String::new()
        } else {
            format!(" {}/{}", self.app.character.name, self.app.chat.file)
        };
        let opts = if self.app.startup_pick {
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
        if theme.badge_title {
            let spans = self.badge_spans(theme, width);
            f.render_widget(Paragraph::new(Line::from(spans)), area);
            return;
        }
        let (left, right) = self.modern_spans(theme, width);
        f.render_widget(Paragraph::new(Line::from(left)), area);
        f.render_widget(
            Paragraph::new(Line::from(right)).alignment(Alignment::Right),
            area,
        );
    }
}

// ---------------------------------------------------------------- messages

/// The chat itself: the wrapped messages, scrolled. It keeps the scroll
/// position while text streams in below, and remembers where each message
/// went for the mouse (`app.line_map`, `app.msg_area`).
pub struct MessageView<'a> {
    pub app: &'a mut App,
}

impl Component for MessageView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        // One blank row above and below the messages, to space them off the top
        // bar and the input box (skipped when the terminal is too short): a
        // message starting flush with the top edge reads as clipped.
        let pad: u16 = if area.height >= 5 { 1 } else { 0 };
        // The Modern theme's rail stands in the screen's leftmost column,
        // aligned with the composer's and the session line's rails; the
        // Default theme's badges sit one column in, with a margin either side.
        let modern = theme::current().frame == ThemeFrame::Composer;
        let (mx, mw) = if modern {
            (area.x, area.width.saturating_sub(1))
        } else {
            (area.x + 1, area.width.saturating_sub(2))
        };
        let msg_area = Rect::new(
            mx,
            area.y + pad,
            mw,
            area.height.saturating_sub(2 * pad),
        );
        // Start-up: the character window is all there is; no chat shows behind it.
        let lines = if self.app.startup_pick {
            Vec::new()
        } else {
            self.app.build_lines(msg_area.width as usize)
        };
        let h = msg_area.height as usize;
        self.app.viewport_h = h;
        let total = lines.len();
        // Scrolled up while text streams in below: keep what is on screen where
        // it is (the view grows downwards) instead of letting it ride upwards.
        if self.app.scroll > 0 && self.app.last_total > 0 && total != self.app.last_total {
            self.app.scroll = (self.app.scroll as i64 + total as i64 - self.app.last_total as i64)
                .max(0) as usize;
        }
        self.app.last_total = total;
        let max_scroll = total.saturating_sub(h);
        if self.app.scroll > max_scroll {
            self.app.scroll = max_scroll;
        }
        // Bring a just-selected / just-opened message into view.
        if let Some(idx) = self.app.reveal.take() {
            if let Some(&(_, s, e)) = self.app.line_map.iter().find(|(i, _, _)| *i == idx) {
                let end_now = total - self.app.scroll;
                let start_now = end_now.saturating_sub(h);
                if s < start_now || e - s > h {
                    self.app.scroll = total.saturating_sub(s + h).min(max_scroll);
                } else if e > end_now {
                    self.app.scroll = total - e;
                }
            }
        }
        let end = total - self.app.scroll;
        let start = end.saturating_sub(h);
        let visible: Vec<Line<'static>> = lines[start..end].to_vec();
        f.render_widget(Paragraph::new(visible), msg_area);
        self.app.msg_area = msg_area;
        self.app.view_start = start;
    }
}

// --------------------------------------------------------------- composer

/// The input box, its buttons and (in the Modern theme) the composer chrome
/// around it: the shaded panel, padding above the text, and the meta row
/// under it with a blank row between.
/// [`InputBox::new`] works out the height it wants, so the screen can be laid
/// out before it draws.
pub struct InputBox<'a> {
    app: &'a mut App,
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
        app: &'a mut App,
        width: u16,
        height: u16,
        narrow: bool,
        short: bool,
    ) -> InputBox<'a> {
        let theme = theme::current();
        let modern = theme.frame == ThemeFrame::Composer;
        let card_btn = app.card_edit_available();
        // Flat buttons take one row each: the Modern theme always, and the
        // Default theme on short screens.
        let flat_card = card_btn && (short || theme.buttons == Buttons::Flat);
        let btn_w = if modern {
            0
        } else if narrow {
            NARROW_BTN_W
        } else if card_btn {
            CARD_BTN_W
        } else {
            BTN_W
        };
        let inner_w = if modern {
            // rail, a space, then the text, with two columns of padding at the
            // right (opencode's composer padding).
            width.saturating_sub(4).max(1) as usize
        } else {
            width.saturating_sub(theme.frame.cols() + btn_w).max(1) as usize
        };
        app.input_w = inner_w;
        // A `:s/pat/new` being typed shows the text as it would look afterwards.
        let live = app.input.command_live();
        let view_text: String = match live.as_ref().and_then(|l| l.text.as_deref()) {
            Some(t) => t.to_string(),
            None => app.input.text.clone(),
        };
        let (lines, (cur_row, cur_col), starts) =
            layout_input(&view_text, app.input.cursor, inner_w);
        // Editing an existing message gets a taller box,
        // but never so tall that fewer than two message rows are left.
        let room = (height as usize).saturating_sub(6).max(1);
        let wanted_rows = if app.is_editing() {
            ((height as usize).saturating_sub(5) * 2 / 3).max(6)
        } else if modern {
            4
        } else {
            6
        };
        let max_rows = wanted_rows.min(room).max(1);
        // Two stacked bordered buttons need 6 rows (3 each), so the box is at
        // least 4 text rows; the Modern box only needs the line being typed.
        let wanted_min = if modern {
            1
        } else if flat_card {
            2
        } else if card_btn {
            4
        } else {
            1
        };
        let min_rows = wanted_min.min(max_rows);
        let visible = lines.len().clamp(min_rows, max_rows);
        // The composer's chrome: the meta row under the text, one row of
        // padding under it, and a row of padding above the text when there is
        // room for it.
        let chrome = if modern {
            if height >= 13 {
                theme.composer_chrome() + 1
            } else {
                theme.composer_chrome()
            }
        } else {
            2
        };

        let selection = app.input.selection();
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
        let (btn_label, btn_color) = if modern {
            // The composer's chip adds its own spaces; its label is upper case.
            let label = if editing {
                "SAVE"
            } else if generating {
                "STOP"
            } else {
                "SEND"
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
        } else {
            // The Default theme's buttons are labels on a block: the wide ones
            // keep a space each side, the narrow ones do not.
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
        match self.app.input.mode {
            Mode::Insert => (" INSERT ", self.theme.success),
            Mode::Normal => (" NORMAL ", self.theme.special),
            Mode::Command => (" COMMAND ", self.theme.info),
            Mode::Visual => {
                if self.app.input.visual_linewise() {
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
        if self.app.vim {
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

    /// Draw the Modern composer: a `┃` rail in the leftmost column, then a
    /// borderless shaded panel touching it, padding around the text, and a
    /// footer band under it (a blank row, the mode tag beside Send, then the
    /// panel's bottom padding, drawn half-height: upper-half blocks in the
    /// panel colour, so the panel (and the rail, ending in a heavy-up stub)
    /// run on unbroken for half a cell under the footer row and stop there,
    /// like opencode's). Returns the card button's rectangle.
    fn render_composer(&mut self, f: &mut Frame, area: Rect) -> Option<Rect> {
        let theme = self.theme;
        // The rail stands outside the panel, in its own column, so its colour
        // sits against the terminal's background instead of the panel's.
        let panel_area = Rect::new(
            area.x.saturating_add(1),
            area.y,
            area.width.saturating_sub(1),
            area.height,
        );
        // Real padding rather than blank rows: a row above the text on tall
        // screens, the blank row of the meta band, the badge's row and one row
        // of padding under it (which keeps the panel off the status row),
        // with two columns on each side.
        let pad_top = u16::from(self.chrome > theme.composer_chrome());
        let panel = Block::default()
            .style(Style::default().bg(theme.panel_bg))
            .padding(Padding::new(2, 2, pad_top, 1));
        let inner = panel.inner(panel_area);
        f.render_widget(panel, panel_area);

        // The rail says what the box is doing, the way the boxed frame does in
        // the Default theme: green while editing, orange while a reply streams.
        // It runs the panel's height (its last cell is trimmed to a half
        // block below, with the panel's half-height bottom padding).
        let rail_color = if self.app.is_editing() {
            theme.success
        } else if self.app.is_generating() {
            theme.warning
        } else {
            theme.accent
        };
        let rail: Vec<Line<'static>> = (0..area.height)
            .map(|_| Line::from(Span::styled("\u{2503}", Style::default().fg(rail_color))))
            .collect();
        f.render_widget(
            Paragraph::new(rail),
            Rect::new(area.x, area.y, 1, area.height),
        );
        let text_area = Rect::new(
            inner.x,
            inner.y,
            inner.width.max(1),
            self.visible as u16,
        );
        self.app.input_text_area = text_area;

        let max_first = self.lines.len().saturating_sub(self.visible);
        let first_row = match self.app.input_scroll {
            Some(s) => s.min(max_first),
            None if self.lines.len() > self.visible => (self.cur_row + 1)
                .saturating_sub(self.visible)
                .min(max_first),
            None => 0,
        };
        self.first_row = first_row;
        self.app.input_rows = (self.lines.len(), self.visible);
        let rows: Vec<Line<'static>> = (first_row..first_row + self.visible)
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
                _ => Line::from(""),
            })
            .collect();
        f.render_widget(Paragraph::new(rows), text_area);

        // The footer band is the badge's row: the last row inside the panel's
        // padding, with the row above it left blank and one row of padding
        // under it. The buttons share it, so they never sit over the text.
        // Both are plain bold text in their state colour,
        // flush with the padding on the right: no chip, no fill.
        let meta_y = inner.y + inner.height.saturating_sub(1);
        let inner_right = inner.x + inner.width.saturating_sub(1);
        let mut card = None;
        let mut buttons_left;
        self.app.send_btn = Rect::default();
        self.app.card_btn = Rect::default();
        let label_style = Style::default()
            .fg(self.btn_color)
            .add_modifier(Modifier::BOLD);
        if self.app.new_greeting_edit() {
            // A new greeting is added by this one button; there is no Send.
            let text = if self.narrow { "CARD" } else { "CARD SAVE" }.to_string();
            let w = cols_of(&text) as u16;
            let rect = Rect::new(inner_right.saturating_sub(w), meta_y, w, 1);
            f.render_widget(
                Paragraph::new(Span::styled(
                    text,
                    Style::default().fg(theme.special).add_modifier(Modifier::BOLD),
                )),
                rect,
            );
            self.app.card_btn = rect;
            buttons_left = rect.x;
            card = Some(rect);
        } else {
            let send_text = self.btn_label;
            let send_w = cols_of(send_text) as u16;
            let send_rect = Rect::new(
                inner_right.saturating_add(1).saturating_sub(send_w),
                meta_y,
                send_w,
                1,
            );
            f.render_widget(
                Paragraph::new(Span::styled(send_text, label_style)),
                send_rect,
            );
            self.app.send_btn = send_rect;
            buttons_left = send_rect.x;
            if self.card_btn {
                // "Card save" sits just left of Send, on the footer row.
                let text = if self.narrow { "CARD" } else { "CARD SAVE" }.to_string();
                let w = cols_of(&text) as u16;
                let rect = Rect::new(send_rect.x.saturating_sub(w + 1), meta_y, w, 1);
                f.render_widget(
                    Paragraph::new(Span::styled(
                        text,
                        Style::default().fg(theme.special).add_modifier(Modifier::BOLD),
                    )),
                    rect,
                );
                buttons_left = rect.x;
                card = Some(rect);
            }
        }
        // The mode badge, filled and on the bottom-left of the panel like the
        // Default theme's bottom-border tag. One column in, so the tag's own
        // leading space puts its label on the text column.
        let (tag, tag_color) = self.mode_tag();
        let badge_w = cols_of(tag) as u16;
        let badge_x = inner.x.saturating_sub(1);
        // Keep the badge clear of the buttons on narrow boxes.
        let room = badge_x + badge_w <= inner_right && badge_x + badge_w < buttons_left;
        if self.app.vim && room {
            f.render_widget(
                Paragraph::new(Span::styled(
                    tag,
                    Style::default()
                        .fg(tag_color)
                        .add_modifier(Modifier::BOLD),
                )),
                Rect::new(badge_x, meta_y, badge_w, 1),
            );
        }
        // The panel's bottom padding row, half-height (see above): upper-half
        // blocks in the panel colour on the terminal's own background, so
        // the shaded panel runs on unbroken from the footer row for half a
        // cell and ends there, instead of a full blank row or a black gap
        // cutting across under the footer. Only when that padding row is
        // really there (below the footer row), and only inside the panel.
        // The rail ends with a heavy-up stub (`╹`, the top half of `┃` at
        // the same thickness), so it connects to the rail above and stops
        // at the same half-cell edge instead of dangling past it.
        let pad_y = panel_area.y + panel_area.height.saturating_sub(1);
        if pad_y > meta_y && panel_area.width > 0 {
            let halves = "\u{2580}".repeat(panel_area.width as usize);
            f.render_widget(
                Paragraph::new(Span::styled(halves, Style::default().fg(theme.panel_bg)))
                    .style(Style::default().bg(Color::Reset)),
                Rect::new(panel_area.x, pad_y, panel_area.width, 1),
            );
            f.render_widget(
                Paragraph::new(Span::styled(
                    "\u{2579}",
                    Style::default().fg(rail_color),
                ))
                .style(Style::default().bg(Color::Reset)),
                Rect::new(area.x, pad_y, 1, 1),
            );
        }
        card
    }
}

impl Component for InputBox<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        if self.theme.frame == ThemeFrame::Composer {
            let card = self.render_composer(f, area);
            self.app.input_area = area;
            self.app.card_btn = card.unwrap_or_default();
            self.app.input_first_row = self.first_row;
            return;
        }

        let row =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(self.btn_w)]).split(area);
        let input_area = row[0];
        let btn_area = row[1];
        let block = self.frame_block();
        let text_area = self.theme.input_inner(input_area);
        let max_first = self.lines.len().saturating_sub(self.visible);
        let first_row = match self.app.input_scroll {
            // Scrolled by hand (mouse wheel over the box): the cursor may be out of view.
            Some(s) => s.min(max_first),
            None if self.lines.len() > self.visible => (self.cur_row + 1)
                .saturating_sub(self.visible)
                .min(max_first),
            None => 0,
        };
        self.first_row = first_row;
        self.app.input_rows = (self.lines.len(), self.visible);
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

        // Send / Stop / Save button, vertically centred beside the box. While a
        // card greeting is edited, "Card save" sits above it.
        if self.app.new_greeting_edit() {
            // A new greeting is added to the card by this one button; there is no Save.
            draw_button(
                f,
                btn_area,
                if self.narrow { "Card" } else { " Card save " },
                self.theme.special,
            );
            self.app.card_btn = btn_area;
            self.app.send_btn = Rect::default();
        } else if self.flat_card {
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
            self.app.card_btn = parts[0];
            self.app.send_btn = parts[1];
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
            self.app.card_btn = parts[0];
            self.app.send_btn = parts[1];
        } else {
            draw_button(f, btn_area, self.btn_label, self.btn_color);
            self.app.card_btn = Rect::default();
            self.app.send_btn = btn_area;
        }
        self.app.input_area = input_area;
        self.app.input_text_area = text_area;
        self.app.input_first_row = first_row;
    }
}

impl InputBox<'_> {
    /// Where the text cursor goes, when it is on screen.
    fn cursor(&self) -> Option<(u16, u16)> {
        if self.app.input.mode == Mode::Command {
            return None;
        }
        if self.cur_row >= self.first_row && self.cur_row < self.first_row + self.visible {
            let inner = self.app.input_text_area;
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

/// The quiet row under the composer. The Default theme shows the status and
/// the chat totals; the Modern theme shows the session line that the Default
/// theme keeps above the chat (there is no title bar there), with the totals
/// on the right. A message (an error, a scroll position) takes the left end
/// in its place.
pub struct StatusBar<'a> {
    pub app: &'a App,
}

impl StatusBar<'_> {
    /// `Some(pos)` when the `:` command line is open: where the cursor goes.
    pub fn render(&mut self, f: &mut Frame, area: Rect) -> Option<(u16, u16)> {
        let theme = theme::current();
        let (status, is_err) = self.app.status_line();
        let mut status_line = status;
        if self.app.scroll > 0 {
            status_line = if status_line.is_empty() {
                format!("\u{2193} {} lines below", self.app.scroll)
            } else {
                format!(
                    "\u{2193} {} lines below  \u{b7}  {}",
                    self.app.scroll, status_line
                )
            };
        }
        // The `:` command line takes over this row while it is open.
        if self.app.input.mode == Mode::Command {
            let w = area.width as usize;
            // Keep the end of a long command in view (one column for the ':').
            let mut shown_cmd: Vec<char> = Vec::new();
            let mut used = 0usize;
            for c in self.app.input.command_text().chars().rev() {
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
            if let Some(l) = self.app.input.command_live() {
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
        } = self.app.stats;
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
        // The version shares the totals' end of the row in the Modern theme
        // (there is no title bar to put it on).
        let mut version = String::new();
        if theme.hint_row && status_line.is_empty() && !self.app.chat.is_one_shot() {
            // The Modern theme has no title bar above the chat: its session
            // line sits here instead, rail and all, leaving the right end to
            // the version and the totals.
            // The session line is sized for the totals alone; the version
            // joins them on the right only when there is slack (below), so
            // it never crowds the model out.
            let room = (area.width as usize)
                .saturating_sub(if 3 + stats_w <= area.width as usize {
                    stats_w + 3
                } else {
                    0
                });
            let title = TitleBar { app: self.app };
            let (line, ver) = title.modern_spans(theme, room);
            version = ver.first().map(|s| s.content.trim().to_string()).unwrap_or_default();
            left_w += line.iter().map(|s| cols_of(&s.content)).sum::<usize>();
            spans.extend(line);
        } else {
            // Messages (and the one-shot tag) line up with the composer's text.
            if theme.hint_row {
                spans.push(Span::raw("  "));
                left_w += 2;
            }
            if self.app.chat.is_one_shot() {
                let tag = if theme.hint_row {
                    "one-shot"
                } else {
                    "ONE SHOT MODE"
                };
                left_w += cols_of(tag);
                let style = if theme.hint_row {
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.muted)
                };
                spans.push(Span::styled(tag, style));
                if !status_line.is_empty() {
                    let sep = "  \u{b7}  ";
                    left_w += cols_of(sep);
                    let color = if theme.hint_row {
                        theme.faint
                    } else {
                        theme.muted
                    };
                    spans.push(Span::styled(sep, Style::default().fg(color)));
                }
            }
            left_w += cols_of(&status_line);
            spans.push(Span::styled(
                status_line,
                if is_err {
                    Style::default().fg(theme.error)
                } else {
                    Style::default().fg(theme.muted)
                },
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), area);

        // The totals on the right of the same row, when there is room (the
        // version first, when the Modern session line left room for it).
        let right = if version.is_empty() {
            stats.clone()
        } else {
            format!("{version} \u{b7} {stats}")
        };
        let right = if left_w + 3 + cols_of(&right) <= area.width as usize {
            right
        } else {
            // No room for the version beside the totals: the totals stay.
            stats.clone()
        };
        if left_w + 3 + cols_of(&right) <= area.width as usize {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    right,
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
pub fn draw_chat(f: &mut Frame, app: &mut App) -> ChatAreas {
    let area = f.area();
    // Small screens: narrow ones get shorter buttons and a shorter title bar,
    // short ones a flat "Card save" button and a smaller input box.
    let narrow = area.width < 44;
    let short = area.height < 16;

    let mut input = InputBox::new(app, area.width, area.height, narrow, short);
    let input_h = input.height();
    if theme::current().frame == ThemeFrame::Composer {
        // No title bar: the session line is drawn by `StatusBar` right under
        // the composer (the panel's half-height bottom padding is the only
        // spacing between them), so the messages get the top of the screen.
        let chunks = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .split(area);
        let mut messages = MessageView {
            app: &mut *input.app,
        };
        messages.render(f, chunks[0]);
        input.render(f, chunks[1]);
        let input_cursor = input.cursor();
        let input_area = input.app.input_area;
        let mut status = StatusBar { app: &*input.app };
        let cmd_cursor = status.render(f, chunks[2]);
        return ChatAreas {
            modal: modal_area(chunks[0]),
            input_area,
            menu_top: chunks[0].y,
            input_cursor,
            cmd_cursor,
        };
    }
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .split(area);

    let mut title = TitleBar { app: &*input.app };
    title.render(f, chunks[0]);
    let mut messages = MessageView {
        app: &mut *input.app,
    };
    messages.render(f, chunks[1]);
    input.render(f, chunks[2]);
    let input_cursor = input.cursor();
    let input_area = input.app.input_area;
    let mut status = StatusBar { app: &*input.app };
    let cmd_cursor = status.render(f, chunks[3]);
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
