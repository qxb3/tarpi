//! The pieces every screen is built from: the `Component` trait, the panel
//! (a border all the way around), the buttons next to the input box, and
//! the rows of the list menus.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::text::{cols_of, fit_cols};
use crate::theme::{self, Theme};

/// A piece of a screen: it draws itself into `area`, and may record in the app
/// where things went (for clicks). Everything on the chat screen is one.
pub trait Component {
    fn render(&mut self, f: &mut Frame, area: Rect);
}

/// A window: a plain border all the way around in the accent colour, with
/// the title on its top edge and the hints on its bottom edge.
pub struct Panel {
    title: Option<Line<'static>>,
    bottom: Option<Line<'static>>,
}

impl Panel {
    /// A panel with a title on its top edge.
    pub fn new(title: impl Into<String>) -> Panel {
        Panel {
            title: Some(Line::from(format!(" {} ", title.into().to_uppercase()))),
            bottom: None,
        }
    }

    /// A panel without a title.
    pub fn plain() -> Panel {
        Panel {
            title: None,
            bottom: None,
        }
    }

    /// The title line as built by the caller (styled spans, tabs, ...).
    pub fn title_line(mut self, line: Line<'static>) -> Panel {
        self.title = Some(line);
        self
    }

    /// The line on the bottom edge (the keys of the window).
    pub fn bottom_line(mut self, line: Line<'static>) -> Panel {
        self.bottom = Some(line);
        self
    }

    /// Draw the window's chrome into `rect` and return the room left for its
    /// content: a border all the way around.
    pub fn frame(&self, f: &mut Frame, rect: Rect, theme: Theme) -> Rect {
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(theme.border)
            .border_style(
                Style::default().fg(theme.window_border(true).fg.unwrap_or(theme.accent)),
            );
        if let Some(t) = &self.title {
            block = block.title(t.clone());
        }
        if let Some(b) = &self.bottom {
            block = block.title_bottom(b.clone());
        }
        let inner = block.inner(rect);
        // The border does not paint its inside: wipe the chat behind it first.
        f.render_widget(Clear, rect);
        f.render_widget(block, rect);
        inner
    }
}

/// The name of one of the separate screens (`/api`, `/formatting`, `/lore`)
/// on its first row: a filled badge.
pub fn screen_title(theme: Theme, name: &str) -> Span<'static> {
    let name = name.to_uppercase();
    Span::styled(
        format!(" {name} "),
        Style::default().fg(theme.badge_fg).bg(theme.badge_bg),
    )
}

/// A window of one of the separate screens: a box with its title on the
/// border. Returns the room for the content.
pub fn screen_panel(
    f: &mut Frame,
    area: Rect,
    title: &str,
    focused: bool,
) -> Rect {
    let theme = theme::current();
    let title = title.to_uppercase();
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border)
        .border_style(Style::default().fg(if focused {
            theme.accent
        } else {
            theme.muted
        }));
    if !title.is_empty() {
        block = block.title(format!(" {title} "));
    }
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    inner
}

/// A one-row button: the label centred on a coloured background.
pub fn draw_flat_button(f: &mut Frame, area: Rect, label: &str, color: ratatui::style::Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = theme::current();
    let text = if cols_of(label) <= area.width as usize {
        format!("{:^1$}", label, area.width as usize)
    } else {
        fit_cols(label, area.width as usize)
    };
    f.render_widget(
        Paragraph::new(text).style(theme.button_style(color)),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

/// A bordered button with its label centred, or a flat one-line button
/// when the area is too short for a border.
pub fn draw_button(f: &mut Frame, area: Rect, label: &str, color: ratatui::style::Color) {
    let theme = theme::current();
    if area.height < 3 {
        let y = area.y + area.height.saturating_sub(1) / 2;
        draw_flat_button(f, Rect::new(area.x, y, area.width, 1), label, color);
        return;
    }
    let rows = area.height.saturating_sub(2) as usize;
    let lines: Vec<Line<'static>> = (0..rows)
        .map(|r| {
            if r == rows / 2 {
                Line::from(Span::styled(label.to_string(), theme.button_style(color)))
            } else {
                Line::from("")
            }
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(theme.border)
                .border_style(Style::default().fg(color)),
        ),
        area,
    );
}

/// Draw one entry of a list menu: the label in its column, the hint after it,
/// and the whole row filled in when it is selected. `label_w` is the widest
/// label in the menu, so the hints line up.
pub fn menu_line(
    label: &str,
    hint: &str,
    color: ratatui::style::Color,
    label_w: usize,
    inner_w: usize,
    selected: bool,
    theme: Theme,
) -> Line<'static> {
    let (name_style, hint_style) = if selected {
        let s = theme.menu_selected();
        (s, s)
    } else {
        (Style::default().fg(color), Style::default().fg(theme.muted))
    };
    let name_txt = fit_cols(&format!(" {label}"), inner_w);
    let left = cols_of(&name_txt);
    // Pad the label column so the hints line up.
    let pad = (1 + label_w + 2).saturating_sub(left);
    let hint_room = inner_w.saturating_sub(left + pad);
    let hint_txt = fit_cols(hint, hint_room);
    let used = left + pad + cols_of(&hint_txt);
    let mut spans = vec![
        Span::styled(name_txt, name_style),
        Span::styled(
            " ".repeat(pad.min(inner_w.saturating_sub(left))),
            hint_style,
        ),
        Span::styled(hint_txt, hint_style),
    ];
    if selected && used < inner_w {
        // The highlight runs to the right edge.
        spans.push(Span::styled(" ".repeat(inner_w - used), hint_style));
    }
    Line::from(spans)
}

/// A row of dialog buttons: `(label, selected)` pairs, centred in `inner`, on
/// its last row. Returns the screen rectangle of each button.
pub fn dialog_buttons(f: &mut Frame, inner: Rect, labels: &[(&str, bool)]) -> Vec<Rect> {
    let theme = theme::current();
    let text_w: usize =
        labels.iter().map(|(l, _)| cols_of(l)).sum::<usize>() + 2 * labels.len().saturating_sub(1);
    let x0 = inner.x + inner.width.saturating_sub(text_w as u16) / 2;
    let y = inner.y + inner.height.saturating_sub(1);
    let mut spans: Vec<Span<'static>> =
        vec![Span::raw(" ".repeat(x0.saturating_sub(inner.x) as usize))];
    let mut rects = Vec::new();
    let mut x = x0;
    for (i, (label, on)) in labels.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
            x += 2;
        }
        let style = if *on {
            theme.highlight()
        } else {
            Style::default()
        };
        spans.push(Span::styled((*label).to_string(), style));
        rects.push(Rect::new(x, y, cols_of(label) as u16, 1).intersection(inner));
        x += cols_of(label) as u16;
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect::new(inner.x, y, inner.width, 1),
    );
    rects
}

/// The selection arrow before a list entry.
pub fn cursor(selected: bool) -> &'static str {
    if selected {
        "\u{25b8}"
    } else {
        " "
    }
}
