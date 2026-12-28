//! Everything drawn over the chat screen: the menus above the input box, the
//! help screen, the `/prompt` window, the choose-one windows (`/chars`,
//! `/chats`, `/persona`), the position window, the import and greeting
//! questions, and the card picture.

use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::editor::comment_row;
use super::frame::{
    AskRender, GreetEditRender, ImageRender, PickerRender, PosEditRender, PromptRender,
    SearchRender,
};
use super::help;
use super::text::{
    centered, cols_of, fit_cols, scroll_indicator, tail_cols, text_styles, wrap_rows,
};
use super::widgets::{
    dialog_buttons, is_hovered, menu_line, render_status_line, Button, Component, Panel,
};
use crate::app::{App, Layout as AppLayout, PromptView};
use crate::charimg::ImageModal;
use crate::greetask::GreetAsk;
use crate::greetedit::GreetEdit;
use crate::importask::ImportAsk;
use crate::keybinds::Keybinds;
use crate::loreask::LoreAsk;
use crate::picker::Picker;
use crate::posedit::{self, PosEdit};
use crate::search::ChatSearch;
use crate::theme;

// ------------------------------------------------------------ list menus

/// The `/command` menu and, after `/import `, the folder menu: a small list
/// that opens just above the input box. Tab / Shift+Tab / the arrows move the
/// highlighted entry and fill it into the box, a click fills one in too.
pub struct CommandMenu<'a> {
    pub app: &'a App,
    pub layout: &'a mut AppLayout,
    pub input_area: Rect,
    pub top: u16,
}

impl CommandMenu<'_> {
    pub fn render(&mut self, f: &mut Frame, _area: Rect) {
        self.layout.comp_area = Rect::default();
        self.layout.comp_rows.clear();
        self.layout.path_rows.clear();
        // After `/import `, the menu lists paths instead of commands.
        if let Some((list, sel, _)) = self.app.path_completion() {
            self.draw_paths(f, &list, sel);
            return;
        }
        let Some((list, sel, _)) = self.app.completion() else {
            return;
        };
        let theme = theme::current();
        // Room for the frame plus a few entries.
        let avail = self.input_area.y.saturating_sub(self.top) as usize;
        let rows = avail.saturating_sub(theme.window_chrome(false, true) as usize);
        if rows < 1 || self.input_area.width < 8 {
            return;
        }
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
        let pad = 2;
        let w = (want as u16 + pad).min(self.input_area.width).max(4);
        let iw = (w - pad) as usize;
        // Grouped section headers only when the list is long enough to need
        // them; a filtered short list stays a flat, quiet list.
        let grouped = list.len() >= 12;
        enum MenuRow {
            Header(&'static str),
            /// A blank row between two groups (never before the first).
            Spacer,
            Entry(usize),
        }
        let mut menu: Vec<MenuRow> = Vec::new();
        if grouped {
            let mut last = "";
            for (n, c) in list.iter().enumerate() {
                let sec = c.section;
                if sec != last {
                    if !last.is_empty() {
                        menu.push(MenuRow::Spacer);
                    }
                    menu.push(MenuRow::Header(sec));
                    last = sec;
                }
                menu.push(MenuRow::Entry(n));
            }
        } else {
            menu.extend((0..list.len()).map(MenuRow::Entry));
        }
        let sel_line = menu
            .iter()
            .position(|r| matches!(r, MenuRow::Entry(n) if *n == sel))
            .unwrap_or(0);
        let capacity = rows.min(12);
        let overflow = menu.len() > capacity;
        let mut first = 0usize;
        if overflow {
            if sel_line >= capacity {
                first = sel_line + 1 - capacity;
            }
            first = first.min(menu.len().saturating_sub(capacity));
            // Never open the window on a spacer row: it would just waste
            // the top line (show one line fewer instead).
            if matches!(menu.get(first), Some(MenuRow::Spacer)) {
                first += 1;
            }
        }
        let shown_lines = menu.len().saturating_sub(first).min(capacity);
        let h = shown_lines as u16 + theme.window_chrome(false, overflow);
        let rect = Rect::new(
            self.input_area.x,
            self.input_area.y - h,
            w.min(self.input_area.width),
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
        let hover = self.app.hover_pos();
        for (line_i, row) in menu.iter().enumerate().skip(first).take(shown_lines) {
            let y = inner.y + (line_i - first) as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            match row {
                MenuRow::Spacer => {
                    f.render_widget(Paragraph::new(Line::from("")), row_rect);
                }
                MenuRow::Header(title) => {
                    f.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            fit_cols(&format!("  {}", title.to_uppercase()), iw),
                            Style::default()
                                .fg(theme.muted)
                                .add_modifier(Modifier::BOLD),
                        ))),
                        row_rect,
                    );
                }
                MenuRow::Entry(n) => {
                    let c = list[*n];
                    let line =
                        menu_line(&label(c), c.desc, theme.fg, label_w, iw, *n == sel, theme);
                    let mut button = Button::row(line)
                        .selected(*n == sel)
                        .hovered(is_hovered(row_rect, hover));
                    button.render(f, row_rect);
                    self.layout.comp_rows.push((y, c.name));
                }
            }
        }
        self.layout.comp_area = rect;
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
        let hover = self.app.hover_pos();
        for (n, e) in list.iter().enumerate().skip(first).take(shown) {
            let color = if e.is_dir { theme.accent } else { theme.fg };
            let y = inner.y + (n - first) as u16;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let line = menu_line(&label(e), &desc(e), color, label_w, iw, n == sel, theme);
            let mut button = Button::row(line)
                .selected(n == sel)
                .hovered(is_hovered(row_rect, hover));
            button.render(f, row_rect);
            self.layout.path_rows.push((y, n));
        }
        self.layout.comp_area = rect;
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
    pub app: &'a App,
    pub layout: &'a mut AppLayout,
    pub input_area: Rect,
    pub top: u16,
    /// The chat input box's text cursor, when it is on screen.
    pub input_cursor: Option<(u16, u16)>,
    /// The form cursor from this frame's card render (when a card is open).
    pub card_cursor: Option<(u16, u16)>,
}

