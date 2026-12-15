//! Everything drawn over the chat screen: the menus above the input box, the
//! help screen, the `/prompt` window, the choose-one windows (`/chars`,
//! `/chats`, `/persona`), the position window, the import and greeting
//! questions, and the card picture.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::help::HELP;
use super::text::{centered, cols_of, fit_cols, wrap_help, wrap_rows};
use super::widgets::{cursor, dialog_buttons, menu_line, Component, Panel};
use crate::app::{App, PromptView};
use crate::charimg::ImageModal;
use crate::greetask::GreetAsk;
use crate::greetedit::GreetEdit;
use crate::importask::ImportAsk;
use crate::loreask::LoreAsk;
use crate::picker::Picker;
use crate::posedit::{self, PosEdit};
use crate::theme;

// ------------------------------------------------------------ list menus

/// The `/command` menu and, after `/import `, the folder menu: a small list
/// that opens just above the input box. Tab / Shift+Tab / the arrows move the
/// highlighted entry and fill it into the box, a click fills one in too.
pub struct CommandMenu<'a> {
    pub app: &'a mut App,
    pub input_area: Rect,
    pub top: u16,
}

impl Component for CommandMenu<'_> {
    fn render(&mut self, f: &mut Frame, _area: Rect) {
        self.app.layout.comp_area = Rect::default();
        self.app.layout.comp_rows.clear();
        self.app.layout.path_rows.clear();
        // After `/import `, the menu lists paths instead of commands.
        if let Some((list, sel, _)) = self.app.path_completion() {
            self.draw_paths(f, &list, sel);
            return;
        }
        let Some((list, sel, _)) = self.app.completion() else {
            return;
        };
        let theme = theme::current();
        // Room for the frame (and the scroll counter) plus one entry.
        let avail = self.input_area.y.saturating_sub(self.top) as usize;
        let rows = avail.saturating_sub(theme.window_chrome(false, true) as usize);
        if rows < 1 || self.input_area.width < 8 {
            return;
        }
        let shown = list.len().min(8).min(rows);
        // Keep the highlighted entry in view, at the bottom edge once it scrolls.
        let first = if sel >= shown { sel + 1 - shown } else { 0 };
        let label = |c: &crate::cmds::Cmd| -> String {
            if c.alias.is_empty() {
                format!("/{}", c.name)
            } else {
                format!("/{} (/{})", c.name, c.alias)
            }
        };
        let label_w = list.iter().map(|c| cols_of(&label(c))).max().unwrap_or(0);
        let desc_w = list.iter().map(|c| cols_of(c.desc)).max().unwrap_or(0);
        let want = 1 + label_w + 2 + desc_w + 1;
        // A border costs two columns; a filled panel pads its content in two.
        let pad = 2;
        let w = (want as u16 + pad).min(self.input_area.width).max(4);
        let iw = (w - pad) as usize;
        let overflow = list.len() > shown;
        let h = shown as u16 + theme.window_chrome(false, overflow);
        let indent = 0;
        let rect = Rect::new(
            self.input_area.x + indent,
            self.input_area.y - h,
            w.min(self.input_area.width.saturating_sub(indent * 2)),
            h,
        );

        let mut panel = Panel::plain();
        if overflow {
            panel = panel.bottom_line(Line::from(Span::styled(
                format!(" {}/{} ", sel + 1, list.len()),
                theme.hint_style(),
            )));
        }
        let inner = panel.frame(f, rect, theme);
        let mut rows: Vec<Line<'static>> = Vec::new();
        for (n, c) in list.iter().enumerate().skip(first).take(shown) {
            rows.push(menu_line(
                &label(c),
                c.desc,
                theme.accent,
                label_w,
                iw,
                n == sel,
                theme,
            ));
            self.app.layout.comp_rows
                .push((inner.y + (n - first) as u16, c.name));
        }
        f.render_widget(Paragraph::new(rows), inner);
        self.app.layout.comp_area = rect;
    }
}

