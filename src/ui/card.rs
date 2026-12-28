//! The card form window: every field of a character card (and the other forms
//! that use the same editor: persona, system prompt, Author's Note, vector
//! memory, `/config`) as one scrollable form, with the focused field editable
//! and Cancel / Save at the bottom.

use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::editor::{
    comment_row, gutter_number_style, input_row_styled, layout_input, layout_input_nowrap,
    line_number_display, logical_line_of, max_line_cols, nowrap_rows,
};
use super::frame::CardRender;
use super::text::{cols_of, fit_cols, tail_cols, text_styles};
use super::widgets::{is_hovered, render_status_line, Button, Component};
use crate::cardedit::{CardModal, Hit};
use crate::input::Mode;
use crate::theme;

/// Subtle form section a field belongs to (empty: no section label).
fn field_group(title: &str, key: &str) -> &'static str {
    match title {
        "character card" => match key {
            "" | "name" => "Identity",
            "description" | "personality" | "scenario" => "Character",
            "first_mes" | "alternate_greetings" | "mes_example" => "Greetings & examples",
            "system_prompt" | "post_history_instructions" => "Prompt",
            "depth_prompt" | "cn_depth" | "cn_role" => "Character's note",
            _ => "",
        },
        "persona" => match key {
            "name" | "title" => "Identity",
            _ => "Prompt",
        },
        "system prompt" => match key {
            "name" => "Identity",
            "content" => "Prompt",
            _ => "Placement",
        },
        "preset" => match key {
            "apply_samplers" => "Activation",
            "name" => "General",
            _ => "Prompt formats",
        },
        "preset block" => match key {
            "role" | "position" | "depth" | "order" => "Injection",
            _ => "Content",
        },
        "author's note" => match key {
            "note" => "Text",
            _ => "Placement",
        },
        "vector memory" => match key {
            "template" => "Template",
            _ => "Settings",
        },
        _ => "",
    }
}