impl SpellMenuView<'_> {
    pub fn render(&mut self, f: &mut Frame, _area: Rect) {
        self.layout.spell_area = Rect::default();
        self.layout.spell_rows.clear();
        // The cursor cell to anchor at: the focused field's in a window,
        // otherwise the chat box's.
        let in_window = self.app.ui.windows.card_modal().is_some();
        let at = if in_window {
            self.card_cursor
        } else {
            self.input_cursor
        };
        // The `/command` menu takes the place when it is showing.
        if !in_window && (self.app.completion().is_some() || self.app.path_completion().is_some()) {
            return;
        }
        // In a window with no cursor on screen (a picker is open, or the
        // cursor scrolled away) the menu hides; in the chat it falls back
        // to above the box below.
        if (in_window && at.is_none())
            || self.app.ui.windows.show_help()
            || self.app.ui.windows.prompt_view().is_some()
            || self.app.ui.windows.search().is_some()
            || self.app.ui.windows.image_modal().is_some()
            || self.app.ui.windows.picker().is_some()
            || self.app.ui.windows.pos_edit().is_some()
            || self.app.ui.windows.greet_edit().is_some()
            || self.app.ui.windows.greet_ask().is_some()
            || self.app.ui.windows.lore_ask().is_some()
            || self.app.ui.windows.import_ask().is_some()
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
        if let Some((rect, hits)) = place_spell_menu(f, menu, place, self.app.hover_pos()) {
            self.layout.spell_area = rect;
            self.layout.spell_rows = hits;
        }
    }
}

/// Draw `menu` at `place`. Returns where it went and the screen row of each
/// entry (for clicks), or `None` when there is no room for it.
pub fn place_spell_menu(
    f: &mut Frame,
    menu: &crate::app::SpellMenu,
    place: SpellPlace,
    hover: Option<Position>,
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
    let mut hits: Vec<(u16, usize)> = Vec::new();
    for (n, s) in menu.sugg.iter().enumerate().skip(first).take(shown) {
        let y = inner.y + (n - first) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let line = menu_line(s, "", theme.accent, 0, iw, n == menu.sel, theme);
        let mut button = Button::row(line)
            .selected(n == menu.sel)
            .hovered(is_hovered(row_rect, hover));
        button.render(f, row_rect);
        hits.push((y, n));
    }
    Some((rect, hits))
}

// --------------------------------------------------------------- help

/// A searchable shortcut/command reference (`F1` / `/help`): sections stay
/// grouped, typing filters every entry, recent commands appear first, and the
/// full reference remains scrollable.
pub struct HelpOverlay<'a> {
    pub area: Rect,
    pub layout: &'a mut AppLayout,
    pub query: &'a str,
    pub recent: &'a [String],
    pub keybinds: &'a Keybinds,
}

struct HelpRow {
    key: String,
    desc: &'static str,
}