impl CommandMenu<'_> {
    /// The `/import` path menu: drawn like the command menu, but listing the
    /// folders and card files that the path typed after `/import ` leads to
    /// (name and size; folders end with `/`).
    fn draw_paths(&mut self, f: &mut Frame, list: &[crate::pathcomp::Entry], sel: usize) {
        use crate::pathcomp::{human_size, Entry};
        let theme = theme::current();
        let input_area = self.input_area;
        let top = self.top;
        // Room for the frame (and the scroll counter) plus one entry.
        let avail = input_area.y.saturating_sub(top) as usize;
        let rows = avail.saturating_sub(theme.window_chrome(false, true) as usize);
        if rows < 1 || input_area.width < 8 {
            return;
        }
        let shown = list.len().min(8).min(rows);
        // Keep the highlighted entry in view, at the bottom edge once it scrolls.
        let first = if sel >= shown { sel + 1 - shown } else { 0 };
        let label = |e: &Entry| -> String {
            if e.is_dir {
                format!("{}/", e.name)
            } else {
                e.name.clone()
            }
        };
        let desc = |e: &Entry| -> String {
            if e.is_dir {
                "folder".to_string()
            } else {
                human_size(e.size)
            }
        };
        let label_w = list.iter().map(|e| cols_of(&label(e))).max().unwrap_or(0);
        let desc_w = list.iter().map(|e| cols_of(&desc(e))).max().unwrap_or(0);
        let want = 1 + label_w + 2 + desc_w + 1;
        let pad = 2;
        let w = (want.min(u16::MAX as usize - pad as usize) as u16 + pad)
            .min(input_area.width)
            .max(4);
        let iw = (w - pad) as usize;
        let overflow = list.len() > shown;
        let h = shown as u16 + theme.window_chrome(false, overflow);
        let indent = 0;
        let rect = Rect::new(
            input_area.x + indent,
            input_area.y - h,
            w.min(input_area.width.saturating_sub(indent * 2)),
            h,
        );

        let mut panel = Panel::plain();
        if overflow {
            panel = panel.bottom_line(Line::from(Span::styled(
                format!(" {}/{} ", sel + 1, list.len()),
                theme.hint_style(),
            )));
        }
        let inner = panel.frame(f, rect, theme);
        let mut rows: Vec<Line<'static>> = Vec::new();
        for (n, e) in list.iter().enumerate().skip(first).take(shown) {
            let color = if e.is_dir { theme.accent } else { theme.fg };
            rows.push(menu_line(
                &label(e),
                &desc(e),
                color,
                label_w,
                iw,
                n == sel,
                theme,
            ));
            self.app.layout.path_rows.push((inner.y + (n - first) as u16, n));
        }
        f.render_widget(Paragraph::new(rows), inner);
        self.app.layout.comp_area = rect;
    }
}

/// Where the spelling menu goes.
#[derive(Clone, Copy)]
pub enum SpellPlace {
    /// Next to the text cursor, at this screen cell.
    At(u16, u16),
    /// Just above the input box: only the fallback for the chat when the
    /// cursor itself is scrolled out of view.
    Above { input_area: Rect, top: u16 },
}

/// The spelling menu: suggestions for the misspelled word the cursor is in.
/// It sits at the text cursor, in the chat as in the `/char` and persona
/// windows (above or below the cursor's row, as the room allows), instead
/// of at a fixed spot like the command menu.
pub struct SpellMenuView<'a> {
    pub app: &'a mut App,
    pub input_area: Rect,
    pub top: u16,
    /// The chat input box's text cursor, when it is on screen.
    pub input_cursor: Option<(u16, u16)>,
}

impl Component for SpellMenuView<'_> {
    fn render(&mut self, f: &mut Frame, _area: Rect) {
        self.app.layout.spell_area = Rect::default();
        self.app.layout.spell_rows.clear();
        // The cursor cell to anchor at: the focused field's in a window,
        // otherwise the chat box's.
        let in_window = self.app.windows.card_modal().is_some();
        let at = match self.app.windows.card_modal() {
            Some(m) => m.cursor_xy,
            None => self.input_cursor,
        };
        // The `/command` menu takes the place when it is showing.
        if !in_window
            && (self.app.completion().is_some() || self.app.path_completion().is_some())
        {
            return;
        }
        // In a window with no cursor on screen (a picker is open, or the
        // cursor scrolled away) the menu hides; in the chat it falls back
        // to above the box below.
        if (in_window && at.is_none())
            || self.app.windows.show_help()
            || self.app.windows.prompt_view().is_some()
            || self.app.windows.image_modal().is_some()
            || self.app.windows.picker().is_some()
            || self.app.windows.pos_edit().is_some()
        {
            return;
        }
        let place = match at {
            Some((cx, cy)) => SpellPlace::At(cx, cy),
            None => SpellPlace::Above {
                input_area: self.input_area,
                top: self.top,
            },
        };
        let menu = match self.app.spell_menu() {
            Some(m) => m,
            None => return,
        };
        if let Some((rect, hits)) = place_spell_menu(f, menu, place) {
            self.app.layout.spell_area = rect;
            self.app.layout.spell_rows = hits;
        }
    }
}

