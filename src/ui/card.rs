//! The card form window: every field of a character card (and the other forms
//! that use the same editor: persona, system prompt, Author's Note, vector
//! memory, `/config`) as one scrollable form, with the focused field editable
//! and Cancel / Save at the bottom.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::editor::{comment_row, input_row, layout_input};
use super::text::{centered, fit_cols};
use super::widgets::{Component, Panel};
use crate::cardedit::{CardModal, Hit};
use crate::input::Mode;
use crate::theme;

/// The `/char` window: every field of the card as a scrollable form.
pub fn draw_card_modal(
    f: &mut Frame,
    area: Rect,
    m: &mut CardModal,
    spell: Option<&mut crate::spell::Checker>,
    rested: bool,
) {
    CardModalView {
        modal: m,
        spell,
        rested,
    }
    .render(f, area);
}

pub struct CardModalView<'a> {
    pub modal: &'a mut CardModal,
    pub spell: Option<&'a mut crate::spell::Checker>,
    pub rested: bool,
}

impl Component for CardModalView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let m = &mut *self.modal;
        let mut spell = self.spell.take();
        let rested = self.rested;
        // `area` is the space between the title bar and the input box, margin
        // included: the window fills its height, and its width on small screens.
        let w = if area.width < 60 {
            area.width
        } else {
            (area.width - 4).min(100)
        };
        let h = area.height;
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);

        let title: Line<'static> = match &m.tabs {
            // Page tabs in the title, like `/prompt`'s: the showing page
            // is highlighted, the rest plain.
            Some((labels, current)) => {
                let on = theme.menu_selected();
                let mut spans: Vec<Span<'static>> =
                    vec![Span::raw(format!(" {} ", m.title.to_uppercase()))];
                for (i, label) in labels.iter().enumerate() {
                    if i > 0 {
                        spans.push(Span::raw(" "));
                    }
                    let style = if i == *current { on } else { Style::default() };
                    spans.push(Span::styled(format!(" {label} "), style));
                }
                if m.dirty() {
                    spans.push(Span::raw(" (modified) "));
                }
                Line::from(spans)
            }
            None => {
                let t = if m.dirty() {
                    format!(" {} (modified) ", m.title.to_uppercase())
                } else {
                    format!(" {} ", m.title.to_uppercase())
                };
                Line::from(t)
            }
        };
        // Bottom edge: the vim mode (when vim modes are on) and the main keys.
        let mut bottom: Vec<Span<'static>> = Vec::new();
        let on_pick = m.pick_of(m.focus).is_some();
        if m.input.vim_enabled() && !on_pick {
            let (tag, color) = match m.input.mode {
                Mode::Insert => (" INSERT ", theme.success),
                Mode::Normal => (" NORMAL ", theme.special),
                Mode::Command => (" COMMAND ", theme.info),
                Mode::Visual => {
                    if m.input.visual_linewise() {
                        (" V-LINE ", theme.warning)
                    } else {
                        (" VISUAL ", theme.warning)
                    }
                }
            };
            // The tag sits on the window's bottom border, filled.
            let style = Style::default()
                .fg(theme.badge_fg)
                .bg(color)
                .add_modifier(Modifier::BOLD);
            bottom.push(Span::styled(tag, style));
        }
        let page_hint = if m.tabs.is_some() {
            "Tab page \u{b7} "
        } else {
            ""
        };
        let hint = if on_pick {
            format!(" \u{2190}/\u{2192} change \u{b7} \u{2191}/\u{2193} move \u{b7} {page_hint}Ctrl+S save \u{b7} Esc cancel ")
        } else {
            format!(" {page_hint}Ctrl+S save \u{b7} :wq save & close \u{b7} Esc cancel ")
        };
        bottom.push(Span::styled(hint, theme.hint_style()));
        let panel = Panel::plain()
            .title_line(title)
            .bottom_line(Line::from(bottom));
        let inner = panel.frame(f, rect, theme);
        if inner.height < 3 || inner.width < 16 {
            return;
        }

        // Body on top, one blank row, then the button row.
        let body = Rect::new(inner.x, inner.y, inner.width, inner.height - 2);
        let btn_y = inner.y + inner.height - 1;
        let btn_w = 12u16.min(inner.width / 2);
        m.cancel_btn = Rect::new(inner.x + 1, btn_y, btn_w, 1);
        m.save_btn = Rect::new(inner.x + inner.width - 1 - btn_w, btn_y, btn_w, 1);
        f.render_widget(
            Paragraph::new(format!("{:^1$}", "Cancel", btn_w as usize))
                .style(theme.secondary_button()),
            m.cancel_btn,
        );
        f.render_widget(
            Paragraph::new(format!("{:^1$}", "Save", btn_w as usize))
                .style(theme.button_style(theme.success)),
            m.save_btn,
        );

        // One column of padding on the left, one spare column on the right so
        // that a cursor at the end of a full row still has a place.
        let live = m.input.command_live();
        // The `/config` window (one YAML field) shows line numbers in a gutter at
        // the left; the text, the cursor and clicks are all shifted by its width.
        let numbered = m.fields.len() == 1 && m.fields[0].key == "config";
        let base_w = (body.width as usize).saturating_sub(2).max(1);
        let gutter = if numbered {
            let n = live
                .as_ref()
                .and_then(|l| l.text.as_deref())
                .unwrap_or(m.fields[0].text.as_str())
                .split('\n')
                .count()
                .max(1);
            let g = n.to_string().len().max(2) + 1;
            // Too narrow for the numbers: leave them out.
            if base_w >= g + 12 {
                g
            } else {
                0
            }
        } else {
            0
        };
        let text_w = (base_w - gutter).max(1);
        m.text_w = text_w;
        m.text_x = body.x + 1 + gutter as u16;
        m.view_h = body.height as usize;

        let dim = Style::default().fg(theme.muted);
        // A `:s/pat/new` being typed: matches highlighted, and once the
        // replacement has begun, the text as it would look afterwards. It only
        // ever concerns the focused field: that is all the editor holds, so the
        // other fields are never touched.
        // The name typed into the Name field counts as spelled right elsewhere.
        if let Some(sp) = spell.as_deref_mut() {
            let name = m
                .fields
                .iter()
                .find(|x| x.key == "name")
                .map(|x| x.text.clone());
            sp.set_extra(&[name.as_deref().unwrap_or("")]);
        }
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut owners: Vec<(usize, Option<usize>)> = Vec::new();
        let mut cursor_line = 0usize;
        let mut cursor_col = 0usize;
        let mut cursor_row0 = false;
        let mut lineno = 0usize;

        for (i, fld) in m.fields.iter().enumerate() {
            let focused = i == m.focus;
            let head_style = if focused {
                theme.menu_selected()
            } else if fld.editable {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim.add_modifier(Modifier::BOLD)
            };
            // A row of choices (`/note`): the label and the value between arrows.
            if m.pick_of(i).is_some() {
                if focused {
                    cursor_line = lines.len();
                    cursor_row0 = false;
                }
                let value_style = if focused {
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {:<8} ", fld.label), head_style),
                    Span::raw("  "),
                    Span::styled(format!("\u{2039} {} \u{203a}", m.shown(i)), value_style),
                ]));
                owners.push((i, Some(0)));
                continue;
            }
            let mut head = vec![Span::styled(format!(" {} ", fld.label), head_style)];
            if !fld.editable {
                head.push(Span::styled("  (read only)".to_string(), dim));
            }
            lines.push(Line::from(head));
            owners.push((i, None));

            let preview: Option<String> = if focused {
                live.as_ref().and_then(|l| l.text.clone())
            } else {
                None
            };
            let view: &str = preview.as_deref().unwrap_or(fld.text.as_str());
            let notes = if m.comments {
                crate::cardedit::comment_ranges(view)
            } else {
                Vec::new()
            };
            // `{{char}}`, `{{user}}` and the other template macros are drawn
            // in the primary colour, in every field.
            let macros = super::text::macro_ranges(&view.chars().collect::<Vec<_>>());
            let found: &[(usize, usize)] = if focused {
                live.as_ref().map_or(&[], |l| l.marks.as_slice())
            } else {
                &[]
            };
            let cur = if focused {
                m.input.cursor.min(view.chars().count())
            } else {
                0
            };
            let (rows, (crow, ccol), starts) = layout_input(view, cur, text_w);
            // Misspelled words of editable fields (not the Name, which is free
            // text), except while a `:s` preview is shown. The word being typed
            // in the focused field (INSERT mode) is left alone.
            let spell_it = fld.editable
                && fld.key != "name"
                && preview.is_none()
                && !(focused && live.is_some());
            let misspelled: Vec<(usize, usize)> = match spell.as_deref_mut() {
                Some(sp) if spell_it => {
                    let typing =
                        (focused && m.input.mode == Mode::Insert && !rested).then_some(cur);
                    sp.marks_typing(view, typing)
                }
                _ => Vec::new(),
            };
            // The focused field is drawn with the chat box's row renderer, so a
            // VISUAL selection shows highlighted.
            let chars: Vec<char> = if focused || !misspelled.is_empty() {
                view.chars().collect()
            } else {
                Vec::new()
            };
            let sel = if focused { m.input.selection() } else { None };
            if fld.text.is_empty() && !focused {
                lines.push(Line::from(Span::styled("(empty)".to_string(), dim)));
                owners.push((i, Some(0)));
            } else {
                let style = if fld.editable {
                    Style::default()
                } else {
                    Style::default().fg(theme.soft)
                };
                let vchars: Vec<char> = if gutter > 0 {
                    view.chars().collect()
                } else {
                    Vec::new()
                };
                for (r, row) in rows.iter().enumerate() {
                    if focused && r == crow {
                        cursor_line = lines.len();
                        cursor_col = ccol;
                        cursor_row0 = r == 0;
                    }
                    // Line number on the first row of each line; the rows a long
                    // line wraps onto get a blank gutter.
                    let num: Option<Span<'static>> = if gutter > 0 {
                        let st = starts[r];
                        let first = st == 0 || vchars.get(st - 1) == Some(&'\n');
                        Some(if first {
                            lineno += 1;
                            Span::styled(format!("{:>1$} ", lineno, gutter - 1), dim)
                        } else {
                            Span::raw(" ".repeat(gutter))
                        })
                    } else {
                        None
                    };
                    let before = lines.len();
                    if focused || !misspelled.is_empty() {
                        lines.push(input_row(
                            row,
                            starts[r],
                            &chars,
                            sel,
                            found,
                            preview.is_some(),
                            &misspelled,
                            &notes,
                        ));
                    } else {
                        lines.push(comment_row(row, starts[r], style, &notes, &macros));
                    }
                    if let Some(n) = num {
                        lines[before].spans.insert(0, n);
                    }
                    owners.push((i, Some(r)));
                }
            }
            lines.push(Line::from(""));
            owners.push((i, None));
        }

        // Keep the cursor in view (not while the wheel is scrolling), and the
        // scroll position inside the form.
        let view_h = m.view_h;
        let total = lines.len();
        let max_scroll = total.saturating_sub(view_h);
        if m.follow && view_h > 0 {
            // Show the field's title with its first row.
            let want = if cursor_row0 {
                cursor_line.saturating_sub(1)
            } else {
                cursor_line
            };
            if want < m.scroll {
                m.scroll = want;
            } else if cursor_line >= m.scroll + view_h {
                m.scroll = cursor_line + 1 - view_h;
            }
        }
        m.scroll = m.scroll.min(max_scroll);

        let end = (m.scroll + view_h).min(total);
        let visible: Vec<Line<'static>> = lines[m.scroll..end].to_vec();
        m.hits.clear();
        for (k, (field, row)) in owners[m.scroll..end].iter().enumerate() {
            m.hits.push(Hit {
                y: body.y + k as u16,
                field: *field,
                row: *row,
            });
        }
        let text_area = Rect::new(body.x + 1, body.y, body.width - 1, body.height);
        f.render_widget(Paragraph::new(visible), text_area);

        // The row above the buttons: the `:` command line, or a message.
        let note_rect = Rect::new(inner.x, inner.y + inner.height - 2, inner.width, 1);
        let mut cmd_cursor: Option<(u16, u16)> = None;
        if m.input.mode == Mode::Command {
            let cs: Vec<char> = m.input.command_text().chars().collect();
            let keep = (inner.width as usize).saturating_sub(2);
            let shown: String = cs[cs.len().saturating_sub(keep)..].iter().collect();
            let used = shown.chars().count();
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", Style::default().fg(theme.info)),
                    Span::raw(shown),
                ])),
                note_rect,
            );
            cmd_cursor = Some((note_rect.x + 1 + used as u16, note_rect.y));
            // Right side: which field this applies to, and how many matches.
            if let Some(l) = &live {
                let n = match l.count {
                    0 => "no match".to_string(),
                    1 => "1 match".to_string(),
                    n => format!("{n} matches"),
                };
                let info = format!("{}: {}", m.fields[m.focus].label, n);
                let iw = info.chars().count();
                if used + 2 + iw + 2 <= inner.width as usize {
                    let color = if l.count == 0 {
                        theme.error
                    } else {
                        theme.warning
                    };
                    f.render_widget(
                        Paragraph::new(Line::from(Span::styled(info, Style::default().fg(color))))
                            .alignment(ratatui::layout::Alignment::Right),
                        note_rect,
                    );
                }
            }
        } else if !m.note.is_empty() {
            let color = if m.note_err { theme.error } else { theme.muted };
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(&format!(" {}", m.note), inner.width as usize),
                    Style::default().fg(color),
                )),
                note_rect,
            );
        }

        m.cursor_xy = None;
        if let Some(pos) = cmd_cursor {
            f.set_cursor_position(pos);
        } else if !on_pick && cursor_line >= m.scroll && cursor_line < end {
            let pos = (
                m.text_x + cursor_col as u16,
                body.y + (cursor_line - m.scroll) as u16,
            );
            f.set_cursor_position(pos);
            m.cursor_xy = Some(pos);
        }
    }
}