impl HelpOverlay<'_> {
    fn matches(query: &str, key: &str, desc: &str, section: &str) -> bool {
        if query.trim().is_empty() {
            return true;
        }
        let hay = format!("{key} {desc} {section}").to_lowercase();
        query
            .split_whitespace()
            .all(|w| hay.contains(&w.to_lowercase()))
    }

    fn wrap_entry(
        key: &str,
        desc: &str,
        width: usize,
        theme: crate::theme::Theme,
    ) -> Vec<Line<'static>> {
        let key_w = 20.min(width.saturating_sub(8)).max(4);
        // Fit the key to its column by display width so long or wide keys
        // cannot push the description past the screen edge.
        let key_cell = fit_cols(key, key_w);
        let key_pad = key_w.saturating_sub(cols_of(&key_cell));
        let indent = format!(" {}{} ", key_cell, " ".repeat(key_pad));
        let lead = cols_of(&indent);
        let desc_w = width.saturating_sub(lead).max(1);
        let rows = wrap_rows(desc, desc_w);
        let mut out = Vec::new();
        for (i, row) in rows.into_iter().enumerate() {
            if i == 0 {
                out.push(Line::from(vec![
                    Span::styled(indent.clone(), theme.menu_selected()),
                    Span::raw(row),
                ]));
            } else {
                out.push(Line::from(format!("{}{}", " ".repeat(lead), row)));
            }
        }
        out
    }

    pub fn render(&mut self, f: &mut Frame, _area: Rect) {
        let theme = theme::current();
        let area = self.area;
        self.layout.help_query_area = Rect::default();
        if area.width < 12 || area.height < 5 {
            return;
        }
        let query = self.query;
        let all_sections = help::sections(self.keybinds);
        let mut sections: Vec<(&'static str, Vec<HelpRow>)> = Vec::new();
        if query.trim().is_empty() && !self.recent.is_empty() {
            let mut rows: Vec<HelpRow> = Vec::new();
            for name in self.recent {
                'search: for sec in &all_sections {
                    for e in &sec.entries {
                        let key = e.key.trim_start_matches('/');
                        let head = key.split_whitespace().next().unwrap_or("");
                        if head == name {
                            rows.push(HelpRow {
                                key: e.key.clone(),
                                desc: e.desc,
                            });
                            break 'search;
                        }
                    }
                }
            }
            if !rows.is_empty() {
                sections.push(("Recent", rows));
            }
        }
        for sec in &all_sections {
            let rows: Vec<HelpRow> = sec
                .entries
                .iter()
                .filter(|e| Self::matches(query, &e.key, e.desc, sec.title))
                .map(|e| HelpRow {
                    key: e.key.clone(),
                    desc: e.desc,
                })
                .collect();
            if !rows.is_empty() {
                sections.push((sec.title, rows));
            }
        }

        let iw = area.width.saturating_sub(2) as usize;
        let mut lines: Vec<Line<'static>> = Vec::new();
        if sections.is_empty() {
            lines.push(Line::from(Span::styled(
                " no matches: press Backspace or Esc to clear the search",
                theme.muted_style(),
            )));
        }
        for (title, rows) in &sections {
            lines.push(Line::from(Span::styled(
                format!(" {}", title),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            )));
            for row in rows {
                lines.extend(Self::wrap_entry(&row.key, row.desc, iw, theme));
            }
        }

        // Quiet full-screen shell: header, search line, grouped results and
        // one footer hint row.
        let header = Rect::new(area.x, area.y, area.width, 1);
        let title = Span::styled(
            " Help",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        );
        let hint = Span::styled(
            "type to search \u{b7} Esc close ",
            Style::default().fg(theme.muted),
        );
        render_status_line(f, header, vec![title], Some(hint));

        let search_area = Rect::new(area.x, area.y + 1, area.width, 1);
        self.layout.help_query_area = search_area;
        let search_label = " Search  ";
        let mut search_spans = vec![Span::styled(
            search_label,
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        )];
        if !query.is_empty() {
            let room = (area.width as usize).saturating_sub(cols_of(search_label) + 1);
            search_spans.push(Span::raw(tail_cols(query, room)));
        }
        search_spans.push(Span::styled(
            "\u{258c}",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        f.render_widget(Paragraph::new(Line::from(search_spans)), search_area);

        let content_y = area.y + 3;
        let footer_y = area.y + area.height - 1;
        let content_rows = footer_y.saturating_sub(1).saturating_sub(content_y) as usize;
        let total = lines.len();
        let max_scroll = total.saturating_sub(content_rows);
        self.layout.help_page = content_rows.max(1);
        self.layout.help_scroll = self.layout.help_scroll.min(max_scroll);
        let scroll = self.layout.help_scroll;
        let content_area = Rect::new(area.x + 1, content_y, iw as u16, content_rows as u16);
        let visible: Vec<Line<'static>> =
            lines.into_iter().skip(scroll).take(content_rows).collect();
        f.render_widget(Paragraph::new(visible), content_area);

        let footer = Rect::new(area.x, footer_y, area.width, 1);
        let left = vec![Span::styled(
            format!(
                " {} scroll \u{b7} {} close",
                self.keybinds.compact(crate::keybinds::Action::CursorDown),
                self.keybinds.compact(crate::keybinds::Action::Stop)
            ),
            Style::default().fg(theme.muted),
        )];
        let right = scroll_indicator(scroll, content_rows.max(1), total)
            .map(|s| Span::styled(format!("{s} "), Style::default().fg(theme.muted)));
        render_status_line(f, footer, left, right);
    }
}

// ------------------------------------------------------------- /prompt

/// The `/prompt` window: a quiet full-screen viewer with tabs and wrapped
/// prose, the way the prompt is actually sent.
pub fn draw_prompt(f: &mut Frame, area: Rect, view: &PromptView) -> PromptRender {
    let theme = theme::current();
    if area.width < 12 || area.height < 5 {
        return PromptRender {
            wrapped: view.wrapped.clone(),
            wrapped_w: view.wrapped_w,
            page: view.page.max(1),
            scroll: view.scroll,
        };
    }
    let iw = (area.width as usize).saturating_sub(2).max(1);
    let rows = (area.height as usize).saturating_sub(4).max(1);
    let total = view.texts[view.tab.min(1)].split('\n').count();
    let _ = total;
    let (wrapped, wrapped_w) = if view.wrapped_w != iw || view.wrapped.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        for l in view.texts[view.tab.min(1)].split('\n') {
            lines.extend(wrap_rows(l, iw));
        }
        (lines, iw)
    } else {
        (view.wrapped.clone(), view.wrapped_w)
    };
    let max_scroll = wrapped.len().saturating_sub(rows);
    let scroll = view.scroll.min(max_scroll);

    // Header: title, numbered page tabs, right-aligned size metadata.
    let header = Rect::new(area.x, area.y, area.width, 1);
    let on = theme.menu_selected();
    let tab_style = |i: usize| {
        if view.tab == i {
            on
        } else {
            Style::default().fg(theme.muted)
        }
    };
    let left = vec![
        Span::styled(
            " Prompt",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("1 pre-prompt", tab_style(0)),
        Span::raw("   "),
        Span::styled("2 post-prompt", tab_style(1)),
    ];
    let stats = view
        .title
        .trim()
        .trim_start_matches('\u{b7}')
        .trim()
        .to_string();
    let right = (!stats.is_empty())
        .then(|| Span::styled(format!("{stats} "), Style::default().fg(theme.muted)));
    render_status_line(f, header, left, right);

    let content_area = Rect::new(area.x + 1, area.y + 2, iw as u16, rows as u16);
    let shown: Vec<Line<'static>> = wrapped
        .iter()
        .skip(scroll)
        .take(rows)
        .map(|l| {
            let styles = text_styles(&l.chars().collect::<Vec<_>>());
            comment_row(l, 0, Style::default(), &[], &styles)
        })
        .collect();
    f.render_widget(Paragraph::new(shown), content_area);

    let footer = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    let left = vec![Span::styled(
        " Tab/1-2 page \u{b7} \u{2191}\u{2193} scroll \u{b7} Esc close",
        Style::default().fg(theme.muted),
    )];
    let right = scroll_indicator(scroll, rows, wrapped.len())
        .map(|s| Span::styled(format!("{s} "), Style::default().fg(theme.muted)));
    render_status_line(f, footer, left, right);
    PromptRender {
        wrapped,
        wrapped_w,
        page: rows,
        scroll,
    }
}

// ------------------------------------------------------------- /search

/// The `/search` window: a quiet full-screen shell over the current chat with
/// a live query line, one row per matching message (speaker and context with
/// the matched terms highlighted), selection and a jump hint footer.
pub fn draw_search(
    f: &mut Frame,
    area: Rect,
    s: &ChatSearch,
    hover: Option<Position>,
) -> SearchRender {
    let theme = theme::current();
    let mut out = SearchRender {
        rows: s.rows,
        first: s.first,
        page: s.page.max(1),
        sel: s.sel,
        query_area: Rect::default(),
    };
    if area.width < 12 || area.height < 5 {
        return out;
    }
    let iw = area.width.saturating_sub(2) as usize;
    let total = s.hits.len();
    let sel = s.sel.min(total.saturating_sub(1));

    // Header: title and result count.
    let header = Rect::new(area.x, area.y, area.width, 1);
    let title = Span::styled(
        " Search",
        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
    );
    let count = if s.query.trim().is_empty() {
        " this chat ".to_string()
    } else if total == 0 {
        " no matches ".to_string()
    } else {
        format!(" {} match{} ", total, if total == 1 { "" } else { "es" })
    };
    let right = Some(Span::styled(count, Style::default().fg(theme.muted)));
    render_status_line(f, header, vec![title], right);

    // The live query line, with the cursor at the end. Long queries keep
    // their tail visible.
    let search_area = Rect::new(area.x, area.y + 1, area.width, 1);
    out.query_area = search_area;
    let label = " Search  ";
    let room = (area.width as usize).saturating_sub(cols_of(label) + 1);
    let shown = tail_cols(&s.query, room);
    let spans = vec![
        Span::styled(
            label,
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(shown),
        Span::styled(
            "\u{258c}",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    f.render_widget(Paragraph::new(Line::from(spans)), search_area);

    // Results: one row per matching message, kept in view around the
    // selection.
    let content_y = area.y + 3;
    let footer_y = area.y + area.height - 1;
    let rows_n = footer_y.saturating_sub(1).saturating_sub(content_y) as usize;
    let content_area = Rect::new(area.x + 1, content_y, iw as u16, rows_n as u16);
    let mut first = s.first;
    if sel < first {
        first = sel;
    }
    if rows_n > 0 && sel >= first + rows_n {
        first = sel + 1 - rows_n;
    }
    first = first.min(total.saturating_sub(rows_n));
    out.rows = content_area;
    out.first = first;
    out.page = rows_n.max(1);
    out.sel = sel;

    let dim = Style::default().fg(theme.muted);
    if s.query.trim().is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(" type to search this chat", dim)),
            content_area,
        );
    } else if total == 0 {
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(&format!(" no messages match \"{}\"", s.query.trim()), iw),
                dim,
            )),
            content_area,
        );
    } else {
        for (i, hit) in s.hits.iter().enumerate().skip(first).take(rows_n) {
            let selected = i == sel;
            let cap = iw.saturating_sub(3).clamp(1, 30);
            let lead = fit_cols(&format!("  #{:<3} {}", hit.message + 1, hit.speaker), cap);
            let lead_w = cols_of(&lead);
            let sep = if iw >= lead_w + 3 { "  " } else { "" };
            let avail = iw.saturating_sub(lead_w + cols_of(sep)).max(1);
            let (snip, marks) = hit.snippet(avail);
            let lead_style = if selected {
                theme.menu_selected()
            } else {
                theme.muted_style()
            };
            let base_style = if selected {
                Style::default().fg(theme.fg)
            } else {
                Style::default()
            };
            let mut spans = vec![Span::styled(lead, lead_style), Span::raw(sep.to_string())];
            let chars: Vec<char> = snip.chars().collect();
            let mut pos = 0usize;
            for (a, b) in marks {
                let a = a.min(chars.len());
                let b = b.min(chars.len());
                if a > pos {
                    spans.push(Span::styled(
                        chars[pos..a].iter().collect::<String>(),
                        base_style,
                    ));
                }
                if b > a {
                    spans.push(Span::styled(
                        chars[a..b].iter().collect::<String>(),
                        theme.search_match(),
                    ));
                }
                pos = pos.max(b);
            }
            if pos < chars.len() {
                spans.push(Span::styled(
                    chars[pos..].iter().collect::<String>(),
                    base_style,
                ));
            }
            let row_rect = Rect::new(
                content_area.x,
                content_area.y + (i - first) as u16,
                content_area.width,
                1,
            );
            let mut button = Button::row(Line::from(spans))
                .selected(selected)
                .hovered(is_hovered(row_rect, hover));
            button.render(f, row_rect);
        }
    }

    // Footer: how to drive the window, and which results are showing.
    let footer = Rect::new(area.x, footer_y, area.width, 1);
    let left = vec![Span::styled(
        " type to search \u{b7} \u{2191}\u{2193} choose \u{b7} Enter jump \u{b7} Esc close",
        theme.hint_style(),
    )];
    let right = scroll_indicator(first, rows_n.max(1), total)
        .map(|t| Span::styled(format!("{t} "), Style::default().fg(theme.muted)));
    render_status_line(f, footer, left, right);
    out
}