/// Draw `menu` at `place`. Returns where it went and the screen row of each
/// entry (for clicks), or `None` when there is no room for it.
pub fn place_spell_menu(
    f: &mut Frame,
    menu: &crate::app::SpellMenu,
    place: SpellPlace,
) -> Option<(Rect, Vec<(u16, usize)>)> {
    let theme = theme::current();
    let screen = f.area();
    // In a window the menu may go above or below the cursor's row: the
    // larger side is the room it has.
    let avail = match place {
        SpellPlace::At(_, cy) => (cy as usize).max(screen.height.saturating_sub(cy + 1) as usize),
        SpellPlace::Above { input_area, top } => input_area.y.saturating_sub(top) as usize,
    };
    let chrome = theme.window_chrome(true, true);
    if avail < chrome as usize + 1 || screen.width < 8 {
        return None;
    }
    let shown = menu.sugg.len().min(8).min(avail - chrome as usize);
    let first = if menu.sel >= shown {
        menu.sel + 1 - shown
    } else {
        0
    };
    let want = menu.sugg.iter().map(|s| cols_of(s)).max().unwrap_or(0) + 2;
    let hint = " Tab next \u{b7} Enter pick \u{b7} Esc ";
    let title = format!(" {} ", menu.word);
    let pad = 2;
    let w = (want.max(cols_of(hint)).max(cols_of(&title)) as u16 + pad)
        .min(screen.width)
        .max(4);
    let h = shown as u16 + chrome;
    let rect = match place {
        SpellPlace::At(cx, cy) => {
            // Below the cursor's row when it is in the top half of the
            // screen, above it when in the bottom half; the other side when
            // the menu does not fit where it would go.
            let x = cx.min(screen.width.saturating_sub(w));
            let fits_below = cy + 1 + h <= screen.height;
            let fits_above = cy >= h;
            let below = if cy < screen.height / 2 {
                fits_below || !fits_above
            } else {
                !fits_above
            };
            let y = (if below { cy + 1 } else { cy - h }).min(screen.height.saturating_sub(h));
            Rect::new(x, y, w, h)
        }
        SpellPlace::Above { input_area, .. } => {
            let indent = 0;
            Rect::new(
                input_area.x + indent,
                input_area.y - h,
                w.min(input_area.width.saturating_sub(indent)),
                h,
            )
        }
    };
    let iw = (w - pad).min(rect.width.saturating_sub(pad)) as usize;

    let panel = Panel::plain()
        .title_line(Line::from(Span::styled(
            title,
            Style::default()
                .add_modifier(Modifier::UNDERLINED)
                .underline_color(theme.spell_color()),
        )))
        .bottom_line(Line::from(Span::styled(
            hint.to_string(),
            Style::default().fg(theme.muted),
        )));
    let inner = panel.frame(f, rect, theme);
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut hits: Vec<(u16, usize)> = Vec::new();
    for (n, s) in menu.sugg.iter().enumerate().skip(first).take(shown) {
        rows.push(menu_line(
            s,
            "",
            theme.accent,
            0,
            iw,
            n == menu.sel,
            theme,
        ));
        hits.push((inner.y + (n - first) as u16, n));
    }
    f.render_widget(Paragraph::new(rows), inner);
    Some((rect, hits))
}

// --------------------------------------------------------------- help

/// The help screen (`F1` / `/help`): the whole key and command list, wrapped
/// to the window and scrolling when it is taller than the screen.
pub struct HelpOverlay<'a> {
    pub app: &'a mut App,
    pub area: Rect,
}

impl Component for HelpOverlay<'_> {
    fn render(&mut self, f: &mut Frame, _area: Rect) {
        let theme = theme::current();
        // Narrow screens: the window takes the full width and long lines wrap.
        let w = 62u16.min(self.area.width);
        let pad = 2;
        let iw = (w as usize).saturating_sub(pad);
        let wrapped: Vec<String> = HELP.iter().flat_map(|l| wrap_help(l, iw)).collect();
        let chrome = theme.window_chrome(true, true);
        let hh = (wrapped.len() as u16 + chrome).min(self.area.height);
        let rect = centered(self.area, w, hh);
        f.render_widget(Clear, rect);
        // Taller than the screen: the window scrolls.
        let rows = rect.height.saturating_sub(chrome) as usize;
        let max_scroll = wrapped.len().saturating_sub(rows);
        self.app.layout.help_page = rows.max(1);
        self.app.layout.help_scroll = self.app.layout.help_scroll.min(max_scroll);
        let text: Vec<Line<'static>> = wrapped.iter().map(|l| Line::from(l.clone())).collect();
        let bottom = if max_scroll > 0 {
            format!(
                " \u{2191}/\u{2193} scroll \u{b7} any other key closes ({}/{}) ",
                self.app.layout.help_scroll + 1,
                max_scroll + 1
            )
        } else {
            " any key closes ".to_string()
        };
        let panel =
            Panel::new("help").bottom_line(Line::from(Span::styled(bottom, theme.hint_style())));
        let inner = panel.frame(f, rect, theme);
        let popup = Paragraph::new(text).scroll((self.app.layout.help_scroll as u16, 0));
        f.render_widget(popup, inner);
    }
}

