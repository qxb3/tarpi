//! The `/presets` form / blocks / variables / lint screen: a quiet full-screen
//! shell (header, tabs, content, one footer line) drawn here, driven from
//! `presetstui`.

use super::frame::PresetRender;
use super::text::{cols_of, fit_cols, scroll_indicator, tail_cols};
use super::widgets::{is_hovered, render_status_line, Button, Component};
use crate::app::{PresetScreen, PresetScreenKind};
use crate::conn::Provider;
use crate::preset::PromptBlock;
use crate::theme;
use ratatui::{
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

/// One screen row's text (before selection styling).
fn row_text(
    screen: &PresetScreen,
    preset: &crate::preset::Preset,
    provider: Option<&dyn Provider>,
    form_rows: &[String],
) -> Vec<String> {
    match screen.kind {
        PresetScreenKind::Form => form_rows.to_vec(),
        PresetScreenKind::Blocks => {
            let filter = screen.filter.to_lowercase();
            let format_row = |b: &PromptBlock, on: bool| {
                // Clean ASCII checkbox; role is a plain word (never an icon).
                let mark = if on { "[x]" } else { "[ ]" };
                let badge = if b.marker || PromptBlock::is_marker_name(&b.identifier) {
                    " (marker)"
                } else if b.injection_position == 1 {
                    " (depth)"
                } else {
                    ""
                };
                let name = if b.name.is_empty() {
                    b.identifier.as_str()
                } else {
                    &b.name
                };
                let role = if b.role.trim().is_empty() {
                    "no role"
                } else {
                    b.role.trim()
                };
                format!("{mark} {name}{badge}  {role}")
            };
            let matches = |b: &PromptBlock| {
                filter.is_empty()
                    || b.name.to_lowercase().contains(&filter)
                    || b.identifier.to_lowercase().contains(&filter)
            };
            let ordered = preset.ordered_blocks_in_group(Some(screen.order_group));
            let mut rows: Vec<String> = ordered
                .iter()
                .filter(|(b, _)| matches(b))
                .map(|(b, on)| format_row(b, *on))
                .collect();
            // Blocks outside the prompt order, listed (off) at the end so
            // they can be enabled from here with Space.
            let in_order: std::collections::HashSet<&str> =
                ordered.iter().map(|(b, _)| b.identifier.as_str()).collect();
            for b in &preset.prompts {
                if !in_order.contains(b.identifier.as_str()) && matches(b) {
                    rows.push(format_row(b, false));
                }
            }
            rows
        }
        PresetScreenKind::Vars => preset
            .dry_run_vars_for(screen.character_id)
            .0
            .iter()
            .map(|(n, v)| format!("{n} = {v}"))
            .collect(),
        PresetScreenKind::Lint => {
            { crate::preset::lint_full_for(preset, provider, screen.character_id) }
                .iter()
                .map(|l| format!("{}: {}", l.level.word(), l.msg))
                .collect()
        }
    }
}

pub fn draw_preset_screen(
    f: &mut Frame,
    area: Rect,
    screen: &PresetScreen,
    fallback: Option<&crate::preset::Preset>,
    provider: Option<&dyn Provider>,
    form_rows: &[String],
    hover: Option<Position>,
) -> PresetRender {
    // Borrow, don't clone: the screen's snapshot when present (viewing
    // without activating), else the active preset as fallback.
    let Some(preset) = screen.preset.as_ref().or(fallback) else {
        return PresetRender {
            page: screen.page,
            sel: screen.sel,
            scroll: screen.scroll,
            rows_rect: Rect::default(),
            filter_rect: Rect::default(),
        };
    };
    let theme = theme::current();
    if area.width < 12 || area.height < 5 {
        return PresetRender {
            page: screen.page.max(1),
            sel: screen.sel,
            scroll: screen.scroll,
            rows_rect: Rect::default(),
            filter_rect: Rect::default(),
        };
    }
    let rows = row_text(screen, preset, provider, form_rows);
    // The lint page already rendered one row per finding; no second lint pass.
    let lint_count = if screen.kind == PresetScreenKind::Lint {
        rows.len()
    } else {
        0
    };
    let header = Rect::new(area.x, area.y, area.width, 1);
    let shown_name = if preset.name.trim().is_empty() {
        "(new preset)"
    } else {
        preset.name.as_str()
    };
    let title = vec![
        Span::styled(
            " Presets",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" / {shown_name}"), Style::default().fg(theme.muted)),
    ];
    let right_text = match screen.kind {
        PresetScreenKind::Form => String::new(),
        PresetScreenKind::Blocks => {
            let group = preset
                .prompt_order
                .get(screen.order_group)
                .map(|g| g.label())
                .unwrap_or_else(|| "default".to_string());
            format!("{} blocks \u{b7} order: {} ", rows.len(), group)
        }
        PresetScreenKind::Vars => format!("{} preset-text variables ", rows.len()),
        PresetScreenKind::Lint if lint_count > 0 => format!("{lint_count} lint "),
        PresetScreenKind::Lint => String::new(),
    };
    let right = (!right_text.is_empty())
        .then(|| Span::styled(right_text, Style::default().fg(theme.muted)));
    render_status_line(f, header, title, right);

    // Tabs on their own row, plain labels, the current page bold accent.
    let tabs_area = Rect::new(area.x, area.y + 1, area.width, 1);
    let mut tab_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    for (i, label) in PresetScreenKind::TABS.iter().enumerate() {
        if i > 0 {
            tab_spans.push(Span::raw("   "));
        }
        let active = i == screen.kind.tab_index();
        let style = if active {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        let mark = if active { "\u{203a} " } else { "  " };
        let mut text = format!("{mark}{label}");
        if i == PresetScreenKind::Lint.tab_index() && lint_count > 0 {
            text.push_str(&format!(" ({lint_count})"));
        }
        tab_spans.push(Span::styled(text, style));
    }
    f.render_widget(Paragraph::new(Line::from(tab_spans)), tabs_area);

    // Content: header, tabs, one blank row, rows, one blank row, one footer row.
    let content_y = area.y + 3;
    let footer_y = area.y + area.height - 1;
    let avail = footer_y.saturating_sub(1).saturating_sub(content_y) as usize;
    let mut sel = screen.sel;
    let mut scroll = screen.scroll;
    if sel >= rows.len() && !rows.is_empty() {
        sel = rows.len() - 1;
    }
    if sel < scroll {
        scroll = sel;
    }
    if sel >= scroll + avail && avail > 0 {
        scroll = sel + 1 - avail;
    }
    scroll = scroll.min(rows.len().saturating_sub(avail));
    let width = area.width.saturating_sub(2) as usize;
    let content_area = Rect::new(area.x + 1, content_y, width as u16, avail as u16);
    if rows.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                match screen.kind {
                    PresetScreenKind::Form => "the preset form",
                    PresetScreenKind::Blocks => "no blocks match",
                    PresetScreenKind::Vars => "this preset text sets no variables",
                    PresetScreenKind::Lint => "nothing to report",
                },
                Style::default().fg(theme.muted),
            )),
            content_area,
        );
    }
    for (i, row) in rows.iter().enumerate().skip(scroll).take(avail) {
        let text = fit_cols(&format!("  {row}"), width);
        let locked_name = screen.kind == PresetScreenKind::Form
            && i == 0
            && screen.is_builtin_none();
        let style = if locked_name && i == sel {
            Style::default().fg(theme.disabled).add_modifier(Modifier::BOLD)
        } else if locked_name {
            Style::default().fg(theme.disabled)
        } else if i == sel {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else if screen.kind == PresetScreenKind::Lint && row.starts_with("error:") {
            Style::default().fg(theme.error)
        } else if screen.kind == PresetScreenKind::Lint && row.starts_with("warn:") {
            Style::default().fg(theme.warning)
        } else {
            Style::default().fg(theme.fg)
        };
        let row_rect = Rect::new(
            content_area.x,
            content_y + (i - scroll) as u16,
            width as u16,
            1,
        );
        let clickable = screen.kind == PresetScreenKind::Form;
        let mut button = Button::row(Line::from(Span::styled(text, style)))
            .selected(i == sel)
            .hovered(clickable && is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }

    let footer = Rect::new(area.x, footer_y, area.width, 1);
    let (footer_span, footer_style) = if let Some(id) = &screen.confirm_delete {
        (
            format!(" delete block {id}? press y to confirm, any other key cancels"),
            Style::default().fg(theme.warning),
        )
    } else if screen.filtering {
        // Keep the filter's tail, cursor mark and the hint visible while the
        // filter grows past the width.
        let head = " filter: ";
        let tail = "_  (Enter/Esc done)";
        let room = (area.width as usize)
            .saturating_sub(cols_of(head) + cols_of(tail))
            .max(1);
        (
            format!("{head}{}{tail}", tail_cols(&screen.filter, room)),
            Style::default().fg(theme.muted),
        )
    } else if let Some((msg, err)) = &screen.note {
        (
            format!(" {msg}"),
            Style::default().fg(if *err { theme.error } else { theme.success }),
        )
    } else {
        let text = match screen.kind {
            PresetScreenKind::Form => {
                " \u{2191}\u{2193} select \u{b7} Enter edit/change \u{b7} \u{2190}\u{2192} change \u{b7} Tab page \u{b7} Ctrl+S save \u{b7} q back"
            }
            PresetScreenKind::Blocks => {
                " \u{2191}\u{2193} move \u{b7} Space/Enter on/off \u{b7} e edit \u{b7} a add \u{b7} d delete \u{b7} / filter \u{b7} c char order \u{b7} [ ] order group \u{b7} Tab page \u{b7} Esc back"
            }
            PresetScreenKind::Vars => {
                " \u{2191}\u{2193} move \u{b7} Enter/Space flip \u{b7} Tab page \u{b7} Esc back"
            }
            PresetScreenKind::Lint => " \u{2191}\u{2193} move \u{b7} Tab page \u{b7} Esc back",
        };
        (text.to_string(), Style::default().fg(theme.muted))
    };
    let left = vec![Span::styled(
        fit_cols(&footer_span, area.width as usize),
        footer_style,
    )];
    let right = scroll_indicator(scroll, avail.max(1), rows.len())
        .map(|s| Span::styled(format!("{s} "), Style::default().fg(theme.muted)));
    render_status_line(f, footer, left, right);

    PresetRender {
        page: avail.max(1),
        sel,
        scroll,
        rows_rect: content_area,
        filter_rect: if screen.filtering {
            footer
        } else {
            Rect::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn lint_warning_rows_use_the_warning_colour_when_unselected() {
        let mut preset = crate::preset::Preset::default();
        for name in ["a", "b"] {
            let mut block = crate::preset::PromptBlock::default();
            block.identifier = name.to_string();
            block.name = name.to_string();
            block.role = "bogus".to_string();
            preset.prompts.push(block);
        }
        let mut screen = PresetScreen::new(PresetScreenKind::Lint);
        screen.kind = PresetScreenKind::Lint;
        screen.preset = Some(preset);
        screen.sel = 1; // the first warning row is unselected
        screen.scroll = 0;

        let backend = TestBackend::new(100, 20);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_preset_screen(f, f.area(), &screen, None, None, &[], None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let y = (0..buf.area.height)
            .find(|&y| row_text(y).contains("warn:"))
            .expect("warning lint row");
        let x = row_text(y).find("warn:").unwrap() as u16;
        assert_eq!(
            buf[(x, y)].fg,
            crate::theme::current().warning,
            "warning row: {:?}",
            row_text(y)
        );
    }

    #[test]
    fn long_block_filter_keeps_its_tail_and_cursor_hint_visible() {
        let preset = crate::preset::Preset::default();
        let mut screen = PresetScreen::new(PresetScreenKind::Blocks);
        screen.preset = Some(preset);
        screen.filtering = true;
        screen.filter = "\u{4e16}".repeat(30);
        let backend = TestBackend::new(40, 16);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_preset_screen(f, f.area(), &screen, None, None, &[], None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let footer: String = (0..buf.area.width).map(|x| buf[(x, 15)].symbol()).collect();
        assert!(footer.contains('_'), "cursor mark visible: {footer:?}");
        assert!(
            footer.contains("(Enter/Esc done)"),
            "hint visible: {footer:?}"
        );
    }
}
