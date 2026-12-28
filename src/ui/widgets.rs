//! The pieces every screen is built from: the `Component` trait, the panel
//! (a border all the way around), the buttons next to the input box, and
//! the rows of the list menus.

use ratatui::layout::{Alignment, Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use super::text::{char_width, cols_of, fit_cols};
use crate::theme::{self, Theme};

/// A piece of a screen: it draws itself into `area`, and may record in the app
/// where things went (for clicks). Everything on the chat screen is one.
pub trait Component {
    fn render(&mut self, f: &mut Frame, area: Rect);
}

/// Whether a pointer at `pointer` is over `rect`.
pub fn is_hovered(rect: Rect, pointer: Option<Position>) -> bool {
    pointer.is_some_and(|p| rect.contains(p))
}

enum ButtonContent<'a> {
    Label(&'a str),
    Row(Line<'static>),
}

/// One button: a label with a primary or secondary tone, optional keyboard
/// selection, and a hover highlight when the pointer is over it. Every button
/// and clickable row on the chat screen, its windows and the manager screens is
/// drawn through this component so the hover look stays the same everywhere.
pub struct Button<'a> {
    content: ButtonContent<'a>,
    primary: Option<Color>,
    selected: bool,
    hovered: bool,
    align: Alignment,
}

impl<'a> Button<'a> {
    /// A quiet secondary button (dim when idle, selected or hovered shows the
    /// accent colour).
    pub fn secondary(label: &'a str) -> Button<'a> {
        Button {
            content: ButtonContent::Label(label),
            primary: None,
            selected: false,
            hovered: false,
            align: Alignment::Left,
        }
    }

    /// A principal action button in `color` (Send, Save, ...).
    pub fn primary(label: &'a str, color: Color) -> Button<'a> {
        Button {
            content: ButtonContent::Label(label),
            primary: Some(color),
            selected: false,
            hovered: false,
            align: Alignment::Left,
        }
    }

    /// A clickable list/form row rendered from an already styled line. Hover
    /// inverts the whole row uniformly so every clickable element gives the
    /// same cue.
    pub fn row(line: Line<'static>) -> Button<'a> {
        Button {
            content: ButtonContent::Row(line),
            primary: None,
            selected: false,
            hovered: false,
            align: Alignment::Left,
        }
    }

    /// The button is the one the keyboard (Enter / arrows) acts on.
    pub fn selected(mut self, on: bool) -> Button<'a> {
        self.selected = on;
        self
    }

    /// The pointer is over this button.
    pub fn hovered(mut self, on: bool) -> Button<'a> {
        self.hovered = on;
        self
    }

    /// How the label sits inside the button's rectangle.
    pub fn align(mut self, align: Alignment) -> Button<'a> {
        self.align = align;
        self
    }

    /// The label's style in the current state.
    pub fn style(&self, theme: Theme) -> Style {
        let base = if self.selected {
            theme.menu_selected()
        } else if let Some(color) = self.primary {
            theme.button_style(color)
        } else if self.hovered {
            theme.menu_selected()
        } else {
            theme.secondary_button()
        };
        if self.hovered {
            theme.button_hover(base)
        } else {
            base
        }
    }

    fn padded(&self, label: &str, width: usize) -> String {
        let clipped = fit_cols(label, width);
        let room = width.saturating_sub(cols_of(&clipped));
        let left = match self.align {
            Alignment::Left => 0,
            Alignment::Right => room,
            _ => room / 2,
        };
        let right = room.saturating_sub(left);
        format!("{}{}{}", " ".repeat(left), clipped, " ".repeat(right))
    }

    fn render_line(&self, width: usize, theme: Theme) -> Line<'static> {
        match &self.content {
            ButtonContent::Label(label) => {
                Line::from(Span::styled(self.padded(label, width), self.style(theme)))
            }
            ButtonContent::Row(line) => {
                if self.selected || self.hovered {
                    let raw: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    let shown = fit_cols(&raw, width);
                    let pad = width.saturating_sub(cols_of(&shown));
                    Line::from(Span::styled(
                        format!("{}{}", shown, " ".repeat(pad)),
                        theme.row_selected(),
                    ))
                } else {
                    line.clone()
                }
            }
        }
    }
}