// ------------------------------------------------------------- /prompt

/// The `/prompt` window: the whole prompt, scrollable, over the full area.
pub struct PromptOverlay<'a> {
    pub view: &'a mut PromptView,
}

impl Component for PromptOverlay<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        f.render_widget(Clear, area);
        let pad = 2;
        let iw = (area.width as usize).saturating_sub(pad).max(1);
        let rows = (area.height as usize)
            .saturating_sub(theme.window_chrome(true, true) as usize)
            .max(1);
        if self.view.wrapped_w != iw || self.view.wrapped.is_empty() {
            let mut lines: Vec<String> = Vec::new();
            for l in self.view.texts[self.view.tab.min(1)].split('\n') {
                lines.extend(wrap_rows(l, iw));
            }
            self.view.wrapped = lines;
            self.view.wrapped_w = iw;
        }
        let max_scroll = self.view.wrapped.len().saturating_sub(rows);
        self.view.page = rows;
        self.view.scroll = self.view.scroll.min(max_scroll);
        let shown: Vec<Line<'static>> = self
            .view
            .wrapped
            .iter()
            .skip(self.view.scroll)
            .take(rows)
            .map(|l| Line::from(l.clone()))
            .collect();
        let bottom = if max_scroll > 0 {
            format!(
                " \u{2191}/\u{2193} PgUp/PgDn scroll \u{b7} Tab page \u{b7} Esc closes ({}/{}) ",
                self.view.scroll + 1,
                max_scroll + 1
            )
        } else {
            " Tab page \u{b7} Esc closes ".to_string()
        };
        // The two pages as tabs in the title; the one showing is highlighted.
        let on = theme.menu_selected();
        let tab_style = |i: usize| {
            if self.view.tab == i {
                on
            } else {
                Style::default()
            }
        };
        let title = Line::from(vec![
            Span::raw(" prompt "),
            Span::styled(" 1 pre-prompt ", tab_style(0)),
            Span::raw(" "),
            Span::styled(" 2 post-prompt ", tab_style(1)),
            Span::raw(self.view.title.clone()),
        ]);
        let panel = Panel::plain()
            .title_line(title)
            .bottom_line(Line::from(Span::styled(bottom, theme.hint_style())));
        let inner = panel.frame(f, area, theme);
        f.render_widget(Paragraph::new(shown), inner);
    }
}

// -------------------------------------------------------------- pickers

/// The choose-one window of `/characters`, `/chats` and `/persona`: the
/// entries, with the keys on the bottom edge.
/// `full`: the window fills `area` (the start-up character window) instead of
/// being a centred box, and Esc quits instead of cancelling.
pub fn draw_picker(f: &mut Frame, area: Rect, p: &mut Picker, full: bool) {
    PickerView { picker: p, full }.render(f, area);
}

pub struct PickerView<'a> {
    pub picker: &'a mut Picker,
    pub full: bool,
}

