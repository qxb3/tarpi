//! The `/preset` blocks / variables / lint screen: drawn here, driven from
//! `app::preset_ui`.

use crate::app::{PresetScreen, PresetScreenKind};
use crate::conn::Provider;
use crate::preset::PromptBlock;
use crate::theme;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
    Frame,
};

use super::widgets::Panel;

fn clip(s: &str, width: usize) -> String {
    super::text::fit_cols(s, width)
}

/// One screen row's text (before selection styling).
fn row_text(screen: &PresetScreen, preset: &crate::preset::Preset, provider: Option<&dyn Provider>) -> Vec<String> {
    match screen.kind {
        PresetScreenKind::Form => Vec::new(),
        PresetScreenKind::Blocks => {
            let filter = screen.filter.to_lowercase();
            preset
                .ordered_blocks()
                .iter()
                .filter(|(b, _)| {
                    filter.is_empty()
                        || b.name.to_lowercase().contains(&filter)
                        || b.identifier.to_lowercase().contains(&filter)
                })
                .map(|(b, on)| {
                    let mark = if *on { "\u{2713}" } else { "\u{b7}" };
                    let badge = if b.marker || PromptBlock::is_marker_name(&b.identifier) {
                        " marker"
                    } else if b.injection_position == 1 {
                        " depth"
                    } else {
                        ""
                    };
                    let name = if b.name.is_empty() { b.identifier.as_str() } else { &b.name };
                    format!("{mark} {name}{badge} \u{b7} {}", b.role)
                })
                .collect()
        }
        PresetScreenKind::Vars => preset
            .dry_run_vars()
            .0
            .iter()
            .map(|(n, v)| format!("{n} = {v}"))
            .collect(),
        PresetScreenKind::Lint => crate::preset::lint_full(preset, provider)
            .iter()
            .map(|l| format!("{}: {}", l.level.word(), l.msg))
            .collect(),
    }
}

pub fn draw_preset_screen(
    f: &mut Frame,
    area: Rect,
    screen: &mut PresetScreen,
    preset: &crate::preset::Preset,
    provider: Option<&dyn Provider>,
) {
    let theme = theme::current();
    // The edit session's pages as tabs in the title, like `/prompt`'s:
    // the showing page is highlighted.
    let on = theme.menu_selected();
    let mut title_spans: Vec<Span<'static>> = vec![Span::raw(" PRESET ")];
    for (i, label) in PresetScreenKind::TABS.iter().enumerate() {
        if i > 0 {
            title_spans.push(Span::raw(" "));
        }
        let style = if i == screen.kind.tab_index() {
            on
        } else {
            Style::default()
        };
        title_spans.push(Span::styled(
            format!(" {} ", label.to_uppercase()),
            style,
        ));
    }
    title_spans.push(Span::raw(format!(
        " \u{b7} {} ",
        preset.name.to_uppercase()
    )));
    f.render_widget(Clear, area);
    let panel = Panel::plain().title_line(Line::from(title_spans));
    let inner = panel.frame(f, area, theme);
    let rows = row_text(screen, preset, provider);
    let height = inner.height as usize;
    let footer_rows = 2usize;
    let avail = height.saturating_sub(footer_rows).max(1);
    screen.page = avail;
    if screen.sel >= rows.len() && !rows.is_empty() {
        screen.sel = rows.len() - 1;
    }
    if screen.sel < screen.scroll {
        screen.scroll = screen.sel;
    }
    if screen.sel >= screen.scroll + avail {
        screen.scroll = screen.sel + 1 - avail;
    }
    let width = inner.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = Vec::new();
    if rows.is_empty() {
        lines.push(Line::from(Span::styled(
            match screen.kind {
                PresetScreenKind::Form => "the preset form",
                PresetScreenKind::Blocks => "no blocks match",
                PresetScreenKind::Vars => "this preset sets no variables",
                PresetScreenKind::Lint => "nothing to report",
            },
            Style::default().fg(theme.muted),
        )));
    }
    for (i, row) in rows.iter().enumerate().skip(screen.scroll).take(avail) {
        let text = clip(row, width);
        let style = if i == screen.sel {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(theme.fg)
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    // Pad to the footer position.
    while lines.len() < avail {
        lines.push(Line::from(""));
    }
    let footer: String = if let Some(id) = &screen.confirm_delete {
        format!("delete block {id}? press y to confirm, any other key cancels")
    } else if screen.filtering {
        format!("filter: {}_  (Enter/Esc done)", screen.filter)
    } else if let Some((msg, err)) = &screen.note {
        let _ = err;
        msg.clone()
    } else {
        match screen.kind {
            PresetScreenKind::Form => "Tab page \u{b7} Esc back".to_string(),
            PresetScreenKind::Blocks => {
                "Space on/off \u{b7} Enter edit \u{b7} Ctrl+\u{2191}\u{2193} move \u{b7} a add \u{b7} d delete \u{b7} / filter \u{b7} Tab page \u{b7} Esc form".to_string()
            }
            PresetScreenKind::Vars => {
                "Space/Enter flips the selected variable \u{b7} Tab page \u{b7} Esc form".to_string()
            }
            PresetScreenKind::Lint => "Tab page \u{b7} Esc form".to_string(),
        }
    };
    lines.push(Line::from(Span::styled(
        clip(&footer, width.max(1)),
        Style::default().fg(theme.muted),
    )));
    f.render_widget(Paragraph::new(lines), inner);
}