/// The `/char` window: every field of the card as a scrollable form.
pub fn draw_card_modal(
    f: &mut Frame,
    area: Rect,
    m: &CardModal,
    spell: Option<&crate::spell::Checker>,
    rested: bool,
    hover: Option<Position>,
) -> CardRender {
    let theme = theme::current();
    // Full-screen, like `/config`: no bordered modal window over the chat —
    // a header row (the title), the form filling the screen, a note row,
    // and a footer row (mode/keys left, Cancel/Save right). The `area`
    // argument (the old modal area) is ignored.
    let _ = area;
    let rect = f.area();
    f.render_widget(Clear, rect);
    if rect.width < 16 || rect.height < 5 {
        return CardRender {
            text_w: m.text_w,
            view_w: m.view_w,
            hscroll: m.hscroll,
            text_x: m.text_x,
            view_h: m.view_h,
            scroll: m.scroll,
            cursor_xy: m.cursor_xy,
            cancel_btn: m.cancel_btn,
            save_btn: m.save_btn,
            hits: m.hits.clone(),
        };
    }
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // breathing room under the header
        Constraint::Min(3),    // fields
        Constraint::Length(1), // note row (`:` command / scroll position)
        Constraint::Length(1), // footer: mode/keys left, buttons right
    ])
    .split(rect);
    let title_text = if m.dirty() {
        format!("{} (modified)", m.title)
    } else {
        m.title.clone()
    };
    render_status_line(
        f,
        chunks[0],
        vec![Span::styled(
            format!(" {title_text}"),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )],
        None,
    );
    // Footer: the vim mode (when vim modes are on) and the main keys.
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
        // The tag sits in the footer in its role colour (bold),
        // matching the chat composer's quiet mode tag.
        let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
        bottom.push(Span::styled(tag, style));
    }
    // `/config`: show a quiet unsaved marker and live YAML validity on the
    // footer, next to the mode and keys.
    let numbered_win = m.fields.len() == 1 && m.fields[0].key == "config";
    if numbered_win {
        let text = if m.input.mode == Mode::Command {
            m.input.command_text().to_string()
        } else {
            m.fields[0].text.clone()
        };
        let (status, color) = match crate::config::check_text(&text) {
            crate::config::TextStatus::Valid => ("YAML valid".to_string(), theme.success),
            crate::config::TextStatus::KeybindConflict { summary, .. } => (summary, theme.error),
            crate::config::TextStatus::Invalid { summary, .. } => (summary, theme.error),
        };
        if m.dirty() {
            bottom.push(Span::styled(" unsaved \u{b7} ", theme.muted_style()));
        } else {
            bottom.push(Span::raw(" "));
        }
        bottom.push(Span::styled(
            status,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
        bottom.push(Span::raw(" "));
    }
    let hint = if on_pick {
        " \u{2190}/\u{2192} change \u{b7} \u{2191}/\u{2193} move \u{b7} Ctrl+S save \u{b7} Esc cancel "
    } else {
        " Ctrl+S save \u{b7} :wq save & close \u{b7} Esc cancel "
    };
    bottom.push(Span::styled(hint, theme.hint_style()));
    let footer = chunks[4];
    f.render_widget(Paragraph::new(Line::from(bottom)), footer);
    // Cancel / Save at the footer's right end (drawn over the hint's tail
    // on narrow screens; the keyboard saves either way).
    let btn_w = 12u16.min(footer.width / 2);
    let (cancel_btn, save_btn) = if footer.width > btn_w * 2 {
        let save = Rect::new(footer.x + footer.width - btn_w, footer.y, btn_w, 1);
        let cancel = Rect::new(save.x - 1 - btn_w, footer.y, btn_w, 1);
        (cancel, save)
    } else {
        (Rect::default(), Rect::default())
    };
    if save_btn.width > 0 {
        let mut cancel_button = Button::secondary("Cancel")
            .align(Alignment::Center)
            .hovered(is_hovered(cancel_btn, hover));
        cancel_button.render(f, cancel_btn);
        let mut save_button = Button::primary("Save", theme.success)
            .align(Alignment::Center)
            .hovered(is_hovered(save_btn, hover));
        save_button.render(f, save_btn);
    }

    // The form body, inset one column on each side.
    let body = Rect::new(
        rect.x + 1,
        chunks[2].y,
        rect.width.saturating_sub(2),
        chunks[2].height,
    );

    // One column of padding on the left, one spare column on the right so
    // that a cursor at the end of a full row still has a place.
    let live = m.input.command_live();
    // Multi-line fields show line numbers in a gutter at the left (per
    // field, from 1); the text, the cursor and clicks are all shifted by
    // its width, and single-line fields keep a blank gutter so every text
    // starts in the same column. The `/config` window is just the special
    // case of one multi-line field; the chat box itself never numbers.
    let is_multi = |i: usize| -> bool {
        m.fields.get(i).is_some_and(|f| f.editable)
            && m.pick_of(i).is_none()
            && !crate::cardedit::is_single_line_field(m.fields[i].key)
    };
    let base_w = (body.width as usize).saturating_sub(2).max(1);
    let gutter = if (0..m.fields.len()).any(is_multi) {
        let n = (0..m.fields.len())
            .filter(|&i| is_multi(i))
            .map(|i| {
                let text = if i == m.focus {
                    live.as_ref()
                        .and_then(|l| l.text.as_deref())
                        .unwrap_or(m.fields[i].text.as_str())
                } else {
                    m.fields[i].text.as_str()
                };
                text.split('\n').count().max(1)
            })
            .max()
            .unwrap_or(1);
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
    let visible_w = (base_w - gutter).max(1);
    // `editor.wrap: false`: one row per line, every field sliced at the
    // focused field's horizontal scroll offset (`hs`, which follows its
    // cursor); the layout width returned is then the widest logical line
    // in the form (motions and clicks use it, plus `hs` for the column).
    let nowrap = !m.input.wrap_enabled();
    let (layout_w, hs) = if nowrap {
        let foc_text: &str = live
            .as_ref()
            .and_then(|l| l.text.as_deref())
            .unwrap_or(m.input.text.as_str());
        let foc_cur = if live.is_some() {
            0
        } else {
            m.input.cursor.min(foc_text.chars().count())
        };
        let (_, _, _, hs) = layout_input_nowrap(
            foc_text,
            foc_cur,
            visible_w,
            m.hscroll,
            m.input.side_scroll_off(),
        );
        let lw = (0..m.fields.len())
            .map(|i| {
                let t = if i == m.focus {
                    foc_text
                } else {
                    m.fields[i].text.as_str()
                };
                max_line_cols(t)
            })
            .max()
            .unwrap_or(visible_w)
            .max(visible_w);
        (lw, hs)
    } else {
        (visible_w, 0)
    };
    let text_x = body.x + 1 + gutter as u16;
    let view_h = body.height as usize;

    let dim = Style::default().fg(theme.muted);
    // A `:s/pat/new` being typed: matches highlighted, and once the
    // replacement has begun, the text as it would look afterwards. It only
    // ever concerns the focused field: that is all the editor holds, so the
    // other fields are never touched.
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut owners: Vec<(usize, Option<usize>)> = Vec::new();
    let mut cursor_line = 0usize;
    let mut cursor_col = 0usize;
    let mut cursor_row0 = false;
    let mut selected_row_line: Option<usize> = None;
    let mut last_group = "";

    for (i, fld) in m.fields.iter().enumerate() {
        let focused = i == m.focus;
        let group = field_group(&m.title, fld.key);
        if !group.is_empty() && group != last_group {
            last_group = group;
            lines.push(Line::from(Span::styled(
                format!(" {group}").to_uppercase(),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            )));
            owners.push((i, None));
        }
        let head_style = if focused {
            theme.menu_selected()
        } else if fld.editable {
            Style::default()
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
                theme.menu_selected()
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<10}", fld.label), head_style),
                Span::raw("  "),
                Span::styled(format!("\u{2039} {} \u{203a}", m.shown(i)), value_style),
            ]));
            if focused {
                selected_row_line = Some(lines.len() - 1);
            }
            owners.push((i, Some(0)));
            continue;
        }
        let mut head = vec![Span::styled(format!("  {:<16}", fld.label), head_style)];
        if focused {
            selected_row_line = Some(lines.len());
        }
        if !fld.editable {
            head.push(Span::styled("(read only)".to_string(), dim));
        }
        // Validation/status sits beside the focused field, not on a
        // separate strip far below it.
        if focused && !m.note.is_empty() {
            let used = cols_of(&format!("  {:<16}", fld.label)) + if fld.editable { 0 } else { 12 };
            let room = (body.width as usize).saturating_sub(used + 2);
            if room > 6 {
                let note_style = if m.note_err {
                    Style::default().fg(theme.error)
                } else {
                    Style::default().fg(theme.muted)
                };
                let lead = if m.note_err { " ! " } else { "   " };
                let note = fit_cols(&format!("{lead}{}", m.note), room);
                head.push(Span::styled(note, note_style));
            }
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
        // `{{char}}`, `{{user}}` and the other template macros, and
        // prose (`*narration*`, `"speech"`), are coloured in every field.
        let view_chars: Vec<char> = view.chars().collect();
        let styles = text_styles(&view_chars);
        let found: &[(usize, usize)] = if focused {
            live.as_ref().map_or(&[], |l| l.marks.as_slice())
        } else {
            &[]
        };
        let cur = if focused {
            m.input.cursor.min(view_chars.len())
        } else {
            0
        };
        let field_cursor_line = if focused {
            logical_line_of(&view_chars, cur)
        } else {
            0
        };
        let (rows, (crow, ccol), starts) = if nowrap {
            if focused {
                let (l, p, s, _) =
                    layout_input_nowrap(view, cur, visible_w, hs, m.input.side_scroll_off());
                (l, p, s)
            } else {
                let (l, s) = nowrap_rows(view, visible_w, hs);
                (l, (0, 0), s)
            }
        } else {
            layout_input(view, cur, visible_w)
        };
        // Misspelled words of editable fields (not the Name, which is free
        // text), except while a `:s` preview is shown. The word being typed
        // in the focused field (INSERT mode) is left alone.
        let spell_it =
            fld.editable && fld.key != "name" && preview.is_none() && !(focused && live.is_some());
        let misspelled: Vec<(usize, usize)> = match spell {
            Some(sp) if spell_it => {
                let typing = (focused && m.input.mode == Mode::Insert && !rested).then_some(cur);
                sp.marks_typing(view, typing)
            }
            _ => Vec::new(),
        };
        // The focused field is drawn with the chat box's row renderer, so a
        // VISUAL selection shows highlighted.
        let sel = if focused { m.input.selection() } else { None };
        // Line numbers count from 1 within each field (see `gutter` above).
        let multi = is_multi(i);
        if fld.text.is_empty() && !focused {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if gutter > 0 {
                spans.push(if multi {
                    Span::styled(format!("{:>1$} ", 1, gutter - 1), dim)
                } else {
                    Span::raw(" ".repeat(gutter))
                });
            }
            spans.push(Span::styled("(empty)".to_string(), dim));
            lines.push(Line::from(spans));
            owners.push((i, Some(0)));
        } else {
            let style = if fld.editable {
                Style::default()
            } else {
                Style::default().fg(theme.soft)
            };
            for (r, row) in rows.iter().enumerate() {
                if focused && r == crow {
                    cursor_line = lines.len();
                    cursor_col = ccol;
                    cursor_row0 = r == 0;
                }
                // Line number on the first row of each line of a multi-line
                // field; the rows a long line wraps onto — and every row of
                // a single-line field — get a blank gutter.
                let num: Option<Span<'static>> = if gutter > 0 {
                    if !multi {
                        Some(Span::raw(" ".repeat(gutter)))
                    } else {
                        let st = starts[r];
                        let first = nowrap || st == 0 || view_chars.get(st - 1) == Some(&'\n');
                        Some(if first {
                            let logical = view_chars[..st].iter().filter(|c| **c == '\n').count();
                            // Relative numbers only in the field being
                            // edited; the others keep absolute numbers.
                            let no = line_number_display(
                                logical,
                                field_cursor_line,
                                focused && m.input.relative_line_numbers(),
                            );
                            Span::styled(
                                format!("{:>1$} ", no, gutter - 1),
                                gutter_number_style(
                                    logical,
                                    field_cursor_line,
                                    focused && m.input.relative_line_numbers(),
                                    theme.fg,
                                    theme.muted,
                                ),
                            )
                        } else {
                            Span::raw(" ".repeat(gutter))
                        })
                    }
                } else {
                    None
                };
                let before = lines.len();
                if focused || !misspelled.is_empty() {
                    lines.push(input_row_styled(
                        row,
                        starts[r],
                        &view_chars,
                        &styles,
                        sel,
                        found,
                        preview.is_some(),
                        &misspelled,
                        &notes,
                    ));
                } else {
                    lines.push(comment_row(row, starts[r], style, &notes, &styles));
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
    let total = lines.len();
    let max_scroll = total.saturating_sub(view_h);
    let mut scroll = m.scroll;
    if m.follow && view_h > 0 {
        // Show the field's title with its first row, keeping
        // `editor.scroll_off` rows of context around the cursor.
        let off = m.input.scroll_off().min(view_h.saturating_sub(1) / 2);
        let want = if cursor_row0 {
            cursor_line.saturating_sub(1)
        } else {
            cursor_line
        };
        if want < scroll + off {
            scroll = want.saturating_sub(off);
        } else if cursor_line >= scroll + view_h - off {
            scroll = cursor_line + 1 + off - view_h;
        }
    }
    scroll = scroll.min(max_scroll);

    let end = (scroll + view_h).min(total);
    let visible: Vec<Line<'static>> = lines[scroll..end].to_vec();
    let mut hits: Vec<Hit> = Vec::new();
    let text_area = Rect::new(body.x + 1, body.y, body.width - 1, body.height);
    let clickable_cursor = m.input.mode != Mode::Command;
    for (k, ((field, row), line)) in owners[scroll..end].iter().zip(visible).enumerate() {
        hits.push(Hit {
            y: body.y + k as u16,
            field: *field,
            row: *row,
        });
        let row_rect = Rect::new(text_area.x, body.y + k as u16, text_area.width, 1);
        let clickable = clickable_cursor && m.fields.get(*field).is_some_and(|f| f.editable);
        let selected = selected_row_line == Some(scroll + k);
        let mut button = Button::row(line)
            .selected(selected)
            .hovered(clickable && is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }

    // The note row above the footer: the `:` command line, or a message.
    let note_rect = chunks[3];
    let mut cmd_cursor: Option<(u16, u16)> = None;
    if m.input.mode == Mode::Command {
        let keep = (note_rect.width as usize).saturating_sub(2);
        let shown = tail_cols(m.input.command_text(), keep);
        let used = cols_of(&shown);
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
            let iw = cols_of(&info);
            if used + 2 + iw + 2 <= note_rect.width as usize {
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
    } else if numbered_win && !m.note.is_empty() {
        // `/config` keeps its unsaved/syntax guard in the footer where it
        // is always visible, even when the focused line has scrolled.
        let color = if m.note_err { theme.error } else { theme.muted };
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(&format!(" {}", m.note), note_rect.width as usize),
                Style::default().fg(color),
            )),
            note_rect,
        );
    } else if total > view_h {
        // Scroll position only when the form actually overflows.
        let info = format!(" {}-{}/{} ", scroll + 1, end, total);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(info, theme.muted_style())))
                .alignment(ratatui::layout::Alignment::Right),
            note_rect,
        );
    }

    let mut cursor_xy = None;
    if let Some(pos) = cmd_cursor {
        f.set_cursor_position(pos);
    } else if !on_pick && cursor_line >= scroll && cursor_line < end {
        let pos = (
            text_x + cursor_col as u16,
            body.y + (cursor_line - scroll) as u16,
        );
        f.set_cursor_position(pos);
        cursor_xy = Some(pos);
    }
    CardRender {
        text_w: layout_w,
        view_w: visible_w,
        hscroll: hs,
        text_x,
        view_h,
        scroll,
        cursor_xy,
        cancel_btn,
        save_btn,
        hits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::Backend as _;

    #[test]
    fn multi_line_card_fields_are_numbered_single_line_ones_are_not() {
        let m = CardModal::persona("Al", "Dr", "alpha\nbeta", &crate::input::Input::default());
        let backend = ratatui::backend::TestBackend::new(100, 40);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        let mut rendered = None;
        term.draw(|f| {
            rendered = Some(draw_card_modal(f, f.area(), &m, None, true, None));
        })
        .unwrap();
        let r = rendered.unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let find_row = |needle: &str| -> String {
            (0..buf.area.height)
                .map(row_text)
                .find(|r| r.contains(needle))
                .unwrap_or_else(|| panic!("no row containing {needle:?}"))
        };
        // Text column starts right of the gutter (3 wide for one digit).
        let alpha = find_row("alpha");
        let at = alpha[..alpha.find("alpha").unwrap()].chars().count() as u16;
        assert_eq!(at, r.text_x, "description text right of gutter: {alpha:?}");
        let prefix: String = alpha.chars().take(at as usize).collect();
        assert!(prefix.contains('1'), "alpha numbered: {alpha:?}");
        let beta = find_row("beta");
        let at = beta[..beta.find("beta").unwrap()].chars().count() as u16;
        assert_eq!(at, r.text_x);
        let prefix: String = beta.chars().take(at as usize).collect();
        assert!(prefix.contains('2'), "beta numbered: {beta:?}");
        // The Name is a single-line field: same column, no number.
        let name = find_row("Al");
        let at = name[..name.find("Al").unwrap()].chars().count() as u16;
        assert_eq!(at, r.text_x, "name shares the text column: {name:?}");
        let prefix: String = name.chars().take(at as usize).collect();
        assert!(
            !prefix.chars().any(|c| c.is_ascii_digit()),
            "single-line name is not numbered: {name:?}"
        );
        // Full-screen like `/config`: header title on row 0, no modal
        // border, and Cancel/Save on the footer (last) row.
        assert!(row_text(0).contains("persona"), "header: {}", row_text(0));
        assert!(
            (0..buf.area.height).all(|y| !row_text(y).contains('\u{2502}')),
            "no border in the full-screen form"
        );
        assert_eq!(r.cancel_btn.y, buf.area.height - 1);
        assert_eq!(r.save_btn.y, buf.area.height - 1);
        assert!(row_text(39).contains("Cancel") && row_text(39).contains("Save"));
    }

    #[test]
    fn card_buttons_fit_at_their_exact_width() {
        let m = CardModal::persona("Al", "Dr", "alpha", &crate::input::Input::default());
        let backend = ratatui::backend::TestBackend::new(25, 20);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        let mut rendered = None;
        term.draw(|f| {
            rendered = Some(draw_card_modal(f, f.area(), &m, None, true, None));
        })
        .unwrap();
        let r = rendered.unwrap();
        assert_eq!(r.cancel_btn.width, 12, "Cancel fits at width 25");
        assert_eq!(r.save_btn.width, 12, "Save fits at width 25");
        let buf = term.backend().buffer();
        let footer: String = (0..buf.area.width).map(|x| buf[(x, 19)].symbol()).collect();
        assert!(footer.contains("Cancel"), "footer: {footer:?}");
        assert!(footer.contains("Save"), "footer: {footer:?}");
    }

    #[test]
    fn wide_command_line_keeps_its_tail_and_cursor_inside_the_note_row() {
        let mut m = CardModal::persona("Al", "Dr", "alpha", &crate::input::Input::default());
        m.input.mode = crate::input::Mode::Command;
        for _ in 0..25 {
            m.input.command_push('\u{4e16}');
        }
        let backend = ratatui::backend::TestBackend::new(40, 20);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_card_modal(f, f.area(), &m, None, true, None);
        })
        .unwrap();
        let pos = term.backend_mut().get_cursor_position().unwrap();
        assert_eq!(
            pos,
            ratatui::layout::Position::new(39, 18),
            "cursor sits at the clipped command's end"
        );
    }

    #[test]
    fn card_relative_numbers_and_no_wrap_follow_the_focused_field() {
        let draw_rows = |m: &CardModal, w: u16| {
            let backend = ratatui::backend::TestBackend::new(w, 40);
            let mut term = ratatui::Terminal::new(backend).unwrap();
            let mut rendered = None;
            term.draw(|f| {
                rendered = Some(draw_card_modal(f, f.area(), m, None, true, None));
            })
            .unwrap();
            let buf = term.backend().buffer().clone();
            let rows: Vec<String> = (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
                .collect();
            (rendered.unwrap(), rows, buf)
        };
        let gutter_no = |rows: &[String], word: &str| -> String {
            let row = rows
                .iter()
                .find(|r| r.contains(word))
                .unwrap_or_else(|| panic!("no row containing {word:?}"));
            let at = row[..row.find(word).unwrap()].chars().count();
            // The only digits before the word are its gutter number.
            row.chars()
                .take(at)
                .filter(|c| c.is_ascii_digit())
                .collect()
        };

        // Relative numbers in the focused (Description) field: cursor on
        // "beta" (line 2) keeps 2, its neighbours show their distance.
        let mut m = CardModal::persona(
            "Al",
            "Dr",
            "alpha\nbeta\ngamma",
            &crate::input::Input::default(),
        );
        m.focus = 2;
        m.input.text = "alpha\nbeta\ngamma".to_string();
        m.input.cursor = 7;
        m.input.set_relative_line_numbers(true);
        let (_r, rows, buf) = draw_rows(&m, 100);
        assert_eq!(gutter_no(&rows, "alpha"), "1");
        assert_eq!(gutter_no(&rows, "beta"), "2");
        assert_eq!(gutter_no(&rows, "gamma"), "1");
        // The cursor line's number is in the normal foreground, the
        // distance numbers muted.
        let theme = theme::current();
        let digit_fg = |word: &str| {
            let y = rows.iter().position(|r| r.contains(word)).unwrap() as u16;
            let row = &rows[y as usize];
            let at = row[..row.find(word).unwrap()].chars().count() as u16;
            buf[(at - 2, y)].fg
        };
        assert_eq!(digit_fg("beta"), theme.fg, "current line number stands out");
        assert_eq!(digit_fg("alpha"), theme.muted);
        assert_eq!(digit_fg("gamma"), theme.muted);

        // merged: no_wrap_slices_the_focused_field_and_reports_the_offset

        let long = "0123456789".repeat(6);
        let mut m = CardModal::persona(
            "Al",
            "Dr",
            &format!("{long}\nbeta"),
            &crate::input::Input::default(),
        );
        m.focus = 2;
        m.input.text = format!("{long}\nbeta");
        m.input.cursor = 60;
        m.input.set_wrap(false);
        let (r, rows, _buf) = draw_rows(&m, 50);
        assert!(r.hscroll > 0, "cursor at col 60 scrolls: {r:?}");
        assert_eq!(r.hscroll, 60 + 1 - r.view_w);
        assert_eq!(r.text_w, 60, "layout width is the logical line");
        let sliced = &long[r.hscroll..];
        assert!(
            rows.iter().any(|row| row.contains(sliced)),
            "focused field sliced at hscroll: {rows:?}"
        );
    }
}