impl Component for PickerView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let p = &mut *self.picker;
        let vis = p.visible();
        let rect = if self.full {
            area
        } else {
            let w = area.width.min(76);
            // The frame + one row per entry (+ the footer's guide lines
            // when the window carries any, e.g. `/presets`'s extra keys),
            // but never the whole screen.
            let foot_extra = if p.footer.is_empty() {
                0
            } else {
                p.footer.len() as u16 + 1
            };
            let want = vis.len().max(1) as u16 + theme.window_chrome(true, true) + foot_extra;
            let h = want
                .min(area.height.saturating_sub(2))
                .max(3)
                .min(area.height);
            centered(area, w, h)
        };
        f.render_widget(Clear, rect);

        let bottom: Line<'static> = if let Some(key) = &p.confirm {
            let shown = p
                .items
                .iter()
                .find(|i| i.key == *key)
                .map(|i| i.label.clone())
                .unwrap_or_else(|| key.clone());
            // Where deleting takes more with it (a character's chats) the window
            // says so. (The window is at most 76 columns wide, so the question is
            // kept short.)
            let text = if p.delete_what.is_empty() {
                format!(" Delete '{shown}'? y = yes, any other key = no ")
            } else {
                format!(
                    " Delete '{}'{}? y = yes, other = no ",
                    fit_cols(&shown, 12),
                    p.delete_what
                )
            };
            Line::from(Span::styled(text, Style::default().fg(theme.error)))
        } else if let Some((msg, is_err)) = &p.note {
            Line::from(Span::styled(
                format!(" {msg} "),
                Style::default().fg(if *is_err { theme.error } else { theme.success }),
            ))
        } else {
            let edit = if p.items.iter().any(|i| i.editable) {
                " \u{b7} e edit"
            } else {
                ""
            };
            let del = if p.items.iter().any(|i| i.deletable) {
                " \u{b7} d delete"
            } else {
                ""
            };
            let pos = if p.position_key && p.items.iter().any(|i| i.editable) {
                " \u{b7} p position"
            } else {
                ""
            };
            Line::from(Span::styled(
                format!(
                    " \u{2191}/\u{2193} move \u{b7} Enter choose{edit}{pos}{del} \u{b7} Esc {} ",
                    if self.full { "quit" } else { "cancel" }
                ),
                theme.hint_style(),
            ))
        };
        let panel = Panel::new(p.title.clone()).bottom_line(bottom);
        let inner = panel.frame(f, rect, theme);
        if inner.height < 1 || inner.width < 4 {
            return;
        }

        // Guide lines at the bottom, only when the list still has room above them.
        let foot_n = p.footer.len() as u16;
        let (list, foot) =
            if foot_n > 0 && inner.height >= foot_n + 1 + vis.len().max(1) as u16 {
                let lh = inner.height - foot_n - 1;
                (
                    Rect::new(inner.x, inner.y, inner.width, lh),
                    Some(Rect::new(inner.x, inner.y + lh + 1, inner.width, foot_n)),
                )
            } else {
                (inner, None)
            };
        if let Some(fr) = foot {
            let cols = fr.width as usize;
            let lines: Vec<Line<'static>> = p
                .footer
                .iter()
                .map(|t| {
                    Line::from(Span::styled(
                        fit_cols(&format!(" {t}"), cols),
                        Style::default().fg(theme.warning),
                    ))
                })
                .collect();
            f.render_widget(Paragraph::new(lines), fr);
        }
        let rows_n = list.height as usize;
        p.window = rect;
        p.rows = list;
        p.page = rows_n.max(1);

        // Keep the selected row in view.
        if p.sel >= vis.len() {
            p.sel = vis.len().saturating_sub(1);
        }
        if p.sel < p.first {
            p.first = p.sel;
        }
        if p.sel >= p.first + rows_n {
            p.first = p.sel + 1 - rows_n;
        }
        p.first = p.first.min(vis.len().saturating_sub(rows_n));

        // Entries.
        let cols = list.width as usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        if vis.is_empty() {
            lines.push(Line::from(Span::styled(
                "  nothing to choose",
                Style::default().fg(theme.muted),
            )));
        }
        for (i, &idx) in vis.iter().enumerate().skip(p.first).take(rows_n) {
            let it = &p.items[idx];
            let selected = i == p.sel;
            let mut left = format!("{} {}", cursor(selected), it.label);
            if it.current {
                left.push_str(" (current)");
            }
            let left = fit_cols(&left, cols);
            let used = cols_of(&left);
            let detail = if !it.detail.is_empty() && used + 4 < cols {
                fit_cols(&format!("  {}", it.detail), cols - used)
            } else {
                String::new()
            };
            let pad = " ".repeat(cols.saturating_sub(used + cols_of(&detail)));
            let (base, dim) = if selected {
                let s = theme.highlight();
                (s, s)
            } else {
                (Style::default(), Style::default().fg(theme.muted))
            };
            lines.push(Line::from(vec![
                Span::styled(left, base),
                Span::styled(detail, dim),
                Span::styled(pad, base),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list);
    }
}

// ------------------------------------------------------------ position

pub struct PosEditView<'a> {
    pub edit: &'a mut PosEdit,
}

impl Component for PosEditView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let e = &mut *self.edit;
        let rows = e.rows();
        let w = area.width.min(64);
        // The frame, the rows, an empty row and a line about the position.
        let want = rows.len() as u16 + theme.window_chrome(true, true) + 2;
        let h = want.min(area.height).max(3).min(area.height);
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);

        let bottom: Line<'static> = if let Some(msg) = &e.note {
            Line::from(Span::styled(
                format!(" {msg} "),
                Style::default().fg(theme.error),
            ))
        } else {
            Line::from(Span::styled(
                " \u{2191}/\u{2193} row \u{b7} \u{2190}/\u{2192} change \u{b7} Enter save \u{b7} Esc cancel ",
                theme.hint_style(),
            ))
        };
        let panel = Panel::new(format!(
            "position of {}",
            fit_cols(&e.label, (w as usize).saturating_sub(16))
        ))
        .bottom_line(bottom);
        let inner = panel.frame(f, rect, theme);
        if inner.height < 1 || inner.width < 4 {
            return;
        }
        let cols = inner.width as usize;
        e.window = rect;
        let shown = (rows.len() as u16).min(inner.height);
        e.rows_area = Rect::new(inner.x, inner.y, inner.width, shown);

        let mut lines: Vec<Line<'static>> = Vec::new();
        for r in rows.iter().take(shown as usize) {
            let selected = *r == e.sel;
            let value = match r {
                posedit::Row::Position => posedit::position_name(e.position),
                posedit::Row::Depth => e.depth.to_string(),
                posedit::Row::Role => posedit::role_name(e.role).to_string(),
            };
            let text = fit_cols(
                &format!(
                    "{} {:<9}\u{2039} {} \u{203a}",
                    cursor(selected),
                    r.label(),
                    value
                ),
                cols,
            );
            let pad = " ".repeat(cols.saturating_sub(cols_of(&text)));
            let style = if selected {
                theme.highlight()
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(text, style),
                Span::styled(pad, style),
            ]));
        }
        // An empty row, then what the chosen position does.
        if inner.height as usize > lines.len() + 1 {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                fit_cols(
                    &format!("  {}", posedit::position_note(e.position, e.depth, e.role)),
                    cols,
                ),
                Style::default().fg(theme.muted),
            )));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