impl Component for Button<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let theme = theme::current();
        let line = self.render_line(area.width as usize, theme);
        let area = Rect::new(area.x, area.y, area.width, 1);
        f.render_widget(Paragraph::new(line), area);
    }
}

/// Full-screen modal backdrop: clear the whole screen so nothing behind the
/// modal (chat, transcript, composer or manager) can show through. It keeps
/// the terminal's default background, the same background every modal window
/// uses inside its frame.
pub fn modal_backdrop(f: &mut Frame, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    f.render_widget(Clear, area);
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
pub fn screen_panel(f: &mut Frame, area: Rect, title: &str, focused: bool) -> Rect {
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
    // Vertical list rows are selected by the shared row highlight; there is
    // no cursor glyph. Hints and details stay muted.
    let name_style = if selected {
        theme.menu_selected()
    } else if color == theme.accent {
        Style::default().fg(theme.fg)
    } else {
        Style::default().fg(color)
    };
    let hint_style = Style::default().fg(theme.muted);
    let name_txt = fit_cols(&format!("  {label}"), inner_w);
    let left = cols_of(&name_txt);
    // Pad the label column so the hints line up.
    let pad = (2 + label_w + 2).saturating_sub(left);
    let hint_room = inner_w.saturating_sub(left + pad);
    let hint_txt = fit_cols(hint, hint_room);
    Line::from(vec![
        Span::styled(name_txt, name_style),
        Span::styled(
            " ".repeat(pad.min(inner_w.saturating_sub(left))),
            hint_style,
        ),
        Span::styled(hint_txt, hint_style),
    ])
}

/// A row of dialog buttons: `(label, selected)` pairs, centred in `inner`, on
/// its last row. Returns the screen rectangle of each button.
pub fn dialog_buttons(
    f: &mut Frame,
    inner: Rect,
    labels: &[(&str, bool)],
    hover: Option<Position>,
) -> Vec<Rect> {
    let text_w: usize =
        labels.iter().map(|(l, _)| cols_of(l)).sum::<usize>() + 2 * labels.len().saturating_sub(1);
    let x0 = inner.x + inner.width.saturating_sub(text_w as u16) / 2;
    let y = inner.y + inner.height.saturating_sub(1);
    let mut rects = Vec::new();
    let mut x = x0;
    for (i, (label, on)) in labels.iter().enumerate() {
        if i > 0 {
            x += 2;
        }
        let rect = Rect::new(x, y, cols_of(label) as u16, 1).intersection(inner);
        let mut button = Button::secondary(label)
            .selected(*on)
            .hovered(is_hovered(rect, hover));
        button.render(f, rect);
        rects.push(rect);
        x += cols_of(label) as u16;
    }
    rects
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
/// right side shown right-aligned beside the left — truncated with an
/// ellipsis when it does not fully fit (instead of vanishing), and hidden
/// only when fewer than 4 columns are free for it.
pub fn render_line(
    f: &mut Frame,
    area: Rect,
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
) -> usize {
    let left_w: usize = left.iter().map(|s| cols_of(&s.content)).sum();
    f.render_widget(Paragraph::new(Line::from(left)), area);
    let rw: usize = right.iter().map(|s| cols_of(&s.content)).sum();
    if rw > 0 {
        let avail = (area.width as usize).saturating_sub(left_w + 3);
        if avail >= 4 {
            let shown = truncate_spans(right, avail);
            f.render_widget(
                Paragraph::new(Line::from(shown)).alignment(Alignment::Right),
                area,
            );
        }
    }
    left_w
}

/// `spans` cut to at most `max_cols` display columns (the last column an
/// ellipsis when anything was dropped), keeping per-span styles.
fn truncate_spans(spans: Vec<Span<'static>>, max_cols: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(|s| cols_of(&s.content)).sum();
    if total <= max_cols {
        return spans;
    }
    let budget = max_cols.saturating_sub(1);
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let mut last_style = Style::default();
    'spans: for span in spans {
        if used >= budget {
            break;
        }
        let mut text = String::new();
        let mut full = false;
        for c in span.content.chars() {
            let cw = char_width(c);
            if used + cw > budget {
                full = true;
                break;
            }
            text.push(c);
            used += cw;
        }
        if !text.is_empty() {
            last_style = span.style;
            out.push(Span::styled(text, span.style));
        }
        if full {
            break 'spans;
        }
    }
    out.push(Span::styled("\u{2026}", last_style));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    #[test]
    fn button_hover_highlights_secondary_and_primary_actions() {
        let t = Theme::default_theme();
        let idle = Button::secondary("Cancel").style(t);
        assert_eq!(idle, t.secondary_button());
        let hovered = Button::secondary("Cancel").hovered(true).style(t);
        assert_eq!(hovered, t.button_hover(t.menu_selected()));
        assert!(hovered.add_modifier.contains(Modifier::REVERSED));
        let primary = Button::primary("Save", t.success).hovered(true).style(t);
        assert_eq!(
            primary,
            t.button_hover(t.button_style(t.success)),
            "a primary button keeps its colour and gains the hover inversion"
        );
        let selected = Button::secondary("Yes")
            .selected(true)
            .hovered(true)
            .style(t);
        assert!(selected
            .add_modifier
            .contains(Modifier::REVERSED | Modifier::BOLD));
    }

    #[test]
    fn button_pads_its_label_across_the_whole_hit_area() {
        let b = Button::secondary("No").align(Alignment::Center);
        assert_eq!(b.padded("No", 6), "  No  ");
        let b = Button::secondary("Import").align(Alignment::Left);
        assert_eq!(b.padded("Import", 10), "Import    ");
    }

    #[test]
    fn render_line_truncates_a_long_right_side_instead_of_hiding_it() {
        let draw_row = |width: u16, right: &str| -> String {
            let backend = ratatui::backend::TestBackend::new(width, 1);
            let mut term = ratatui::Terminal::new(backend).unwrap();
            term.draw(|f| {
                render_line(
                    f,
                    f.area(),
                    vec![Span::raw(" Config / config.yaml")],
                    vec![Span::styled(
                        right.to_string(),
                        Style::default().fg(Color::Red),
                    )],
                );
            })
            .unwrap();
            let buf = term.backend().buffer().clone();
            (0..buf.area.width).map(|x| buf[(x, 0)].symbol()).collect()
        };
        let long = "unknown option(s): `editor.elative_line_numbers` (did you mean `relative_line_numbers`?) ";
        // At 80 cols the full right side cannot fit beside the title: it
        // is shown truncated with an ellipsis instead of vanishing.
        let row = draw_row(80, long);
        assert!(row.contains("unknown option(s):"), "{row:?}");
        assert!(row.contains('\u{2026}'), "truncated with ellipsis: {row:?}");
        assert!(row.contains("Config"), "{row:?}");
        // When it fits, it shows whole; when almost nothing is free, hidden.
        assert!(draw_row(120, long).contains("relative_line_numbers`?)"));
        assert!(!draw_row(24, long).contains("unknown"));
    }

    #[test]
    fn truncating_a_wide_char_stops_instead_of_skipping_to_later_spans() {
        let spans = vec![
            Span::raw("a\u{4e16}"),
            Span::styled("bc", Style::default().fg(Color::Red)),
        ];
        let shown = truncate_spans(spans, 3);
        let text: String = shown.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            text, "a\u{2026}",
            "wide char does not fit; later text is not pulled in"
        );
        assert_eq!(cols_of(&text), 2);
    }

    #[test]
    fn button_row_hover_inverts_the_whole_row() {
        let t = Theme::default_theme();
        let line = Line::from(vec![
            Span::raw("ab"),
            Span::styled("cd", Style::default().fg(t.muted)),
        ]);
        let idle = Button::row(line.clone()).render_line(5, t);
        assert_eq!(idle.spans.len(), 2, "the idle row keeps its own spans");
        let hovered = Button::row(line).hovered(true).render_line(5, t);
        let text: String = hovered.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "abcd ", "hover covers the full clickable row");
        assert_eq!(hovered.spans[0].style, t.button_hover(t.menu_selected()));
    }
}