// -------------------------------------------------------------- pickers

/// The hint / question / note line at the bottom of a picker.
fn picker_bottom_line(p: &Picker, full: bool) -> Line<'static> {
    let theme = theme::current();
    if let Some(key) = &p.confirm {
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
                if full { "quit" } else { "cancel" }
            ),
            theme.hint_style(),
        ))
    }
}

/// Draw the entries into `list`, keep the selection in view, and fill in the
/// measured geometry of the picker.
fn draw_picker_rows(
    f: &mut Frame,
    list: Rect,
    p: &Picker,
    vis: &[usize],
    out: &mut PickerRender,
    hover: Option<Position>,
) {
    let theme = theme::current();
    let rows_n = list.height as usize;
    out.rows = list;
    out.page = rows_n.max(1);

    // Keep the selected row in view.
    let mut sel = p.sel;
    let mut first = p.first;
    if sel >= vis.len() {
        sel = vis.len().saturating_sub(1);
    }
    if sel < first {
        first = sel;
    }
    if sel >= first + rows_n {
        first = sel + 1 - rows_n;
    }
    first = first.min(vis.len().saturating_sub(rows_n));
    out.sel = sel;
    out.first = first;

    // Entries.
    let cols = list.width as usize;
    if vis.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  nothing to choose",
                Style::default().fg(theme.muted),
            ))),
            list,
        );
        return;
    }
    for (i, &idx) in vis.iter().enumerate().skip(first).take(rows_n) {
        let it = &p.items[idx];
        let selected = i == sel;
        let star = if it.current { "* " } else { "" };
        let left = format!("  {}{}", star, it.label);
        let left = fit_cols(&left, cols);
        let used = cols_of(&left);
        let detail = if !it.detail.is_empty() && used + 4 < cols {
            fit_cols(&format!("  {}", it.detail), cols - used)
        } else {
            String::new()
        };
        // The selected or hovered row gets the shared button-row highlight;
        // detail stays quiet when unselected.
        let base = if selected {
            theme.menu_selected()
        } else {
            Style::default()
        };
        let dim = Style::default().fg(theme.muted);
        let pad = " ".repeat(cols.saturating_sub(used + cols_of(&detail)));
        let line = Line::from(vec![
            Span::styled(left, base),
            Span::styled(detail, dim),
            Span::raw(pad),
        ]);
        let row_rect = Rect::new(list.x, list.y + (i - first) as u16, list.width, 1);
        let mut button = Button::row(line)
            .selected(selected)
            .hovered(is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }
}