// ----------------------------------------------------------------- asks

pub struct ImportAskView<'a> {
    pub ask: &'a mut ImportAsk,
}

impl Component for ImportAskView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let a = &mut *self.ask;
        let w = area.width.min(62);
        // The frame, the text, an empty row and the buttons.
        let text_rows = if a.lorebook.is_some() { 4 } else { 2 };
        let h = (text_rows as u16) + theme.window_chrome(true, true) + 2;
        let h = h.min(area.height).max(3).min(area.height);
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);

        let bottom: Line<'static> = if let Some(msg) = &a.note {
            Line::from(Span::styled(
                format!(" {msg} "),
                Style::default().fg(theme.error),
            ))
        } else {
            Line::from(Span::styled(
                " i import \u{b7} c / Esc cancel \u{b7} \u{2190}/\u{2192} choose \u{b7} Enter ",
                theme.hint_style(),
            ))
        };
        let panel = Panel::new("duplicate character").bottom_line(bottom);
        let inner = panel.frame(f, rect, theme);
        if inner.height < 1 || inner.width < 4 {
            return;
        }
        a.window = rect;
        let cols = inner.width as usize;
        let mut lines: Vec<Line<'static>> = vec![
            Line::from(fit_cols(
                &format!(" \"{}\" is already in your characters.", a.character),
                cols,
            )),
            Line::from(Span::styled(
                fit_cols(&format!(" Import it again as \"{}\"?", a.new_name), cols),
                Style::default().fg(theme.warning),
            )),
        ];
        if let Some((book, entries)) = &a.lorebook {
            lines.push(Line::from(fit_cols(
                &format!(
                    " Its lorebook ({} {}) is copied too,",
                    entries,
                    if *entries == 1 { "entry" } else { "entries" }
                ),
                cols,
            )));
            lines.push(Line::from(Span::styled(
                fit_cols(&format!(" as \"{book}\"."), cols),
                Style::default().fg(theme.warning),
            )));
        }
        // The buttons go on the last row of the window.
        let button_row = inner.height.saturating_sub(1);
        while (lines.len() as u16) < button_row {
            lines.push(Line::from(""));
        }
        lines.truncate(button_row as usize);
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(inner.x, inner.y, inner.width, button_row),
        );
        let rects = dialog_buttons(
            f,
            inner,
            &[("  Import  ", a.import), ("  Cancel  ", !a.import)],
        );
        a.import_area = rects[0];
        a.cancel_area = rects[1];
    }
}

pub struct LoreAskView<'a> {
    pub ask: &'a mut LoreAsk,
}

impl Component for LoreAskView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let a = &mut *self.ask;
        let w = area.width.min(60);
        // The frame, three lines of text, an empty row and the buttons.
        let h = (3 + theme.window_chrome(true, true) + 2)
            .min(area.height)
            .max(3);
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);

        let bottom: Line<'static> = if let Some(msg) = &a.note {
            Line::from(Span::styled(
                format!(" {msg} "),
                Style::default().fg(theme.error),
            ))
        } else {
            Line::from(Span::styled(
                " y yes \u{b7} n / Esc no \u{b7} \u{2190}/\u{2192} choose \u{b7} Enter ",
                theme.hint_style(),
            ))
        };
        let panel = Panel::new("lorebook").bottom_line(bottom);
        let inner = panel.frame(f, rect, theme);
        if inner.height < 1 || inner.width < 4 {
            return;
        }
        a.window = rect;
        let cols = inner.width as usize;
        let entries = format!(
            "{} entr{}",
            a.entries,
            if a.entries == 1 { "y" } else { "ies" }
        );
        let mut lines: Vec<Line<'static>> = vec![
            Line::from(fit_cols(
                &format!(" {} comes with a lorebook:", a.character),
                cols,
            )),
            Line::from(Span::styled(
                fit_cols(&format!(" {} ({})", a.book, entries), cols),
                Style::default().fg(theme.warning),
            )),
            Line::from(fit_cols(
                &format!(" Import it and link it to {}?", a.character),
                cols,
            )),
        ];
        // The buttons go on the last row of the window.
        let button_row = inner.height.saturating_sub(1);
        while (lines.len() as u16) < button_row {
            lines.push(Line::from(""));
        }
        lines.truncate(button_row as usize);
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(inner.x, inner.y, inner.width, button_row),
        );
        let rects = dialog_buttons(f, inner, &[("  Yes  ", a.yes), ("  No  ", !a.yes)]);
        a.yes_area = rects[0];
        a.no_area = rects[1];
    }
}

