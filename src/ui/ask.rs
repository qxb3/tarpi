//! The inline `ask` prompt drawn in place of the chat input box.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use super::frame::AskBoxRender;
use super::text::{char_width, cols_of, fit_cols, wrap_rows};
use super::widgets::{Button, Component};
use crate::app::Layout;
use crate::theme::{self, Theme};
use crate::toolask::PendingAsk;

struct Row {
    line: Line<'static>,
    item: Option<usize>,
    custom_cursor: Option<usize>,
}

impl Row {
    fn plain(line: Line<'static>) -> Row {
        Row {
            line,
            item: None,
            custom_cursor: None,
        }
    }
}

pub struct AskBox<'a> {
    ask: &'a PendingAsk,
    theme: Theme,
    rows: Vec<Row>,
    visible: usize,
    scroll: usize,
    inner_w: usize,
}

fn slice_cols(chars: &[char]) -> usize {
    chars.iter().map(|&c| char_width(c)).sum()
}

/// Model text in one row: newlines and control characters become spaces.
fn single_line(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A possibly multi-line question, wrapping each paragraph to `width`.
fn question_rows(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for raw in text.split('\n') {
        let clean: String = raw
            .chars()
            .map(|c| if c == '\t' || c.is_control() { ' ' } else { c })
            .collect();
        let clean = clean.trim();
        if clean.is_empty() {
            rows.push(String::new());
        } else {
            rows.extend(wrap_rows(clean, width));
        }
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

/// The custom-answer row: a placeholder when it is only a menu item, or the
/// live text field (with the cursor column) while it is being typed in.
fn custom_row(
    ask: &PendingAsk,
    selected: bool,
    inner_w: usize,
    theme: Theme,
) -> (Line<'static>, Option<usize>) {
    let arrow = if selected { "\u{25b8} " } else { "  " };
    let pencil = "\u{270e} ";
    let prefix_w = cols_of(arrow) + cols_of(pencil);
    if !ask.custom_active {
        let text = if ask.custom.text.trim().is_empty() {
            "Custom answer\u{2026}".to_string()
        } else {
            format!("Custom answer: {}", ask.custom.text.trim())
        };
        let full = fit_cols(&format!("{arrow}{pencil}{text}"), inner_w);
        let style = if selected {
            theme.menu_selected()
        } else {
            theme.muted_style()
        };
        return (Line::from(Span::styled(full, style)), None);
    }
    let chars: Vec<char> = ask.custom.text.chars().collect();
    let cursor = ask.custom.cursor.min(chars.len());
    let avail = inner_w.saturating_sub(prefix_w).max(1);
    let mut start = 0usize;
    while start < cursor && slice_cols(&chars[start..cursor]) >= avail {
        start += 1;
    }
    let mut shown = String::new();
    let mut used = 0usize;
    for &c in &chars[start..] {
        let w = char_width(c);
        if used + w > avail {
            break;
        }
        shown.push(c);
        used += w;
    }
    let cursor_col = (prefix_w + slice_cols(&chars[start..cursor])).min(inner_w.saturating_sub(1));
    let line = if chars.is_empty() {
        Line::from(vec![
            Span::styled(arrow.to_string(), Style::default().fg(theme.accent)),
            Span::styled(pencil.to_string(), Style::default().fg(theme.muted)),
            Span::styled(
                fit_cols("type your answer\u{2026}", avail),
                Style::default().fg(theme.muted),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(arrow.to_string(), Style::default().fg(theme.accent)),
            Span::styled(pencil.to_string(), Style::default().fg(theme.muted)),
            Span::raw(shown),
        ])
    };
    (line, Some(cursor_col))
}

impl<'a> AskBox<'a> {
    pub fn new(ask: &'a PendingAsk, width: u16, height: u16) -> AskBox<'a> {
        let theme = theme::current();
        let inner_w = width.saturating_sub(2).max(1) as usize;
        let max_inner = height.saturating_sub(5).clamp(1, 16) as usize;
        let mut rows: Vec<Row> = Vec::new();
        let title = fit_cols(&single_line(&ask.request.title), inner_w);
        rows.push(Row::plain(Line::from(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))));
        for line in question_rows(&ask.request.question, inner_w) {
            rows.push(Row::plain(Line::from(Span::raw(line))));
        }
        rows.push(Row::plain(Line::from("")));
        let mut selected_row = 0usize;
        for (i, choice) in ask.request.choices.iter().enumerate() {
            let selected = ask.selected == i;
            let arrow = if selected { "\u{25b8} " } else { "  " };
            let choice = single_line(choice);
            let text = fit_cols(&format!("{arrow}{}. {}", i + 1, choice), inner_w);
            let style = if selected {
                theme.menu_selected()
            } else {
                Style::default().fg(theme.fg)
            };
            if selected {
                selected_row = rows.len();
            }
            rows.push(Row {
                line: Line::from(Span::styled(text, style)),
                item: Some(i),
                custom_cursor: None,
            });
        }
        if ask.request.allow_custom {
            let idx = ask.request.choices.len();
            let selected = ask.selected == idx;
            let (line, cursor) = custom_row(ask, selected, inner_w, theme);
            if selected {
                selected_row = rows.len();
            }
            rows.push(Row {
                line,
                item: Some(idx),
                custom_cursor: cursor,
            });
        }
        let hint = if ask.custom_active {
            " type your answer \u{b7} Enter submit \u{b7} Esc cancel "
        } else if ask.request.allow_custom {
            " \u{2191}/\u{2193} choose \u{b7} Enter select \u{b7} Esc cancel "
        } else {
            " \u{2191}/\u{2193} choose \u{b7} Enter answer \u{b7} Esc cancel "
        };
        rows.push(Row::plain(Line::from(Span::styled(
            fit_cols(hint, inner_w),
            theme.hint_style(),
        ))));
        let total = rows.len();
        let visible = total.min(max_inner).max(1);
        let scroll = if total > visible {
            selected_row
                .saturating_sub(visible.saturating_sub(1))
                .min(total - visible)
        } else {
            0
        };
        AskBox {
            ask,
            theme,
            rows,
            visible,
            scroll,
            inner_w,
        }
    }

    pub fn height(&self) -> u16 {
        self.visible as u16 + 2
    }

    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        layout: &mut Layout,
    ) -> (Option<(u16, u16)>, AskBoxRender) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(self.theme.border)
            .border_style(self.theme.window_border(true));
        let text_area = self.theme.input_inner(area);
        f.render_widget(block, area);
        layout.input_area = area;
        layout.input_text_area = text_area;
        layout.input_rows = (self.rows.len(), self.visible);
        layout.input_first_row = self.scroll;
        layout.input_w = self.inner_w;
        layout.send_btn = Rect::default();
        layout.card_btn = Rect::default();
        let mut out = AskBoxRender::default();
        let mut cursor = None;
        let end = (self.scroll + self.visible).min(self.rows.len());
        for (screen_i, row_idx) in (self.scroll..end).enumerate() {
            let y = text_area.y + screen_i as u16;
            if y >= area.y + area.height.saturating_sub(1) {
                break;
            }
            let rect = Rect::new(text_area.x, y, text_area.width, 1);
            let row = &self.rows[row_idx];
            if let Some(item) = row.item {
                let selected = self.ask.selected == item;
                let mut button = Button::row(row.line.clone()).selected(selected);
                button.render(f, rect);
                out.rows.push((rect, item));
            } else {
                f.render_widget(Paragraph::new(row.line.clone()), rect);
            }
            if let Some(col) = row.custom_cursor {
                let x = text_area.x + (col as u16).min(text_area.width.saturating_sub(1));
                cursor = Some((x, y));
            }
        }
        (cursor, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_text_is_sanitized_for_display() {
        assert_eq!(single_line("Pick \n a\tpath\u{7}"), "Pick a path");
        assert_eq!(
            question_rows("First line\n\nSecond\tline", 40),
            vec!["First line", "", "Second line"]
        );
    }
}