/// The start-up character screen: no border, the TARPI mark centred in the
/// middle of the screen (`ta` and `i` muted, `rp` bright), a gap under it,
/// and the character list below. Esc quits instead of cancelling.
fn draw_startup_picker(
    f: &mut Frame,
    area: Rect,
    p: &Picker,
    hover: Option<Position>,
) -> PickerRender {
    let theme = theme::current();
    let vis = p.visible();
    let mut out = PickerRender {
        window: area,
        rows: Rect::default(),
        page: 1,
        sel: p.sel,
        first: p.first,
    };
    f.render_widget(Clear, area);
    if area.width == 0 || area.height == 0 {
        return out;
    }

    // The 21-column mark, as three lines: left `ta`, middle `rp`, right `i`.
    const BANNER_W: u16 = 21;
    const BANNER_H: u16 = 3;
    const BANNER_ROWS: [[&str; 3]; 3] = [
        [" █   ▀▀▀█", "█▀▀▀ █▀▀█", "▀"],
        ["▀█▀  █▀▀█", "█    █  █", "█"],
        [" ▀▀  ▀▀▀▀", "▀    █▀▀▀", "▀"],
    ];

    // First-run guide lines sit above a blank row and the bottom hint; only
    // keep the guide when there is still room for the mark and the list.
    let guide_w = (area.width as usize).saturating_sub(4).max(1);
    let mut foot_lines: Vec<String> = p
        .footer
        .iter()
        .flat_map(|t| wrap_rows(t, guide_w))
        .collect();
    if !foot_lines.is_empty() {
        let reserved = 1 + foot_lines.len() as u16 + 1;
        if area.height.saturating_sub(reserved) < BANNER_H + 1 + 1 {
            foot_lines.clear();
        }
    }
    let hint_y = area.y + area.height - 1;
    let foot_n = foot_lines.len() as u16;
    let blank_above_hint = hint_y.saturating_sub(1);
    let guide_y = blank_above_hint.saturating_sub(foot_n);
    let footer_top = if foot_n > 0 {
        guide_y.saturating_sub(1)
    } else {
        blank_above_hint
    };
    let content_h = footer_top.saturating_sub(area.y).max(1);

    let gap = if content_h > BANNER_H + 2 { 2 } else { 1 };
    let show_banner = content_h > BANNER_H + gap;
    let banner_h = if show_banner { BANNER_H } else { 0 };
    // Cap the list at a dozen rows (like the command menu): on tall
    // screens the mark + list block stays centred with breathing room
    // above the mark and below the list, instead of the list stretching
    // from under the mark all the way to the footer.
    const MAX_LIST_ROWS: usize = 12;
    let max_list = (content_h
        .saturating_sub(banner_h + if show_banner { gap } else { 0 })
        .max(1) as usize)
        .min(MAX_LIST_ROWS);
    let list_rows = vis.len().max(1).min(max_list);
    let list_h = list_rows as u16;

    // Centre the mark + list block as one unit: equal space above the
    // mark and below the list (zero when the block fills the screen).
    let block_h = banner_h + if show_banner { gap } else { 0 } + list_h;
    let banner_y = area.y + content_h.saturating_sub(block_h) / 2;
    let list_y = banner_y + banner_h + if show_banner { gap } else { 0 };

    if show_banner {
        let muted = Style::default().fg(theme.muted);
        let bright = Style::default().fg(theme.fg).add_modifier(Modifier::BOLD);
        let lines: Vec<Line<'static>> = BANNER_ROWS
            .iter()
            .map(|row| {
                Line::from(vec![
                    Span::styled(row[0].to_string(), muted),
                    Span::raw(" "),
                    Span::styled(row[1].to_string(), bright),
                    Span::raw(" "),
                    Span::styled(row[2].to_string(), muted),
                ])
            })
            .collect();
        let banner_x = area.x + area.width.saturating_sub(BANNER_W) / 2;
        let banner_rect = Rect::new(
            banner_x,
            banner_y,
            BANNER_W.min(area.width),
            BANNER_H.min(content_h),
        );
        f.render_widget(Paragraph::new(lines), banner_rect);
    }

    // The list is a centred column at least as wide as the mark, widening for
    // long names and kept within the screen.
    let max_line_w = vis
        .iter()
        .map(|&idx| {
            let it = &p.items[idx];
            let star = if it.current { "* " } else { "" };
            cols_of(&format!("  {}{}", star, it.label))
        })
        .max()
        .unwrap_or(0);
    let base_w = if show_banner { BANNER_W as usize } else { 0 };
    let list_w = (max_line_w + 2).max(base_w).min(area.width as usize).max(1) as u16;
    let list_x = area.x + area.width.saturating_sub(list_w) / 2;
    let list = Rect::new(list_x, list_y, list_w, list_h);
    draw_picker_rows(f, list, p, &vis, &mut out, hover);

    if foot_n > 0 {
        let lines: Vec<Line<'static>> = foot_lines
            .iter()
            .map(|t| {
                Line::from(Span::styled(
                    fit_cols(t, area.width as usize),
                    Style::default().fg(theme.warning),
                ))
            })
            .collect();
        let rect = Rect::new(area.x, guide_y, area.width, foot_n);
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), rect);
    }
    let bottom = picker_bottom_line(p, true);
    let hint_cols: usize = bottom.spans.iter().map(|s| cols_of(&s.content)).sum();
    let hint_rect = Rect::new(area.x, hint_y, area.width, 1);
    f.render_widget(
        Paragraph::new(bottom).alignment(Alignment::Center),
        hint_rect,
    );
    // When the list overflows the screen, say so on the hint row's right
    // edge (`1/4` = first of four windows) — without it, a long list looks
    // like it simply ends at the last visible row. Only when it fits
    // beside the centred hint.
    if let Some(info) = scroll_indicator(out.first, list_rows, vis.len()) {
        let ind = format!("{info} ");
        let ind_cols = cols_of(&ind);
        if (area.width as usize) >= hint_cols + 2 * ind_cols + 2 {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ind,
                    Style::default().fg(theme.muted),
                )))
                .alignment(Alignment::Right),
                hint_rect,
            );
        }
    }
    out
}