pub struct GreetAskView<'a> {
    pub ask: &'a mut GreetAsk,
}

impl Component for GreetAskView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let a = &mut *self.ask;
        let w = area.width.min(60);
        let h = (3 + theme.window_chrome(true, true) + 2)
            .min(area.height)
            .max(3);
        let rect = centered(area, w, h);
        f.render_widget(Clear, rect);

        let bottom: Line<'static> = if let Some(msg) = &a.note {
            Line::from(Span::styled(
                format!(" {msg} "),
                Style::default().fg(theme.error),
            ))
        } else {
            Line::from(Span::styled(
                " y yes \u{b7} n / Esc no \u{b7} \u{2190}/\u{2192} choose \u{b7} Enter ",
                theme.hint_style(),
            ))
        };
        let panel = Panel::new("delete greeting").bottom_line(bottom);
        let inner = panel.frame(f, rect, theme);
        if inner.height < 1 || inner.width < 4 {
            return;
        }
        a.window = rect;
        let cols = inner.width as usize;
        let mut lines: Vec<Line<'static>> = vec![
            Line::from(fit_cols(&format!(" Delete {}?", a.what), cols)),
            Line::from(fit_cols(
                " It is removed from this chat and from the card, if it is there.",
                cols,
            )),
        ];
        // The buttons go on the last row of the window.
        let button_row = inner.height.saturating_sub(1);
        while (lines.len() as u16) < button_row {
            lines.push(Line::from(""));
        }
        lines.truncate(button_row as usize);
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(inner.x, inner.y, inner.width, button_row),
        );
        let rects = dialog_buttons(f, inner, &[("  Yes  ", a.yes), ("  No  ", !a.yes)]);
        a.yes_area = rects[0];
        a.no_area = rects[1];
    }
}

/// The `/new-greeting` window: a panel like the other questions, with the
/// greeting being written inside it (the `MultiEdit` editor: selection and
/// macros styled as in the other text windows) and *Cancel* at the left,
/// *Save card* at the right on its last inner row — inside the frame, not
/// floating under it.
pub struct GreetEditView<'a> {
    pub edit: &'a mut GreetEdit,
}

