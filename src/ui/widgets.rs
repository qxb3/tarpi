//! The pieces every screen is built from: the `Component` trait, the panel
//! (a border all the way around), the buttons next to the input box, and
//! the rows of the list menus.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Style};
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


/// Full-screen modal wash: clear the whole screen and tint it with the
/// terminal-derived surface so nothing behind the modal (chat, transcript,
/// composer or manager) can show through. When the terminal did not report
/// its background, clearing to the terminal's own default is the wash.
pub fn modal_backdrop(f: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = theme::current();
    f.render_widget(Clear, area);
    if theme.surface != Color::Reset {
        let row = Line::from(" ".repeat(area.width as usize));
        let rows: Vec<Line<'static>> = (0..area.height).map(|_| row.clone()).collect();
        f.render_widget(
            Paragraph::new(rows).style(Style::default().bg(theme.surface)),
            area,
        );
    }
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
            title: Some(Line::from(format!(" {} ", title.into()))),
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
            .border_style(theme.window_border(true));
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

/// A window of one of the separate screens: a box with its title on the
/// border. Returns the room for the content.
pub fn screen_panel(
    f: &mut Frame,
    area: Rect,
    title: &str,
    focused: bool,
) -> Rect {
    let theme = theme::current();
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border)
        .border_style(theme.window_border(focused));
    if !title.is_empty() {
        block = block.title(format!(" {title} "));
    }
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    inner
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
    // One quiet selection language everywhere: a `›` marker and accent/bold
    // label; no filled row. Hints and details stay muted.
    let marker = selection_marker(selected);
    let name_style = if selected {
        theme.menu_selected()
    } else if color == theme.accent {
        Style::default().fg(theme.fg)
    } else {
        Style::default().fg(color)
    };
    let hint_style = Style::default().fg(theme.muted);
    let name_txt = fit_cols(&format!("{marker} {label}"), inner_w);
    let left = cols_of(&name_txt);
    // Pad the label column so the hints line up.
    let pad = (2 + label_w + 2).saturating_sub(left);
    let hint_room = inner_w.saturating_sub(left + pad);
    let hint_txt = fit_cols(hint, hint_room);
    Line::from(vec![
        Span::styled(name_txt, name_style),
        Span::styled(" ".repeat(pad.min(inner_w.saturating_sub(left))), hint_style),
        Span::styled(hint_txt, hint_style),
    ])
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
            theme.menu_selected()
        } else {
            Style::default().fg(theme.muted)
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
    selection_marker(selected)
}

/// The single list selection marker.
pub fn selection_marker(selected: bool) -> &'static str {
    if selected {
        "\u{203a}"
    } else {
        " "
    }
}

/// Shared status/footer line: left text, optional right-aligned note.
/// Returns the columns taken by the left spans (for mouse hit zones).
pub fn render_status_line(
    f: &mut Frame,
    area: Rect,
    left: Vec<Span<'static>>,
    right: Option<Span<'static>>,
) -> usize {
    render_line(f, area, left, right.into_iter().collect())
}

/// A quiet one-row bar: left-aligned spans and right-aligned spans, with the
/// right side shown only when it fits without overlapping the left.
pub fn render_line(
    f: &mut Frame,
    area: Rect,
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
) -> usize {
    let left_w: usize = left.iter().map(|s| cols_of(&s.content)).sum();
    f.render_widget(Paragraph::new(Line::from(left)), area);
    let rw: usize = right.iter().map(|s| cols_of(&s.content)).sum();
    if rw > 0 && left_w + 3 + rw <= area.width as usize {
        f.render_widget(
            Paragraph::new(Line::from(right)).alignment(Alignment::Right),
            area,
        );
    }
    left_w
}