/// The choose-one window of `/characters`, `/chats` and `/persona`: the
/// entries, with the keys on the bottom edge.
/// `full`: the start-up character screen (no border, the mark above the
/// list) instead of a centred box, and Esc quits instead of cancelling.
pub fn draw_picker(
    f: &mut Frame,
    area: Rect,
    p: &Picker,
    full: bool,
    hover: Option<Position>,
) -> PickerRender {
    if full {
        return draw_startup_picker(f, area, p, hover);
    }
    let theme = theme::current();
    let vis = p.visible();
    let mut out = PickerRender {
        window: p.window,
        rows: p.rows,
        page: p.page,
        sel: p.sel,
        first: p.first,
    };
    let w = area.width.min(76);
    // Guide lines wrap to the window width so the first-run help is readable
    // instead of cut off at the edge; height accounts for the wrapped rows.
    let inner_w = (w as usize).saturating_sub(2).max(1);
    let foot_lines: Vec<String> = p
        .footer
        .iter()
        .flat_map(|t| wrap_rows(&format!(" {t}"), inner_w))
        .collect();
    let foot_extra = if foot_lines.is_empty() {
        0
    } else {
        foot_lines.len() as u16 + 1
    };
    let want = vis.len().max(1) as u16 + theme.window_chrome(true, true) + foot_extra;
    let h = want
        .min(area.height.saturating_sub(2))
        .max(3)
        .min(area.height);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);

    let bottom = picker_bottom_line(p, false);
    let panel = Panel::new(p.title.clone()).bottom_line(bottom);
    let inner = panel.frame(f, rect, theme);
    out.window = rect;
    if inner.height < 1 || inner.width < 4 {
        return out;
    }

    // Guide lines at the bottom, only when the list still has room above them.
    let foot_n = foot_lines.len() as u16;
    let (list, foot) = if foot_n > 0 && inner.height >= foot_n + 1 + vis.len().max(1) as u16 {
        let lh = inner.height - foot_n - 1;
        (
            Rect::new(inner.x, inner.y, inner.width, lh),
            Some(Rect::new(inner.x, inner.y + lh + 1, inner.width, foot_n)),
        )
    } else {
        (inner, None)
    };
    if let Some(fr) = foot {
        let lines: Vec<Line<'static>> = foot_lines
            .iter()
            .map(|t| {
                Line::from(Span::styled(
                    fit_cols(t, fr.width as usize),
                    Style::default().fg(theme.warning),
                ))
            })
            .collect();
        f.render_widget(Paragraph::new(lines), fr);
    }
    draw_picker_rows(f, list, p, &vis, &mut out, hover);
    out
}

// ------------------------------------------------------------ position

pub fn draw_pos_edit(
    f: &mut Frame,
    area: Rect,
    e: &PosEdit,
    hover: Option<Position>,
) -> PosEditRender {
    let theme = theme::current();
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
        return PosEditRender {
            window: e.window,
            rows_area: e.rows_area,
        };
    }
    let cols = inner.width as usize;
    let out = PosEditRender {
        window: rect,
        rows_area: Rect::new(
            inner.x,
            inner.y,
            inner.width,
            (rows.len() as u16).min(inner.height),
        ),
    };
    let shown = (rows.len() as u16).min(inner.height);

    for (i, r) in rows.iter().take(shown as usize).enumerate() {
        let selected = *r == e.sel;
        let value = match r {
            posedit::Row::Position => posedit::position_name(e.position),
            posedit::Row::Depth => e.depth.to_string(),
            posedit::Row::Role => posedit::role_name(e.role).to_string(),
        };
        let text = fit_cols(
            &format!("  {:<9}\u{2039} {} \u{203a}", r.label(), value),
            cols,
        );
        let style = if selected {
            theme.menu_selected()
        } else {
            Style::default()
        };
        let row_rect = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
        let mut button = Button::row(Line::from(Span::styled(text, style)))
            .selected(selected)
            .hovered(is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }
    // An empty row, then what the chosen position does.
    if inner.height as usize > rows.len() + 1 {
        let note_y = inner.y + rows.len() as u16 + 1;
        if note_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(
                        &format!("  {}", posedit::position_note(e.position, e.depth, e.role)),
                        cols,
                    ),
                    Style::default().fg(theme.muted),
                )),
                Rect::new(inner.x, note_y, inner.width, 1),
            );
        }
    }
    out
}
// ----------------------------------------------------------------- asks

/// The duplicate character question.
pub fn draw_import_ask(
    f: &mut Frame,
    area: Rect,
    a: &ImportAsk,
    hover: Option<Position>,
) -> AskRender {
    let theme = theme::current();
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
        return AskRender {
            window: a.window,
            yes_area: a.import_area,
            no_area: a.cancel_area,
        };
    }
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
        hover,
    );
    AskRender {
        window: rect,
        yes_area: rects[0],
        no_area: rects[1],
    }
}

/// The lorebook question after an import.
pub fn draw_lore_ask(f: &mut Frame, area: Rect, a: &LoreAsk, hover: Option<Position>) -> AskRender {
    let theme = theme::current();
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
        return AskRender {
            window: a.window,
            yes_area: a.yes_area,
            no_area: a.no_area,
        };
    }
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
    let rects = dialog_buttons(f, inner, &[("  Yes  ", a.yes), ("  No  ", !a.yes)], hover);
    AskRender {
        window: rect,
        yes_area: rects[0],
        no_area: rects[1],
    }
}

