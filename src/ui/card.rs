//! The card form window: every field of a character card (and the other forms
//! that use the same editor: persona, system prompt, Author's Note, vector
//! memory, `/config`) as one scrollable form, with the focused field editable
//! and Cancel / Save at the bottom.

use ratatui::layout::{Alignment, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::editor::{comment_row, input_row, layout_input};
use super::text::{centered, cols_of, fit_cols};
use super::frame::CardRender;
use super::widgets::{is_hovered, Button, Component, Panel};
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

        let title: Line<'static> = {
            let t = if m.dirty() {
                format!(" {} (modified) ", m.title)
            } else {
                format!(" {} ", m.title)
            };
            Line::from(t)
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
            // The tag sits on the window's bottom border in its role
            // colour (bold), matching the chat composer's quiet mode tag.
            let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            bottom.push(Span::styled(tag, style));
        }
        // `/config`: show a quiet unsaved marker and live YAML validity on the
        // bottom border, next to the mode and keys.
        let numbered_win = m.fields.len() == 1 && m.fields[0].key == "config";
        if numbered_win {
            let text = if m.input.mode == Mode::Command {
                m.input.command_text().to_string()
            } else {
                m.fields[0].text.clone()
            };
            let (status, color) = match crate::config::check_text(&text) {
                crate::config::TextStatus::Valid => ("YAML valid", theme.success),
                crate::config::TextStatus::KeybindConflict => {
                    ("keybind conflict", theme.error)
                }
                crate::config::TextStatus::Error => ("YAML error", theme.error),
            };
            if m.dirty() {
                bottom.push(Span::styled(" unsaved \u{b7} ", theme.muted_style()));
            } else {
                bottom.push(Span::raw(" "));
            }
            bottom.push(Span::styled(
                status.to_string(),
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
        let panel = Panel::plain()
            .title_line(title)
            .bottom_line(Line::from(bottom));
        let inner = panel.frame(f, rect, theme);
        if inner.height < 3 || inner.width < 16 {
            return CardRender {
                text_w: m.text_w,
                text_x: m.text_x,
                view_h: m.view_h,
                scroll: m.scroll,
                cursor_xy: m.cursor_xy,
                cancel_btn: m.cancel_btn,
                save_btn: m.save_btn,
                hits: m.hits.clone(),
            };
        }

        // Body on top, one blank row, then the button row.
        let body = Rect::new(inner.x, inner.y, inner.width, inner.height - 2);
        let btn_y = inner.y + inner.height - 1;
        let btn_w = 12u16.min(inner.width / 2);
        let cancel_btn = Rect::new(inner.x + 1, btn_y, btn_w, 1);
        let save_btn = Rect::new(inner.x + inner.width - 1 - btn_w, btn_y, btn_w, 1);
        let mut cancel_button = Button::secondary("Cancel")
            .align(Alignment::Center)
            .hovered(is_hovered(cancel_btn, hover));
        cancel_button.render(f, cancel_btn);
        let mut save_button = Button::primary("Save", theme.success)
            .align(Alignment::Center)
            .hovered(is_hovered(save_btn, hover));
        save_button.render(f, save_btn);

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
        let mut lineno = 0usize;
        let mut last_group = "";

        for (i, fld) in m.fields.iter().enumerate() {
            let focused = i == m.focus;
            let group = field_group(&m.title, fld.key);
            if !group.is_empty() && group != last_group {
                last_group = group;
                lines.push(Line::from(Span::styled(
                    format!(" {group}").to_uppercase(),
                    Style::default().fg(theme.muted).add_modifier(Modifier::BOLD),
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
            let mut head = vec![Span::styled(
                format!("  {:<16}", fld.label),
                head_style,
            )];
            if focused {
                selected_row_line = Some(lines.len());
            }
            if !fld.editable {
                head.push(Span::styled("(read only)".to_string(), dim));
            }
            // Validation/status sits beside the focused field, not on a
            // separate strip far below it.
            if focused && !m.note.is_empty() {
                let used = cols_of(&format!("  {:<16}", fld.label))
                    + if fld.editable { 0 } else { 12 };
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
            let misspelled: Vec<(usize, usize)> = match spell {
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
        let total = lines.len();
        let max_scroll = total.saturating_sub(view_h);
        let mut scroll = m.scroll;
        if m.follow && view_h > 0 {
            // Show the field's title with its first row.
            let want = if cursor_row0 {
                cursor_line.saturating_sub(1)
            } else {
                cursor_line
            };
            if want < scroll {
                scroll = want;
            } else if cursor_line >= scroll + view_h {
                scroll = cursor_line + 1 - view_h;
            }
        }
        scroll = scroll.min(max_scroll);

        let end = (scroll + view_h).min(total);
        let visible: Vec<Line<'static>> = lines[scroll..end].to_vec();
        let mut hits: Vec<Hit> = Vec::new();
        let text_area = Rect::new(body.x + 1, body.y, body.width - 1, body.height);
        let clickable_cursor = m.input.mode != Mode::Command;
        for (k, ((field, row), line)) in owners[scroll..end]
            .iter()
            .zip(visible)
            .enumerate()
        {
            hits.push(Hit {
                y: body.y + k as u16,
                field: *field,
                row: *row,
            });
            let row_rect = Rect::new(text_area.x, body.y + k as u16, text_area.width, 1);
            let clickable = clickable_cursor
                && m.fields.get(*field).is_some_and(|f| f.editable);
            let selected = selected_row_line == Some(scroll + k);
            let mut button = Button::row(line)
                .selected(selected)
                .hovered(clickable && is_hovered(row_rect, hover));
            button.render(f, row_rect);
        }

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
        } else if numbered_win && !m.note.is_empty() {
            // `/config` keeps its unsaved/syntax guard in the footer where it
            // is always visible, even when the focused line has scrolled.
            let color = if m.note_err { theme.error } else { theme.muted };
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(&format!(" {}", m.note), inner.width as usize),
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
            text_w,
            text_x,
            view_h,
            scroll,
            cursor_xy,
            cancel_btn,
            save_btn,
            hits,
        }
}