impl Component for GreetEditView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let e = &mut *self.edit;
        let w = area.width.min(90);
        let chrome = theme.window_chrome(true, true);
        let h = (10 + chrome + 1).min(area.height).max(3);
        let rect = centered(area, w, h);
        e.window = rect;
        e.cancel_area = Rect::default();
        e.save_area = Rect::default();

        let command = e.edit.input.mode == crate::input::Mode::Command;
        let bottom_spans: Vec<Span<'static>> = if command {
            vec![Span::styled(
                format!(" :{}", e.edit.input.command_text()),
                Style::default().fg(theme.muted),
            )]
        } else if let Some((msg, err)) = &e.edit.note {
            vec![Span::styled(
                format!(" {msg} "),
                Style::default().fg(if *err { theme.error } else { theme.success }),
            )]
        } else {
            let mut spans = Vec::new();
            if e.edit.input.vim_enabled() {
                spans.push(crate::fmttui::mode_tag(&e.edit.input));
                spans.push(Span::raw(" "));
            }
            if let Some(hint) = e.edit.hint {
                spans.push(Span::styled(format!(" {hint} "), theme.hint_style()));
            }
            spans
        };
        let bottom_cols: usize = bottom_spans.iter().map(|s| cols_of(&s.content)).sum();
        let panel = Panel::new("new greeting").bottom_line(Line::from(bottom_spans));
        let inner = panel.frame(f, rect, theme);
        if inner.height < 2 || inner.width < 4 {
            return;
        }
        // The buttons go on the last row inside the panel: Cancel at the
        // left edge, Save card at the right.
        let btn_y = inner.y + inner.height - 1;
        let cancel_label = "  Cancel  ";
        let save_label = "  Save card  ";
        let cw = cols_of(cancel_label) as u16;
        let sw = cols_of(save_label) as u16;
        let btn_style = |on: bool| {
            if on {
                theme.highlight()
            } else {
                Style::default()
            }
        };
        if inner.width > cw + sw {
            let cancel_rect = Rect::new(inner.x, btn_y, cw, 1);
            let save_rect = Rect::new(inner.x + inner.width - sw, btn_y, sw, 1);
            f.render_widget(
                Paragraph::new(Span::styled(cancel_label, btn_style(!e.save_lit))),
                cancel_rect,
            );
            f.render_widget(
                Paragraph::new(Span::styled(save_label, btn_style(e.save_lit))),
                save_rect,
            );
            e.cancel_area = cancel_rect;
            e.save_area = save_rect;
        }

        // The text above the buttons, styled as in the other text windows:
        // the selection inverted, macros in the primary colour.
        let text_area = Rect::new(inner.x, inner.y, inner.width, inner.height - 1);
        let iw = text_area.width as usize;
        let (lines, (cr, cc), starts) =
            crate::ui::layout_input(&e.edit.input.text, e.edit.input.cursor, iw.max(1));
        let rows = text_area.height as usize;
        if cr < e.scroll {
            e.scroll = cr;
        } else if cr >= e.scroll + rows {
            e.scroll = cr + 1 - rows;
        }
        e.scroll = e.scroll.min(lines.len().saturating_sub(1));
        let sel = e.edit.input.selection();
        let hi = Style::default().fg(theme.badge_fg).bg(theme.accent);
        let macros = crate::ui::macro_ranges(&e.edit.input.text.chars().collect::<Vec<_>>());
        let macro_style = theme.macro_style();
        let mut shown: Vec<Line<'static>> = Vec::new();
        for r in e.scroll..(e.scroll + rows).min(lines.len()) {
            let row_end = starts[r] + lines[r].chars().count();
            let has_macro = macros.iter().any(|&(a, b)| a < row_end && b > starts[r]);
            if sel.is_some() || has_macro {
                let mut spans: Vec<Span<'static>> = Vec::new();
                let mut buf = String::new();
                let mut cur = Style::default();
                for (j, c) in lines[r].chars().enumerate() {
                    let i = starts[r] + j;
                    let st = if sel.map_or(false, |(a, b)| i >= a && i < b) {
                        hi
                    } else if macros.iter().any(|&(a, b)| i >= a && i < b) {
                        macro_style
                    } else {
                        Style::default()
                    };
                    if !buf.is_empty() && st != cur {
                        spans.push(Span::styled(std::mem::take(&mut buf), cur));
                    }
                    cur = st;
                    buf.push(c);
                }
                if !buf.is_empty() {
                    spans.push(Span::styled(buf, cur));
                }
                shown.push(Line::from(spans));
            } else {
                shown.push(Line::from(lines[r].clone()));
            }
        }
        while shown.len() < rows {
            shown.push(Line::from(""));
        }
        f.render_widget(Paragraph::new(shown), text_area);

        // The cursor: on the `:` line while that is open, else in the text.
        if command {
            let col = rect.x + 1 + bottom_cols.min(rect.width.saturating_sub(2) as usize) as u16;
            f.set_cursor_position((col.min(rect.x + rect.width.saturating_sub(1)), rect.y + rect.height - 1));
        } else {
            f.set_cursor_position((
                text_area.x + cc.min(iw) as u16,
                text_area.y + (cr - e.scroll.min(cr)) as u16,
            ));
        }
    }
}

// -------------------------------------------------------------- picture

pub struct ImageModalView<'a> {
    pub m: &'a mut ImageModal,
}

impl Component for ImageModalView<'_> {
    fn render(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let m = &mut *self.m;
        // Inside the frame: `side` columns by `side / 2` rows = `side` x `side` rows.
        let pad_x = 2;
        let chrome = theme.window_chrome(true, true);
        let side = (area.width.saturating_sub(pad_x) as u32)
            .min(area.height.saturating_sub(chrome) as u32 * 2)
            .max(2)
            & !1;
        let rect = centered(area, side as u16 + pad_x, (side / 2) as u16 + chrome);
        f.render_widget(Clear, rect);
        let panel = Panel::new(m.title.clone()).bottom_line(Line::from(Span::styled(
            " any key closes ",
            theme.hint_style(),
        )));
        let inner = panel.frame(f, rect, theme);
        if m.is_graphics() {
            // The terminal draws the picture itself (main loop, after this frame).
            m.want = Some(m.fit(inner));
            return;
        }
        let lines: Vec<Line<'static>> = m
            .rows(side)
            .into_iter()
            .map(|r| {
                Line::from(
                    r.into_iter()
                        .map(|(t, b)| Span::styled("\u{2580}", Style::default().fg(t).bg(b)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        f.render_widget(Paragraph::new(lines), inner);
    }
}