/// The delete-greeting question.
pub fn draw_greet_ask(
    f: &mut Frame,
    area: Rect,
    a: &GreetAsk,
    hover: Option<Position>,
) -> AskRender {
    let theme = theme::current();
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
        return AskRender {
            window: a.window,
            yes_area: a.yes_area,
            no_area: a.no_area,
        };
    }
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
    let rects = dialog_buttons(f, inner, &[("  Yes  ", a.yes), ("  No  ", !a.yes)], hover);
    AskRender {
        window: rect,
        yes_area: rects[0],
        no_area: rects[1],
    }
}

/// The `/new-greeting` window.
pub fn draw_greet_edit(
    f: &mut Frame,
    area: Rect,
    e: &GreetEdit,
    hover: Option<Position>,
) -> GreetEditRender {
    let theme = theme::current();
    // Full-screen, like `/config`: a header row, the greeting filling the
    // screen, and a footer row carrying the mode/keys (left) and the
    // Cancel / Save card buttons (right). The `area` argument (the modal
    // area) is ignored: the whole frame is the editor now.
    let _ = area;
    let rect = f.area();
    let mut cancel_area = Rect::default();
    let mut save_area = Rect::default();
    if rect.width < 12 || rect.height < 5 {
        f.render_widget(
            Paragraph::new("too small").style(Style::default().fg(theme.muted)),
            rect,
        );
        return GreetEditRender {
            window: rect,
            save_area: e.save_area,
            cancel_area: e.cancel_area,
            scroll: e.scroll,
            hscroll: e.hscroll,
            text_w: e.text_w,
        };
    }
    f.render_widget(Clear, rect);
    let chunks = Layout::vertical([
        Constraint::Length(1), // header
        Constraint::Length(1), // breathing room under the header
        Constraint::Min(3),    // greeting text
        Constraint::Length(1), // breathing room above the footer
        Constraint::Length(1), // footer: mode/keys left, buttons right
    ])
    .split(rect);
    render_status_line(
        f,
        chunks[0],
        vec![Span::styled(
            " New greeting",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )],
        None,
    );

    let footer = chunks[4];
    let command = e.edit.input.mode == crate::input::Mode::Command;
    let bottom_spans: Vec<Span<'static>> = if command {
        // Keep the tail and the cursor cell visible on narrow screens: `:`,
        // one leading space, and one spare column for the block cursor.
        let room = (footer.width as usize).saturating_sub(3);
        let shown = tail_cols(e.edit.input.command_text(), room);
        vec![Span::styled(
            format!(" :{}", shown),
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
    f.render_widget(Paragraph::new(Line::from(bottom_spans)), footer);
    // The buttons sit at the right end of the footer row, over the hint's
    // tail on narrow screens (the keyboard acts on them either way).
    let cancel_label = "  Cancel  ";
    let save_label = "  Save card  ";
    let cw = cols_of(cancel_label) as u16;
    let sw = cols_of(save_label) as u16;
    if !command && (footer.width as usize) > cw as usize + sw as usize {
        let save_rect = Rect::new(footer.x + footer.width - sw, footer.y, sw, 1);
        let cancel_rect = Rect::new(save_rect.x - 1 - cw, footer.y, cw, 1);
        let mut cancel_button = Button::secondary(cancel_label)
            .selected(!e.save_lit)
            .hovered(is_hovered(cancel_rect, hover));
        cancel_button.render(f, cancel_rect);
        let mut save_button = Button::secondary(save_label)
            .selected(e.save_lit)
            .hovered(is_hovered(save_rect, hover));
        save_button.render(f, save_rect);
        cancel_area = cancel_rect;
        save_area = save_rect;
    }

    let text_area = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    let iw = text_area.width as usize;
    // Line numbers in a gutter at the left; the text (and the cursor) sit
    // to its right. `GreetEdit::text_area` computes the same gutter for
    // mouse clicks.
    let gutter = crate::greetedit::line_gutter(&e.edit.input.text, iw);
    let text_w = iw.saturating_sub(gutter).max(1);
    // `editor.wrap: false`: one row per line, sliced at `hscroll` (which
    // follows the cursor); the layout width is then the full line width.
    let nowrap = !e.edit.input.wrap_enabled();
    let layout_w = if nowrap {
        crate::ui::max_line_cols(&e.edit.input.text).max(text_w)
    } else {
        text_w
    };
    let (lines, (cr, cc), starts, hscroll) = if nowrap {
        crate::ui::layout_input_nowrap(
            &e.edit.input.text,
            e.edit.input.cursor,
            text_w,
            e.hscroll,
            e.edit.input.side_scroll_off(),
        )
    } else {
        let (l, p, s) = crate::ui::layout_input(&e.edit.input.text, e.edit.input.cursor, text_w);
        (l, p, s, 0)
    };
    let rows = text_area.height as usize;
    let mut scroll = e.scroll;
    if e.follow {
        // `editor.scroll_off` lines of context above/below the cursor.
        let off = e.edit.input.scroll_off().min(rows.saturating_sub(1) / 2);
        if cr < scroll + off {
            scroll = cr.saturating_sub(off);
        } else if cr >= scroll + rows - off {
            scroll = cr + 1 + off - rows;
        }
    }
    scroll = scroll.min(lines.len().saturating_sub(rows.max(1)));
    let sel = e.edit.input.selection();
    let hi = theme.highlight();
    let styles = crate::ui::text_styles(&e.edit.input.text.chars().collect::<Vec<_>>());
    let view_chars: Vec<char> = e.edit.input.text.chars().collect();
    let cursor_line = crate::ui::logical_line_of(&view_chars, e.edit.input.cursor);
    let mut shown: Vec<Line<'static>> = Vec::new();
    for r in scroll..(scroll + rows).min(lines.len()) {
        // The gutter: the line's number on its first row, blank on a row a
        // long line wrapped onto.
        let num: Option<Span<'static>> = (gutter > 0).then(|| {
            let st = starts[r];
            let first = nowrap || st == 0 || view_chars.get(st - 1) == Some(&'\n');
            if first {
                let logical = view_chars[..st].iter().filter(|c| **c == '\n').count();
                let no = crate::ui::line_number_display(
                    logical,
                    cursor_line,
                    e.edit.input.relative_line_numbers(),
                );
                Span::styled(
                    format!("{:>1$} ", no, gutter - 1),
                    crate::ui::gutter_number_style(
                        logical,
                        cursor_line,
                        e.edit.input.relative_line_numbers(),
                        theme.fg,
                        theme.muted,
                    ),
                )
            } else {
                Span::raw(" ".repeat(gutter))
            }
        });
        let row_end = starts[r] + lines[r].chars().count();
        let has_style = styles
            .get(starts[r]..row_end.min(styles.len()))
            .is_some_and(|s| s.iter().any(|st| *st != Style::default()));
        if sel.is_some() || has_style {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if let Some(n) = num {
                spans.push(n);
            }
            let mut buf = String::new();
            let mut cur = Style::default();
            for (j, c) in lines[r].chars().enumerate() {
                let i = starts[r] + j;
                let st = if sel.is_some_and(|(a, b)| i >= a && i < b) {
                    hi
                } else {
                    styles.get(i).copied().unwrap_or_default()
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
        } else if let Some(n) = num {
            shown.push(Line::from(vec![n, Span::raw(lines[r].clone())]));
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
        let col = footer.x + bottom_cols.min(footer.width.saturating_sub(1) as usize) as u16;
        f.set_cursor_position((col.min(footer.x + footer.width.saturating_sub(1)), footer.y));
    } else {
        if cr >= scroll && cr < scroll + rows {
            f.set_cursor_position((
                text_area.x + gutter as u16 + cc.min(text_w) as u16,
                text_area.y + (cr - scroll) as u16,
            ));
        }
    }
    GreetEditRender {
        window: rect,
        save_area,
        cancel_area,
        scroll,
        hscroll,
        text_w: layout_w,
    }
}

// -------------------------------------------------------------- picture

pub fn draw_image_modal(f: &mut Frame, area: Rect, m: &ImageModal) -> ImageRender {
    let theme = theme::current();
    if area.width == 0 || area.height == 0 {
        return ImageRender { want: None };
    }
    // Full-screen viewer: the picture gets the whole terminal except one
    // bottom row carrying the title and the close hint.
    let hint_h: u16 = if area.height > 1 { 1 } else { 0 };
    let image_area = Rect::new(
        area.x,
        area.y,
        area.width,
        area.height.saturating_sub(hint_h),
    );
    f.render_widget(Clear, area);
    if hint_h > 0 {
        let row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
        let left = fit_cols(&format!(" {} ", m.title), area.width as usize);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(left, theme.hint_style()))),
            row,
        );
        let right = " any key closes ";
        if cols_of(right) + 2 < area.width as usize {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(right, theme.hint_style())))
                    .alignment(Alignment::Right),
                row,
            );
        }
    }
    if image_area.width == 0 || image_area.height == 0 {
        return ImageRender { want: None };
    }
    if m.is_graphics() {
        return ImageRender {
            want: Some(m.fit(image_area)),
        };
    }
    let cells = m.block_cells(image_area.width as u32, image_area.height as u32);
    let lines: Vec<Line<'static>> = cells
        .iter()
        .map(|r| {
            Line::from(
                r.iter()
                    .map(|(t, b)| Span::styled("\u{2580}", Style::default().fg(*t).bg(*b)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    f.render_widget(Paragraph::new(lines), image_area);
    ImageRender { want: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::Terminal;

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn help_entries_fit_a_long_or_wide_key_inside_the_width() {
        let theme = crate::theme::current();
        let key = "h j k l w W b B e E 0 ^ $ gg G";
        let lines = HelpOverlay::wrap_entry(key, "motions; counts work with d / c / y", 20, theme);
        assert!(lines.len() > 1);
        for line in &lines {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(
                cols_of(&text) <= 20,
                "help row overflows the width: {text:?} ({} cols)",
                cols_of(&text)
            );
        }
        let first: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(first.contains('\u{2026}'), "long key is clipped: {first:?}");
    }

    #[test]
    fn wide_search_query_keeps_its_tail_and_cursor_visible() {
        let query = "\u{4e16}".repeat(20);
        let search = ChatSearch::new(query);
        let backend = TestBackend::new(20, 10);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            draw_search(f, f.area(), &search, None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let row = row_text(buf, 1);
        assert!(
            row.contains('\u{258c}'),
            "cursor hidden on query row: {row:?}"
        );
        assert_eq!(
            buf[(19, 1)].symbol(),
            "\u{258c}",
            "cursor kept in the last column: {row:?}"
        );
    }

    #[test]
    fn greeting_buttons_fit_at_their_exact_width_and_hide_under_command_line() {
        let ge = crate::greetedit::GreetEdit::new(&crate::input::Input::default());
        let backend = TestBackend::new(24, 20);
        let mut term = Terminal::new(backend).unwrap();
        let mut rendered = None;
        term.draw(|f| {
            rendered = Some(draw_greet_edit(f, f.area(), &ge, None));
        })
        .unwrap();
        let r = rendered.unwrap();
        assert_eq!(r.cancel_area.width, 10, "cancel fits at exact width");
        assert_eq!(r.save_area.width, 13, "save fits at exact width");
        let buf = term.backend().buffer();
        let footer = row_text(buf, 19);
        assert!(footer.contains("Cancel"), "footer: {footer:?}");
        assert!(footer.contains("Save card"), "footer: {footer:?}");

        // COMMAND mode owns the footer row: buttons hide and a long wide
        // command keeps its tail and cursor inside the row.
        let mut ge = crate::greetedit::GreetEdit::new(&crate::input::Input::default());
        ge.edit.input.mode = crate::input::Mode::Command;
        for _ in 0..12 {
            ge.edit.input.command_push('\u{4e16}');
        }
        let backend = TestBackend::new(24, 20);
        let mut term = Terminal::new(backend).unwrap();
        let mut rendered = None;
        term.draw(|f| {
            rendered = Some(draw_greet_edit(f, f.area(), &ge, None));
        })
        .unwrap();
        let r = rendered.unwrap();
        assert_eq!(
            r.save_area,
            Rect::default(),
            "no buttons under the `:` line"
        );
        let pos = term.backend_mut().get_cursor_position().unwrap();
        assert_eq!(
            pos,
            ratatui::layout::Position::new(22, 19),
            "cursor follows the clipped wide command"
        );
    }
}
