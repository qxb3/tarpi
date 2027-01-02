//! Full-screen editors opened from the chat for `/char`, `/persona`, `/system`,
//! `/note`, `/memory`, `/summarize-prompt` and `/config`. They follow the same quiet screen shell as
//! `/lore` and `/presets`: header row, field/list rows, optional preview and a
//! single footer line. Text fields open the shared `MultiEdit` window.

use crate::cardedit::{CardModal, Pick};
use crate::character::Character;
use crate::config::{self, FileConfig, VectorMemoryConfig};
use crate::embeddings::EmbeddingConfig;
use crate::fmttui::{
    draw_multi, draw_multi_full, multi_edit_key, multi_edit_mouse, multi_edit_tap_text, EditEnd,
    MultiEdit,
};
use crate::input::{Input, Mode};
use crate::note::{self, Note};
use crate::persona;
use crate::posedit::{self, Action as PosAction, PosEdit, Row as PosRow};
use crate::services::Services;
use crate::sysprompt;
use crate::theme;
use crate::tui::{keep_row_visible, list_jump, ListJump};
use crate::ui::{
    arrows, fit_cols, inline_preview, input_row_styled, is_hovered, norm_text, render_status_line,
    text_preview_rows, text_styles, Button, Component,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use serde_json::Value;
use std::sync::Arc;

const NEW_KEY: &str = "\u{0}new";
const LABEL_W: usize = 24;

fn field_single(key: &str) -> bool {
    // The one list, shared with the in-chat card window (see cardedit).
    crate::cardedit::is_single_line_field(key)
}

struct TextBox {
    m: MultiEdit,
    field: usize,
}

struct Form {
    card: CardModal,
    cfg: Input,
    sel: usize,
    /// A first `g` was typed on the field list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    page: usize,
    rows_rect: Rect,
    note: Option<(String, bool)>,
    discard_armed: bool,
    text: Option<TextBox>,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
    /// Optional quiet mode lines under the header (used by `/memory`).
    info: Vec<String>,
}

impl Form {
    fn new(card: CardModal, cfg: &Input) -> Form {
        let mut input = Input::default();
        input.copy_config(cfg);
        let sel = card
            .fields
            .iter()
            .position(|f| f.editable)
            .unwrap_or(card.focus);
        Form {
            card,
            cfg: input,
            sel,
            pending_g: false,
            scroll: 0,
            page: 10,
            rows_rect: Rect::default(),
            note: None,
            discard_armed: false,
            text: None,
            hover: None,
            info: Vec::new(),
        }
    }

    fn editable(&self, i: usize) -> bool {
        self.card.fields.get(i).is_some_and(|f| f.editable)
    }

    fn selected_is_pick(&self) -> bool {
        self.card.pick_of(self.sel).is_some()
    }

    fn dirty(&self) -> bool {
        self.card.dirty()
    }

    fn text_active(&self) -> bool {
        self.text.is_some()
    }

    /// Whether a mouse press lands in the open text window.
    fn tap_text(&self, m: &MouseEvent) -> bool {
        self.text
            .as_ref()
            .is_some_and(|tb| multi_edit_tap_text(&tb.m, m))
    }

    fn move_sel(&mut self, d: isize) {
        let n = self.card.fields.len() as isize;
        let mut i = self.sel as isize + d.signum();
        while i >= 0 && i < n {
            if self.card.fields[i as usize].editable {
                self.sel = i as usize;
                return;
            }
            i += d.signum();
        }
    }

    fn edge_sel(&mut self, end: bool) {
        let target = if end {
            self.card.fields.iter().rposition(|f| f.editable)
        } else {
            self.card.fields.iter().position(|f| f.editable)
        };
        if let Some(i) = target {
            self.sel = i;
        }
    }

    fn set_sel(&mut self, i: usize) {
        if self.editable(i) {
            self.sel = i;
        }
    }

    fn step_selected(&mut self, d: i64) {
        if self.selected_is_pick() {
            self.card.step_pick_at(self.sel, d);
            self.discard_armed = false;
            self.note = None;
        }
    }

    fn draw_value(&self, i: usize) -> String {
        if self.card.pick_of(i).is_some() {
            arrows(&self.card.shown(i))
        } else {
            inline_preview(&self.card.fields[i].text)
        }
    }

    fn open_text(&mut self) {
        let Some(fld) = self.card.fields.get(self.sel) else {
            return;
        };
        if !fld.editable || self.card.pick_of(self.sel).is_some() {
            return;
        }
        let single = field_single(fld.key);
        let text = fld.text.clone();
        let mut m = MultiEdit::open(&self.cfg, text.clone(), single);
        m.hint = Some(if single {
            "Enter accept  Esc cancel"
        } else {
            "Ctrl+S accept  :w accept  Esc leaves INSERT, then cancels"
        });
        if self.card.comments
            && fld.key != "name"
            && !single
            && self.card.pick_of(self.sel).is_none()
        {
            m.input.set_comments(true);
        }
        if single && text.is_empty() {
            m.input.enter_insert();
        }
        self.note = None;
        self.text = Some(TextBox { m, field: self.sel });
    }

    fn text_save_key(&self, k: KeyEvent) -> bool {
        let Some(tb) = self.text.as_ref() else {
            return false;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        (ctrl && k.code == KeyCode::Char('s'))
            || (k.code == KeyCode::Enter && tb.m.input.mode == Mode::Command)
    }

    fn text_key(&mut self, k: KeyEvent) -> Option<String> {
        let mut tb = self.text.take()?;
        let end = multi_edit_key(&mut tb.m, k);
        let clip = tb.m.clipboard.take();
        match end {
            EditEnd::Keep => self.text = Some(tb),
            EditEnd::Cancel => {}
            EditEnd::Accept(text) => {
                if let Some(f) = self.card.fields.get_mut(tb.field) {
                    f.text = text;
                }
                self.discard_armed = false;
                self.note = None;
            }
        }
        clip
    }

    fn paste(&mut self, s: &str) {
        if let Some(tb) = self.text.as_mut() {
            if tb.m.input.mode == Mode::Command {
                return;
            }
            let text = s.replace("\r\n", "\n").replace('\r', "\n");
            if tb.m.single {
                let one: String = text
                    .chars()
                    .map(|c| if c == '\n' { ' ' } else { c })
                    .filter(|c| !c.is_control())
                    .collect();
                tb.m.input.paste_text(&one);
            } else {
                tb.m.input.paste_text(&text);
            }
        }
    }

    /// Esc on the field list: arm a dirty discard guard, returning true when
    /// the screen should close.
    fn handle_esc(&mut self) -> bool {
        if self.card.dirty() && !self.discard_armed {
            self.discard_armed = true;
            self.note = Some((
                "unsaved changes: Esc again discards, Ctrl+S saves".to_string(),
                true,
            ));
            false
        } else {
            true
        }
    }

    /// Handle a vim `G` / `gg` list jump when vim motions are enabled.
    /// Returns true when the key was a jump (including the first pending `g`).
    fn jump_key(&mut self, k: &KeyEvent) -> bool {
        match list_jump(&mut self.pending_g, k, self.cfg.vim_enabled()) {
            ListJump::Pending => true,
            ListJump::First => {
                self.edge_sel(false);
                true
            }
            ListJump::Last => {
                self.edge_sel(true);
                true
            }
            ListJump::None => false,
        }
    }

    /// Common list keys: moving, stepping picks and opening a text field.
    fn common_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.page.max(1) as isize;
        if self.jump_key(&k) {
            return;
        }
        match k.code {
            KeyCode::Up => self.move_sel(-1),
            KeyCode::Down => self.move_sel(1),
            KeyCode::Char('k') if !ctrl && !alt => self.move_sel(-1),
            KeyCode::Char('j') if !ctrl && !alt => self.move_sel(1),
            KeyCode::PageUp => self.move_sel(-page),
            KeyCode::PageDown => self.move_sel(page),
            KeyCode::Home if !ctrl && !alt => self.edge_sel(false),
            KeyCode::End if !ctrl && !alt => self.edge_sel(true),
            KeyCode::Tab => self.move_sel(1),
            KeyCode::BackTab => self.move_sel(-1),
            KeyCode::Left if !ctrl && !alt => self.step_selected(-1),
            KeyCode::Right if !ctrl && !alt => self.step_selected(1),
            KeyCode::Char('h') if !ctrl && !alt && self.selected_is_pick() => {
                self.step_selected(-1)
            }
            KeyCode::Char('l') if !ctrl && !alt && self.selected_is_pick() => self.step_selected(1),
            KeyCode::Char('H') if !ctrl && !alt => self.step_selected(-10),
            KeyCode::Char('L') if !ctrl && !alt => self.step_selected(10),
            KeyCode::Enter => {
                if self.selected_is_pick() {
                    self.step_selected(1);
                } else {
                    self.open_text();
                }
            }
            KeyCode::Char(c)
                if !ctrl
                    && !alt
                    && c.is_ascii_digit()
                    && matches!(self.card.pick_of(self.sel), Some(Pick::Number(_))) =>
            {
                self.card.pick_digit_at(self.sel, c);
                self.discard_armed = false;
                self.note = None;
            }
            KeyCode::Backspace => {
                if matches!(self.card.pick_of(self.sel), Some(Pick::Number(_))) {
                    self.card.pick_backspace_at(self.sel);
                    self.discard_armed = false;
                    self.note = None;
                }
            }
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return None;
        }
        if let Some(tb) = self.text.as_mut() {
            multi_edit_mouse(&mut tb.m, m);
            return tb.m.clipboard.take();
        }
        match m.kind {
            MouseEventKind::ScrollUp => self.move_sel(-3),
            MouseEventKind::ScrollDown => self.move_sel(3),
            MouseEventKind::Down(MouseButton::Left) if self.rows_rect.contains(pos) => {
                let idx = self.scroll + (pos.y - self.rows_rect.y) as usize;
                self.set_sel(idx);
                self.discard_armed = false;
                self.note = None;
            }
            _ => {}
        }
        None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, section: &str, name: &str, right: &str) {
        let theme = theme::current();
        if area.width < 12 || area.height < 5 {
            f.render_widget(
                Paragraph::new("too small").style(Style::default().fg(theme.muted)),
                area,
            );
            return;
        }
        let preview_h = if area.height >= 18 { 4u16 } else { 0 };
        let info_h = if area.height >= 10 {
            self.info.len().min(2) as u16
        } else {
            0
        };
        let info_gap = if info_h > 0 { 1 } else { 0 };
        let chunks = Layout::vertical([
            Constraint::Length(1),        // header
            Constraint::Length(1),        // breathing room under the header
            Constraint::Length(info_h),   // quiet mode lines under the header
            Constraint::Length(info_gap), // breathing room above the fields
            Constraint::Min(3),           // fields
            Constraint::Length(preview_h),
            Constraint::Length(1), // breathing room above the footer
            Constraint::Length(1), // footer
        ])
        .split(area);

        let mut title = vec![Span::styled(
            format!(" {section}"),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )];
        if !name.is_empty() {
            title.push(Span::styled(
                format!(" / {name}"),
                Style::default().fg(theme.muted),
            ));
        }
        let right = (!right.is_empty())
            .then(|| Span::styled(right.to_string(), Style::default().fg(theme.muted)));
        render_status_line(f, chunks[0], title, right);

        if info_h > 0 {
            let lines: Vec<Line<'static>> = self
                .info
                .iter()
                .take(2)
                .map(|line| {
                    Line::from(Span::styled(
                        format!(
                            "  {}",
                            fit_cols(line, chunks[2].width.saturating_sub(2) as usize)
                        ),
                        Style::default().fg(theme.soft),
                    ))
                })
                .collect();
            f.render_widget(Paragraph::new(lines), chunks[2]);
        }

        let inner = Rect::new(
            chunks[4].x + 1,
            chunks[4].y,
            chunks[4].width.saturating_sub(2),
            chunks[4].height,
        );
        self.rows_rect = inner;
        let h = inner.height as usize;
        self.page = h.max(1);
        let count = self.card.fields.len();
        if count == 0 {
            return;
        }
        self.sel = self.sel.min(count - 1);
        if !self.editable(self.sel) {
            self.edge_sel(false);
        }
        keep_row_visible(true, &mut self.scroll, self.sel, self.sel, count, h);
        let end = (self.scroll + h).min(count);
        let w = inner.width as usize;
        let rows_clickable = self.text.is_none();
        for i in self.scroll..end {
            let fld = &self.card.fields[i];
            let prefix = format!("  {:<LABEL_W$} ", fld.label);
            let mut value = self.draw_value(i);
            if !fld.editable {
                value.push_str(" (read only)");
            }
            let style = if i == self.sel {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if !fld.editable {
                Style::default().fg(theme.muted)
            } else {
                Style::default().fg(theme.fg)
            };
            let prefix_w = prefix.chars().count();
            let row_rect = Rect::new(inner.x, inner.y + (i - self.scroll) as u16, inner.width, 1);
            let hovered = rows_clickable && fld.editable && is_hovered(row_rect, self.hover);
            let line = if prefix_w + 1 >= w {
                Line::from(Span::styled(
                    fit_cols(&format!("{prefix}{value}"), w),
                    style,
                ))
            } else {
                let value_w = w - prefix_w;
                let value = fit_cols(&value, value_w);
                let pick = self.card.pick_of(i).is_some();
                let comments =
                    if !pick && self.card.comments && fld.key != "name" && !field_single(fld.key) {
                        crate::cardedit::comment_ranges(&value)
                    } else {
                        Vec::new()
                    };
                let mut spans = vec![Span::styled(prefix, style)];
                if pick {
                    spans.push(Span::styled(value, style));
                } else if let Some(line) = text_preview_rows(&value, value_w, style, &comments)
                    .into_iter()
                    .next()
                {
                    spans.extend(line.spans);
                }
                Line::from(spans)
            };
            let mut button = Button::row(line).selected(i == self.sel).hovered(hovered);
            button.render(f, row_rect);
        }

        if preview_h > 0 {
            let pv = Rect::new(
                chunks[5].x + 1,
                chunks[5].y,
                chunks[5].width.saturating_sub(2),
                chunks[5].height,
            );
            let text = self.card.fields.get(self.sel).map(|f| {
                if self.card.pick_of(self.sel).is_some() {
                    self.card.shown(self.sel)
                } else {
                    f.text.clone()
                }
            });
            let (text, empty) = match text {
                Some(t) if !t.trim().is_empty() => (t, false),
                _ => ("(no text)".to_string(), true),
            };
            let style = Style::default().fg(if empty { theme.muted } else { theme.soft });
            let notes = if !empty
                && self.card.comments
                && self
                    .card
                    .fields
                    .get(self.sel)
                    .is_some_and(|f| f.key != "name" && !field_single(f.key))
                && self.card.pick_of(self.sel).is_none()
            {
                crate::cardedit::comment_ranges(&text)
            } else {
                Vec::new()
            };
            let lines = if empty {
                vec![Line::from(Span::styled(text, style))]
            } else {
                text_preview_rows(&text, pv.width as usize, style, &notes)
            };
            f.render_widget(Paragraph::new(lines), pv);
        }

        let footer = chunks[7];
        if let Some((msg, err)) = &self.note {
            let color = if *err { theme.error } else { theme.success };
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                    Style::default().fg(color),
                )),
                footer,
            );
        } else {
            let hints = " \u{2191}\u{2193} select \u{b7} Enter edit \u{b7} \u{2190}\u{2192} change \u{b7} Ctrl+S save \u{b7} Esc back";
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(hints, area.width as usize),
                    Style::default().fg(theme.muted),
                )),
                footer,
            );
        }

        if let Some(tb) = self.text.as_mut() {
            let title = self
                .card
                .fields
                .get(tb.field)
                .map(|f| f.label.clone())
                .unwrap_or_default();
            // Multi-line fields edit full-screen; one-line fields keep the
            // small modal text window.
            if tb.m.single {
                draw_multi(f, area, &title, &mut tb.m);
            } else {
                draw_multi_full(f, area, &title, &mut tb.m);
            }
        }
    }
}

// ------------------------------------------------------------------- /char

pub struct CharExit {
    pub saved: Vec<(String, Value)>,
    pub discarded: bool,
    pub note: Option<(String, bool)>,
}

pub struct CharScreen {
    services: Arc<Services>,
    avatar: String,
    form: Form,
    /// The Character's note sub-screen, while it is open over the card form.
    note_form: Option<Form>,
    /// The depth and role to use when reopening the Character's note sub-screen.
    char_note: crate::character::DepthPrompt,
    saved: Vec<(String, Value)>,
    quit: bool,
    discarded: bool,
    note: Option<(String, bool)>,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

fn default_char_note() -> crate::character::DepthPrompt {
    crate::character::DepthPrompt {
        prompt: String::new(),
        depth: 4,
        role: "system".to_string(),
    }
}

impl CharScreen {
    pub async fn new(
        services: Arc<Services>,
        cfg: &Input,
        avatar: &str,
        fallback: &Character,
    ) -> CharScreen {
        let shown = match crate::charstore::get_async(&services, avatar).await {
            Ok(card) => {
                let mut ch = card.into_character();
                if ch.avatar.trim().is_empty() {
                    ch.avatar = avatar.to_string();
                }
                ch
            }
            Err(_) => fallback.clone(),
        };
        let char_note = shown.depth_prompt.clone().unwrap_or_else(default_char_note);
        let card = CardModal::new(&shown, cfg);
        CharScreen {
            services,
            avatar: avatar.to_string(),
            form: Form::new(card, cfg),
            note_form: None,
            char_note,
            saved: Vec::new(),
            quit: false,
            discarded: false,
            note: None,
            tap_keyboard: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn exit(&self) -> CharExit {
        CharExit {
            saved: self.saved.clone(),
            discarded: self.discarded,
            note: self.note.clone(),
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let name = self.form.card.value("name");
        if let Some(nf) = self.note_form.as_mut() {
            let path = if name.is_empty() {
                "Character's note".to_string()
            } else {
                format!("{name} / Character's note")
            };
            nf.draw(f, f.area(), "Character", &path, "character's note ");
            return;
        }
        self.form
            .draw(f, f.area(), "Character", &name, "character card ");
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            let tap = match &self.note_form {
                Some(nf) => nf.tap_text(m),
                None => self.form.tap_text(m),
            };
            if tap {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Mouse(m) => {
                if let Some(nf) = self.note_form.as_mut() {
                    return nf.on_mouse(m);
                }
                self.form.on_mouse(m)
            }
            Event::Paste(s) => {
                if let Some(nf) = self.note_form.as_mut() {
                    nf.paste(&s);
                } else {
                    self.form.paste(&s);
                }
                None
            }
            _ => None,
        }
    }

    async fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        if self.note_form.is_some() {
            return self.on_note_key(k).await;
        }
        if self.form.text_active() {
            let save_all = self.form.text_save_key(k);
            let clip = self.form.text_key(k);
            if save_all && !self.form.text_active() {
                self.save().await;
            }
            return clip;
        }
        if self.form.jump_key(&k) {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if (ctrl && k.code == KeyCode::Char('s')) || (k.code == KeyCode::Char('s') && !ctrl && !alt)
        {
            self.save().await;
            return None;
        }
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && !ctrl && !alt {
            if self.form.handle_esc() {
                self.discarded = self.form.dirty();
                if self.discarded {
                    self.note = Some(("character card: changes discarded".to_string(), false));
                }
                self.quit = true;
            }
            return None;
        }
        self.form.note = None;
        if k.code == KeyCode::Enter
            && !ctrl
            && !alt
            && self
                .form
                .card
                .fields
                .get(self.form.sel)
                .is_some_and(|f| f.key == "depth_prompt")
        {
            self.open_char_note();
            return None;
        }
        self.form.common_key(k);
        None
    }

    fn open_char_note(&mut self) {
        let card = CardModal::char_note(Some(&self.char_note), &self.form.cfg);
        self.note_form = Some(Form::new(card, &self.form.cfg));
        self.note = None;
    }

    async fn on_note_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.note_form.as_ref().is_some_and(|f| f.text_active()) {
            let save_all = self.note_form.as_ref().is_some_and(|f| f.text_save_key(k));
            let clip = self.note_form.as_mut().and_then(|f| f.text_key(k));
            if save_all && !self.note_form.as_ref().is_some_and(|f| f.text_active()) {
                self.save_char_note().await;
            }
            return clip;
        }
        if self
            .note_form
            .as_mut()
            .is_some_and(|f| f.jump_key(&k))
        {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if (ctrl && k.code == KeyCode::Char('s')) || (k.code == KeyCode::Char('s') && !ctrl && !alt)
        {
            self.save_char_note().await;
            return None;
        }
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && !ctrl && !alt {
            let close = self
                .note_form
                .as_mut()
                .map(|f| f.handle_esc())
                .unwrap_or(true);
            if close {
                let dirty = self.note_form.take().map(|f| f.dirty()).unwrap_or(false);
                if dirty {
                    let msg = "character's note: changes discarded".to_string();
                    self.form.note = Some((msg.clone(), false));
                    self.note = Some((msg, false));
                }
            }
            return None;
        }
        if let Some(nf) = self.note_form.as_mut() {
            nf.note = None;
            nf.common_key(k);
        }
        None
    }

    async fn save_char_note(&mut self) {
        let changes = match self.note_form.as_ref() {
            Some(nf) => nf.card.changes(),
            None => return,
        };
        if changes.is_empty() {
            if let Some(nf) = self.note_form.as_mut() {
                nf.note = Some(("no changes to save".to_string(), false));
                nf.discard_armed = false;
            }
            self.note = Some(("character's note: no changes to save".to_string(), false));
            return;
        }
        let total = changes.len();
        for (key, value) in changes {
            if let Err(e) =
                crate::charstore::set_field_async(&self.services, &self.avatar, key, &value).await
            {
                let msg = format!("{:#}", e);
                if let Some(nf) = self.note_form.as_mut() {
                    nf.note = Some((msg.clone(), true));
                }
                self.form.note = Some((msg.clone(), true));
                self.note = Some((msg, true));
                return;
            }
            if let Some(nf) = self.note_form.as_mut() {
                nf.card.mark_saved(key);
                nf.discard_armed = false;
            }
            if key == "depth_prompt" {
                let prompt = value
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let depth = value.get("depth").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
                let role = value
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("system")
                    .to_string();
                self.char_note = crate::character::DepthPrompt {
                    prompt: prompt.clone(),
                    depth,
                    role,
                };
                if let Some(f) = self
                    .form
                    .card
                    .fields
                    .iter_mut()
                    .find(|f| f.key == "depth_prompt")
                {
                    f.text = prompt;
                }
                self.form.card.mark_saved("depth_prompt");
            }
            self.saved.retain(|(k, _)| k != key);
            self.saved.push((key.to_string(), value));
        }
        let msg = format!(
            "saved to the character card ({} field{})",
            total,
            if total == 1 { "" } else { "s" }
        );
        if let Some(nf) = self.note_form.as_mut() {
            nf.note = Some((msg.clone(), false));
            nf.discard_armed = false;
        }
        self.form.note = Some((msg.clone(), false));
        self.note = Some((msg, false));
    }

    async fn save(&mut self) {
        let changes = self.form.card.changes();
        if changes.is_empty() {
            self.form.note = Some(("no changes to save".to_string(), false));
            self.note = Some(("character card: no changes to save".to_string(), false));
            return;
        }
        let total = changes.len();
        for (key, value) in changes {
            if let Err(e) =
                crate::charstore::set_field_async(&self.services, &self.avatar, key, &value).await
            {
                let msg = format!("{:#}", e);
                self.form.note = Some((msg.clone(), true));
                self.note = Some((msg, true));
                return;
            }
            self.form.card.mark_saved(key);
            self.saved.retain(|(k, _)| k != key);
            self.saved.push((key.to_string(), value));
        }
        self.form.discard_armed = false;
        let msg = format!(
            "saved to the character card ({} field{})",
            total,
            if total == 1 { "" } else { "s" }
        );
        self.form.note = Some((msg.clone(), false));
        self.note = Some((msg, false));
    }
}

// -------------------------------------------------------- /persona, /system

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PickScope {
    Persona,
    System,
}

impl PickScope {
    fn section(self) -> &'static str {
        match self {
            PickScope::Persona => "Persona",
            PickScope::System => "System prompts",
        }
    }
    fn new_label(self) -> &'static str {
        match self {
            PickScope::Persona => "+ new persona",
            PickScope::System => "+ new system prompt",
        }
    }
    fn noun(self) -> &'static str {
        match self {
            PickScope::Persona => "persona",
            PickScope::System => "system prompt",
        }
    }
}

#[derive(Clone)]
struct Item {
    key: String,
    label: String,
    detail: String,
    current: bool,
    deletable: bool,
    editable: bool,
    pos: Option<(i64, i64, i64)>,
}

enum PickMode {
    Form { form: Box<Form>, id: Option<String> },
    Position { edit: PosEdit },
}

pub struct PickExit {
    pub changed: bool,
    pub note: Option<(String, bool)>,
    pub discarded: bool,
}

pub struct PickScreen {
    services: Arc<Services>,
    scope: PickScope,
    cfg: Input,
    items: Vec<Item>,
    sel: usize,
    /// A first `g` was typed on the list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    page: usize,
    rows_rect: Rect,
    active_id: Option<String>,
    note: Option<(String, bool)>,
    confirm: Option<String>,
    mode: Option<PickMode>,
    quit: bool,
    changed: bool,
    discarded: bool,
    status: Option<(String, bool)>,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

impl PickScreen {
    pub async fn new(services: Arc<Services>, cfg: &Input, scope: PickScope) -> PickScreen {
        let mut input = Input::default();
        input.copy_config(cfg);
        let mut s = PickScreen {
            services,
            scope,
            cfg: input,
            items: Vec::new(),
            sel: 0,
            pending_g: false,
            scroll: 0,
            page: 10,
            rows_rect: Rect::default(),
            active_id: None,
            note: None,
            confirm: None,
            mode: None,
            quit: false,
            changed: false,
            discarded: false,
            status: None,
            hover: None,
            tap_keyboard: false,
        };
        s.reload().await;
        s.select_current();
        s
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn scope(&self) -> PickScope {
        self.scope
    }

    pub fn exit(&self) -> PickExit {
        PickExit {
            changed: self.changed,
            note: self.note.clone().or_else(|| self.status.clone()),
            discarded: self.discarded,
        }
    }

    async fn reload(&mut self) {
        let root = self.services.root();
        let mut items = vec![Item {
            key: NEW_KEY.to_string(),
            label: self.scope.new_label().to_string(),
            detail: String::new(),
            current: false,
            deletable: false,
            editable: false,
            pos: None,
        }];
        match self.scope {
            PickScope::Persona => {
                self.active_id = Some(persona::current_in(&root).id);
                match persona::list_async(&self.services).await {
                    Ok(list) => {
                        for p in list {
                            items.push(Item {
                                label: p.label(),
                                detail: persona::brief(&p.description, 80),
                                current: Some(&p.id) == self.active_id.as_ref(),
                                deletable: true,
                                editable: true,
                                pos: Some((p.position, p.depth, p.role)),
                                key: p.id,
                            });
                        }
                    }
                    Err(e) => self.note = Some((format!("personas: {:#}", e), true)),
                }
            }
            PickScope::System => {
                self.active_id = sysprompt::current_in(&root).map(|p| p.id);
                match sysprompt::list_async(&self.services).await {
                    Ok(list) => {
                        for p in list {
                            items.push(Item {
                                label: p.name.clone(),
                                detail: persona::brief(&p.content, 80),
                                current: Some(&p.id) == self.active_id.as_ref(),
                                deletable: true,
                                editable: true,
                                pos: None,
                                key: p.id,
                            });
                        }
                    }
                    Err(e) => self.note = Some((format!("system prompts: {:#}", e), true)),
                }
            }
        }
        self.items = items;
    }

    fn select_current(&mut self) {
        let cur = self.items.iter().position(|i| i.current);
        crate::tui::select_current_index(self.items.len(), &mut self.sel, cur);
    }

    fn select_key(&mut self, key: &str) {
        if let Some(i) = self.items.iter().position(|i| i.key == key) {
            self.sel = i;
        } else {
            self.select_current();
        }
    }

    fn move_by(&mut self, d: isize) {
        crate::tui::move_selection(self.items.len(), &mut self.sel, d);
    }

    fn selected_item(&self) -> Option<&Item> {
        self.items.get(self.sel)
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        if area.width < 12 || area.height < 5 {
            let theme = theme::current();
            f.render_widget(
                Paragraph::new("too small").style(Style::default().fg(theme.muted)),
                area,
            );
            return;
        }
        match &mut self.mode {
            Some(PickMode::Form { form, id }) => {
                let (name, right) = match self.scope {
                    PickScope::Persona => {
                        let n = form.card.value("name");
                        (
                            if n.is_empty() {
                                "(new persona)".to_string()
                            } else {
                                n
                            },
                            "persona ",
                        )
                    }
                    PickScope::System => {
                        let n = form.card.value("name");
                        (
                            if n.is_empty() {
                                "(new system prompt)".to_string()
                            } else {
                                n
                            },
                            "system prompt ",
                        )
                    }
                };
                let _ = id;
                form.draw(f, area, self.scope.section(), &name, right);
            }
            Some(PickMode::Position { edit }) => {
                let hover = self.hover;
                draw_position(f, area, edit, hover)
            }
            None => self.draw_list(f, area),
        }
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        let theme = theme::current();
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);
        let title = vec![Span::styled(
            format!(" {}", self.scope.section()),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )];
        let count = self.items.len().saturating_sub(1);
        let right_text = format!(
            "{} {}{} ",
            count,
            self.scope.noun(),
            if count == 1 { "" } else { "s" }
        );
        render_status_line(
            f,
            chunks[0],
            title,
            Some(Span::styled(right_text, Style::default().fg(theme.muted))),
        );

        let inner = Rect::new(
            chunks[2].x + 1,
            chunks[2].y,
            chunks[2].width.saturating_sub(2),
            chunks[2].height,
        );
        self.rows_rect = inner;
        let h = inner.height as usize;
        self.page = h.max(1);
        let count = self.items.len();
        if count > 0 {
            self.sel = self.sel.min(count - 1);
            keep_row_visible(true, &mut self.scroll, self.sel, self.sel, count, h);
            let end = (self.scroll + h).min(count);
            let w = inner.width as usize;
            for i in self.scroll..end {
                let item = &self.items[i];
                let selected = i == self.sel;
                let star = if item.current { "* " } else { "" };
                let left = format!("  {star}{}", item.label);
                let left = fit_cols(&left, w);
                let used = left.chars().count();
                let detail = if !item.detail.is_empty() && used + 4 < w {
                    fit_cols(&format!("  {}", item.detail), w - used)
                } else {
                    String::new()
                };
                let base = if selected {
                    theme.menu_selected()
                } else {
                    Style::default().fg(theme.fg)
                };
                let dim = Style::default().fg(theme.muted);
                let pad = " ".repeat(w.saturating_sub(used + detail.chars().count()));
                let line = Line::from(vec![
                    Span::styled(left, base),
                    Span::styled(detail, dim),
                    Span::raw(pad),
                ]);
                let row_rect =
                    Rect::new(inner.x, inner.y + (i - self.scroll) as u16, inner.width, 1);
                let mut button = Button::row(line)
                    .selected(selected)
                    .hovered(is_hovered(row_rect, self.hover));
                button.render(f, row_rect);
            }
        }

        let footer = chunks[4];
        if let Some(key) = &self.confirm {
            let shown = self
                .items
                .iter()
                .find(|i| i.key == *key)
                .map(|i| i.label.clone())
                .unwrap_or_else(|| key.clone());
            let text = format!(" Delete '{shown}'? y = yes, any other key = no ");
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(&text, area.width as usize),
                    Style::default().fg(theme.error),
                )),
                footer,
            );
        } else if let Some((msg, err)) = &self.note {
            let color = if *err { theme.error } else { theme.success };
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                    Style::default().fg(color),
                )),
                footer,
            );
        } else {
            let hints = if self.scope == PickScope::Persona {
                " \u{2191}/\u{2193} move \u{b7} Enter choose \u{b7} e edit \u{b7} d delete \u{b7} p position \u{b7} Esc close"
            } else {
                " \u{2191}/\u{2193} move \u{b7} Enter choose \u{b7} e edit \u{b7} d delete \u{b7} Esc close"
            };
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(hints, area.width as usize),
                    Style::default().fg(theme.muted),
                )),
                footer,
            );
        }
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if let Some(PickMode::Form { form, .. }) = &self.mode {
                if form.tap_text(m) {
                    self.tap_keyboard = true;
                }
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Mouse(m) => self.on_mouse(m).await,
            Event::Paste(s) => {
                if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
                    form.paste(&s);
                }
                None
            }
            _ => None,
        }
    }

    async fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        self.hover = Some(Position::new(m.column, m.row));
        if matches!(m.kind, MouseEventKind::Moved) {
            if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
                form.hover = self.hover;
            }
            return None;
        }
        if matches!(self.mode, Some(PickMode::Position { .. })) {
            let act = match self.mode.as_mut() {
                Some(PickMode::Position { edit }) => edit.on_mouse(m),
                _ => PosAction::None,
            };
            match act {
                PosAction::None => {}
                PosAction::Cancel => self.close_position(),
                PosAction::Save => self.save_position().await,
            }
            return None;
        }
        if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
            return form.on_mouse(m);
        }
        match m.kind {
            MouseEventKind::ScrollUp => self.move_by(-3),
            MouseEventKind::ScrollDown => self.move_by(3),
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.rows_rect.contains(pos) {
                    let idx = self.scroll + (m.row - self.rows_rect.y) as usize;
                    if idx < self.items.len() {
                        self.sel = idx;
                        self.confirm = None;
                        self.choose().await;
                    }
                }
            }
            _ => {}
        }
        None
    }

    async fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        if matches!(self.mode, Some(PickMode::Form { .. })) {
            return self.form_key(k).await;
        }
        if matches!(self.mode, Some(PickMode::Position { .. })) {
            self.position_key(k).await;
            return None;
        }
        self.list_key(k).await;
        None
    }

    async fn list_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if let Some(key) = self.confirm.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                self.delete_item(&key).await;
            }
            return;
        }
        self.note = None;
        match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
            ListJump::Pending => return,
            ListJump::First => {
                self.sel = 0;
                return;
            }
            ListJump::Last => {
                self.sel = self.items.len().saturating_sub(1);
                return;
            }
            ListJump::None => {}
        }
        let page = self.page.max(1) as isize;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Enter => self.choose().await,
            KeyCode::Up => self.move_by(-1),
            KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') if !ctrl && !alt => self.move_by(-1),
            KeyCode::Char('j') if !ctrl && !alt => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = self.items.len().saturating_sub(1),
            KeyCode::Char('d') if !ctrl && !alt => {
                if let Some(item) = self.selected_item() {
                    if item.deletable {
                        self.confirm = Some(item.key.clone());
                    }
                }
            }
            KeyCode::Char('e') if !ctrl && !alt => {
                if let Some(item) = self.selected_item() {
                    if item.editable {
                        let id = item.key.clone();
                        self.open_form(Some(id)).await;
                    }
                }
            }
            KeyCode::Char('p') if !ctrl && !alt && self.scope == PickScope::Persona => {
                if let Some(item) = self.selected_item() {
                    if item.editable {
                        let (id, label, pos) = (
                            item.key.clone(),
                            item.label.clone(),
                            item.pos.unwrap_or((0, 2, 0)),
                        );
                        self.mode = Some(PickMode::Position {
                            edit: PosEdit::new(id, label, pos.0, pos.1, pos.2),
                        });
                        self.note = None;
                        self.confirm = None;
                    }
                }
            }
            _ => {}
        }
    }

    async fn choose(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        if item.key == NEW_KEY {
            self.open_form(None).await;
        } else {
            self.activate(&item.key).await;
        }
    }

    async fn activate(&mut self, id: &str) {
        match self.scope {
            PickScope::Persona => {
                let root = self.services.root();
                let cur = persona::current_in(&root);
                if cur.id == id {
                    self.status = Some((format!("now chatting as {}", cur.label()), false));
                    self.quit = true;
                    return;
                }
                match persona::activate(id) {
                    Ok(p) => {
                        self.changed = true;
                        self.status = Some((format!("now chatting as {}", p.label()), false));
                        self.quit = true;
                    }
                    Err(e) => {
                        self.note = Some((format!("could not switch the persona: {:#}", e), true));
                    }
                }
            }
            PickScope::System => {
                let root = self.services.root();
                let cur = sysprompt::current_in(&root).map(|p| p.id);
                if cur.as_deref() == Some(id) {
                    if let Some(p) = sysprompt::current_in(&root) {
                        self.status = Some((format!("system prompt: {}", p.name), false));
                    }
                    self.quit = true;
                    return;
                }
                match sysprompt::activate_async(&self.services, id).await {
                    Ok(p) => {
                        self.changed = true;
                        self.status = Some((format!("system prompt: {}", p.name), false));
                        self.quit = true;
                    }
                    Err(e) => {
                        self.note =
                            Some((format!("could not switch the system prompt: {:#}", e), true));
                    }
                }
            }
        }
    }

    async fn delete_item(&mut self, id: &str) {
        let old_sel = self.sel;
        let note = match self.scope {
            PickScope::Persona => {
                if persona::current_in(&self.services.root()).id == id {
                    (
                        "that persona is in use \u{2014} switch to another one first".to_string(),
                        true,
                    )
                } else {
                    match persona::remove_async(&self.services, id).await {
                        Ok(()) => ("deleted the persona".to_string(), false),
                        Err(e) => (format!("could not delete the persona: {:#}", e), true),
                    }
                }
            }
            PickScope::System => {
                let in_use = sysprompt::current_in(&self.services.root())
                    .map(|p| p.id == id)
                    .unwrap_or(false);
                if in_use {
                    (
                        "that system prompt is in use \u{2014} switch to another one first"
                            .to_string(),
                        true,
                    )
                } else {
                    match sysprompt::remove_async(&self.services, id).await {
                        Ok(()) => ("deleted the system prompt".to_string(), false),
                        Err(e) => (format!("could not delete the system prompt: {:#}", e), true),
                    }
                }
            }
        };
        if !note.1 {
            self.reload().await;
            self.sel = old_sel.min(self.items.len().saturating_sub(1));
        }
        self.note = Some(note);
    }

    async fn open_form(&mut self, id: Option<String>) {
        let card = match (&self.scope, &id) {
            (PickScope::Persona, None) => CardModal::persona("", "", "", &self.cfg),
            (PickScope::Persona, Some(want)) => {
                let list = match persona::list_async(&self.services).await {
                    Ok(l) => l,
                    Err(e) => {
                        self.note = Some((format!("personas: {:#}", e), true));
                        return;
                    }
                };
                let Some(p) = list.into_iter().find(|p| p.id == *want) else {
                    self.note = Some(("that persona no longer exists".to_string(), true));
                    return;
                };
                CardModal::persona(&p.name, &p.title, &p.description, &self.cfg)
            }
            (PickScope::System, None) => CardModal::sysprompt("", "", "", &self.cfg),
            (PickScope::System, Some(want)) => {
                let list = match sysprompt::list_async(&self.services).await {
                    Ok(l) => l,
                    Err(e) => {
                        self.note = Some((format!("system prompts: {:#}", e), true));
                        return;
                    }
                };
                let Some(p) = list.into_iter().find(|p| p.id == *want) else {
                    self.note = Some(("that system prompt no longer exists".to_string(), true));
                    return;
                };
                CardModal::sysprompt(&p.name, &p.content, &p.post_history, &self.cfg)
            }
        };
        self.mode = Some(PickMode::Form {
            form: Box::new(Form::new(card, &self.cfg)),
            id,
        });
        self.note = None;
        self.confirm = None;
    }

    async fn form_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let text_active = self
            .mode
            .as_ref()
            .is_some_and(|m| matches!(m, PickMode::Form { form, .. } if form.text_active()));
        if text_active {
            let save_all = self
                .mode
                .as_ref()
                .is_some_and(|m| matches!(m, PickMode::Form { form, .. } if form.text_save_key(k)));
            let clip = match self.mode.as_mut() {
                Some(PickMode::Form { form, .. }) => form.text_key(k),
                _ => None,
            };
            let still = self
                .mode
                .as_ref()
                .is_some_and(|m| matches!(m, PickMode::Form { form, .. } if form.text_active()));
            if save_all && !still {
                self.save_pick_form().await;
            }
            return clip;
        }
        if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
            if form.jump_key(&k) {
                return None;
            }
        }
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if (ctrl && k.code == KeyCode::Char('s')) || (k.code == KeyCode::Char('s') && !ctrl && !alt)
        {
            self.save_pick_form().await;
            return None;
        }
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && !ctrl && !alt {
            let close = match self.mode.as_mut() {
                Some(PickMode::Form { form, .. }) => form.handle_esc(),
                _ => true,
            };
            if close {
                self.close_form().await;
            }
            return None;
        }
        if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
            form.note = None;
            form.common_key(k);
        }
        None
    }

    async fn save_pick_form(&mut self) {
        let (kind, id, values, saved_keys) = {
            let Some(PickMode::Form { form, id }) = self.mode.as_ref() else {
                return;
            };
            if form.card.value("name").is_empty() {
                let want = match self.scope {
                    PickScope::Persona => "give the persona a name",
                    PickScope::System => "give the system prompt a name",
                };
                let msg = want.to_string();
                if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
                    form.note = Some((msg, true));
                }
                return;
            }
            match self.scope {
                PickScope::Persona => (
                    self.scope,
                    id.clone(),
                    vec![
                        form.card.value("name"),
                        form.card.value("title"),
                        form.card.value("description"),
                    ],
                    vec!["name", "title", "description"],
                ),
                PickScope::System => (
                    self.scope,
                    id.clone(),
                    vec![
                        form.card.value("name"),
                        form.card.value("content"),
                        form.card.value("post_history"),
                    ],
                    vec!["name", "content", "post_history"],
                ),
            }
        };
        let name = values[0].clone();
        let (saved_id, msg) = match kind {
            PickScope::Persona => {
                let existing = id.as_deref();
                match persona::put_async(&self.services, existing, &name, &values[1], &values[2])
                    .await
                {
                    Ok(p) if existing.is_some() => {
                        let msg = format!("saved persona {}", name);
                        (p.id, msg)
                    }
                    Ok(p) => {
                        let msg = format!("created persona {}", name);
                        (p.id, msg)
                    }
                    Err(e) => {
                        let msg = format!("could not save the persona: {:#}", e);
                        if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
                            form.note = Some((msg, true));
                        }
                        return;
                    }
                }
            }
            PickScope::System => {
                let existing = id.as_deref();
                match sysprompt::put_async(&self.services, existing, &name, &values[1], &values[2])
                    .await
                {
                    Ok(p) if existing.is_some() => {
                        let msg = format!("saved system prompt {}", name);
                        (p.id, msg)
                    }
                    Ok(p) => {
                        let msg = format!("created system prompt {}", name);
                        (p.id, msg)
                    }
                    Err(e) => {
                        let msg = format!("could not save the system prompt: {:#}", e);
                        if let Some(PickMode::Form { form, .. }) = self.mode.as_mut() {
                            form.note = Some((msg, true));
                        }
                        return;
                    }
                }
            }
        };
        self.changed = true;
        self.status = Some((msg.clone(), false));
        if let Some(PickMode::Form { form, id }) = self.mode.as_mut() {
            *id = Some(saved_id);
            form.card.mark_saved("name");
            for k in saved_keys.iter().skip(1) {
                form.card.mark_saved(k);
            }
            form.discard_armed = false;
            form.note = Some((msg, false));
        }
    }

    async fn close_form(&mut self) {
        let (id, dirty) = match self.mode.take() {
            Some(PickMode::Form { form, id }) => (id, form.dirty()),
            Some(other) => {
                self.mode = Some(other);
                return;
            }
            None => return,
        };
        if dirty {
            self.discarded = true;
            let msg = format!("{}: changes discarded", self.scope.noun());
            self.note = Some((msg, false));
        }
        self.reload().await;
        if let Some(id) = id {
            self.select_key(&id);
        } else {
            self.select_current();
        }
    }

    async fn position_key(&mut self, k: KeyEvent) {
        let vim = self.cfg.vim_enabled();
        let act = match self.mode.as_mut() {
            Some(PickMode::Position { edit }) => edit.handle_key_vim(k, vim),
            _ => PosAction::None,
        };
        match act {
            PosAction::None => {}
            PosAction::Cancel => self.close_position(),
            PosAction::Save => self.save_position().await,
        }
    }

    fn close_position(&mut self) {
        self.mode = None;
        self.note = None;
        self.select_current();
    }

    async fn save_position(&mut self) {
        let edit = match self.mode.as_ref() {
            Some(PickMode::Position { edit }) => {
                Some((edit.id.clone(), edit.position, edit.depth, edit.role))
            }
            _ => None,
        };
        let Some((id, position, depth, role)) = edit else {
            return;
        };
        match persona::set_injection(&id, position, depth, role) {
            Ok(p) => {
                self.changed = true;
                let msg = format!(
                    "{}: {}",
                    p.name,
                    posedit::position_note(p.position, p.depth, p.role)
                );
                self.status = Some((msg.clone(), false));
                self.note = Some((msg, false));
                self.mode = None;
                self.reload().await;
                self.select_key(&id);
            }
            Err(e) => {
                if let Some(PickMode::Position { edit }) = self.mode.as_mut() {
                    edit.note = Some(format!("could not save: {:#}", e));
                }
            }
        }
    }
}

fn draw_position(f: &mut Frame, area: Rect, edit: &mut PosEdit, hover: Option<Position>) {
    let theme = theme::current();
    if area.width < 12 || area.height < 5 {
        f.render_widget(
            Paragraph::new("too small").style(Style::default().fg(theme.muted)),
            area,
        );
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    let title = vec![
        Span::styled(
            " Persona",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" / position of {}", edit.label),
            Style::default().fg(theme.muted),
        ),
    ];
    render_status_line(
        f,
        chunks[0],
        title,
        Some(Span::styled("position ", Style::default().fg(theme.muted))),
    );
    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    edit.window = area;
    edit.rows_area = inner;
    let rows = edit.rows();
    let w = inner.width as usize;
    for (i, r) in rows.iter().enumerate() {
        let selected = edit.sel == *r;
        let (label, value) = match r {
            PosRow::Position => ("Position", arrows(&posedit::position_name(edit.position))),
            PosRow::Depth => ("Depth", edit.depth.to_string()),
            PosRow::Role => ("Role", posedit::role_name(edit.role).to_string()),
        };
        let text = fit_cols(&format!("  {:<12} {value}", label), w);
        let style = if selected {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let row_rect = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
        let mut button = Button::row(Line::from(Span::styled(text, style)))
            .selected(selected)
            .hovered(is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }
    if rows.len() < inner.height as usize {
        let note_y = inner.y + rows.len() as u16 + 1;
        if note_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    fit_cols(
                        &posedit::position_note(edit.position, edit.depth, edit.role),
                        w,
                    ),
                    Style::default().fg(theme.soft),
                )),
                Rect::new(inner.x, note_y, inner.width, 1),
            );
        }
    }

    let footer = chunks[4];
    if let Some(msg) = &edit.note {
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(theme.error),
            )),
            footer,
        );
    } else {
        let hints = " \u{2191}\u{2193} select \u{b7} \u{2190}\u{2192} change \u{b7} Enter save \u{b7} Esc back";
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(hints, area.width as usize),
                Style::default().fg(theme.muted),
            )),
            footer,
        );
    }
}

// ------------------------------------------------------------------- /note

pub struct NoteExit {
    pub saved: Option<Note>,
    pub discarded: bool,
    pub note: Option<(String, bool)>,
}

pub struct NoteScreen {
    form: Form,
    saved: Option<Note>,
    quit: bool,
    discarded: bool,
    note: Option<(String, bool)>,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

impl NoteScreen {
    pub fn new(cfg: &Input, n: &Note) -> NoteScreen {
        let card = CardModal::note(n, cfg);
        NoteScreen {
            form: Form::new(card, cfg),
            saved: None,
            quit: false,
            discarded: false,
            note: None,
            tap_keyboard: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn exit(&self) -> NoteExit {
        NoteExit {
            saved: self.saved.clone(),
            discarded: self.discarded,
            note: self.note.clone(),
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        self.form
            .draw(f, f.area(), "Author's note", "", "author's note ");
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if self.form.tap_text(m) {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.form.on_mouse(m),
            Event::Paste(s) => {
                self.form.paste(&s);
                None
            }
            _ => None,
        }
    }

    fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        if self.form.text_active() {
            let save_all = self.form.text_save_key(k);
            let clip = self.form.text_key(k);
            if save_all && !self.form.text_active() {
                self.save();
            }
            return clip;
        }
        if self.form.jump_key(&k) {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if (ctrl && k.code == KeyCode::Char('s')) || (k.code == KeyCode::Char('s') && !ctrl && !alt)
        {
            self.save();
            return None;
        }
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && !ctrl && !alt {
            if self.form.handle_esc() {
                self.discarded = self.form.dirty();
                if self.discarded {
                    self.note = Some(("author's note: changes discarded".to_string(), false));
                }
                self.quit = true;
            }
            return None;
        }
        self.form.note = None;
        self.form.common_key(k);
        None
    }

    fn save(&mut self) {
        let v = |key: &str| self.form.card.value(key);
        let d = Note::default();
        let position = note::parse_position(&v("position")).unwrap_or(d.position);
        let depth = note::parse_number(&v("depth"), note::MAX_DEPTH).unwrap_or(d.depth);
        let role = note::parse_role(&v("role")).unwrap_or(d.role);
        let interval = note::parse_number(&v("interval"), note::MAX_INTERVAL).unwrap_or(d.interval);
        let n = Note {
            text: v("note"),
            position,
            depth,
            role,
            interval,
        };
        let msg = if n.text.trim().is_empty() {
            "author's note saved (no text: nothing is sent)".to_string()
        } else if n.interval == 0 {
            "author's note saved (interval: never)".to_string()
        } else {
            "author's note saved".to_string()
        };
        self.saved = Some(n);
        self.note = Some((msg.clone(), false));
        for k in ["note", "position", "depth", "role", "interval"] {
            self.form.card.mark_saved(k);
        }
        self.form.discard_armed = false;
        self.form.note = Some((msg, false));
    }
}

// ----------------------------------------------------------------- /memory

pub struct MemoryExit {
    pub changed: bool,
    pub discarded: bool,
    pub note: Option<(String, bool)>,
}

/// Header status and quiet mode lines for `/memory`, clarifying which matcher
/// will run for the current draft `Memory` toggle and embedding setup.
fn memory_ui(emb: &EmbeddingConfig, memory_on: bool) -> (&'static str, Vec<String>) {
    let source = match emb.memory_connection() {
        Some(c) => format!("{} ({})", c.name, c.kind.label()),
        None => "no connection".to_string(),
    };
    let status = if memory_on {
        if emb.memory_ready() {
            "embeddings on "
        } else if emb.memory.enabled {
            "word matching \u{b7} embeddings incomplete "
        } else {
            "word matching "
        }
    } else if emb.memory_ready() {
        "embeddings on \u{b7} memory off "
    } else if emb.memory.enabled {
        "memory off \u{b7} embeddings incomplete "
    } else {
        "memory off "
    };
    let info = if !memory_on {
        let second = if emb.memory_ready() {
            format!("Embeddings are on ({source}); turn Memory on to use them.")
        } else if emb.memory.enabled {
            "Embeddings setup is incomplete; fix it in /embedding, then turn Memory on.".to_string()
        } else {
            "Turn Memory on for word matching; enable embeddings in /embedding.".to_string()
        };
        vec![
            "Memory is off \u{2014} no older messages are recalled.".to_string(),
            second,
        ]
    } else if emb.memory_ready() {
        vec![
            format!("Recall: embeddings via {source} (replaces word matching)."),
            "Match is cosine similarity %; configure embeddings in /embedding.".to_string(),
        ]
    } else if emb.memory.enabled {
        vec![
            "Recall: word matching fallback \u{2014} embeddings setup incomplete.".to_string(),
            "Select a complete connection in /embedding, or turn off Use embeddings.".to_string(),
        ]
    } else {
        vec![
            "Recall: offline word matching \u{2014} embeddings are off.".to_string(),
            "Turn on Use embeddings in /embedding to recall by meaning.".to_string(),
        ]
    };
    (status, info)
}

pub struct MemoryScreen {
    services: Arc<Services>,
    form: Form,
    emb_cfg: EmbeddingConfig,
    changed: bool,
    quit: bool,
    discarded: bool,
    note: Option<(String, bool)>,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

impl MemoryScreen {
    pub fn new(services: Arc<Services>, cfg: &Input) -> MemoryScreen {
        let v = config::load_vector_memory_in(&services.root());
        let emb_cfg = crate::embeddings::load_config_in(&services.root());
        let card = CardModal::vector(&v, cfg);
        MemoryScreen {
            services,
            form: Form::new(card, cfg),
            emb_cfg,
            changed: false,
            quit: false,
            discarded: false,
            note: None,
            tap_keyboard: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn exit(&self) -> MemoryExit {
        MemoryExit {
            changed: self.changed,
            discarded: self.discarded,
            note: self.note.clone(),
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let memory_on = self.form.card.value("enabled") == "on";
        let (status, info) = memory_ui(&self.emb_cfg, memory_on);
        self.form.info = info;
        self.form.draw(f, f.area(), "Vector memory", "", status);
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if self.form.tap_text(m) {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.form.on_mouse(m),
            Event::Paste(s) => {
                self.form.paste(&s);
                None
            }
            _ => None,
        }
    }

    fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        if self.form.text_active() {
            let save_all = self.form.text_save_key(k);
            let clip = self.form.text_key(k);
            if save_all && !self.form.text_active() {
                self.save();
            }
            return clip;
        }
        if self.form.jump_key(&k) {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if (ctrl && k.code == KeyCode::Char('s')) || (k.code == KeyCode::Char('s') && !ctrl && !alt)
        {
            self.save();
            return None;
        }
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) && !ctrl && !alt {
            if self.form.handle_esc() {
                self.discarded = self.form.dirty() && !self.changed;
                if self.discarded {
                    self.note = Some(("vector memory: changes discarded".to_string(), false));
                }
                self.quit = true;
            }
            return None;
        }
        self.form.note = None;
        self.form.common_key(k);
        None
    }

    fn save(&mut self) {
        let card = &self.form.card;
        let v = VectorMemoryConfig {
            enabled: card.value("enabled") == "on",
            results: note::parse_number(
                &card.value("results"),
                crate::cardedit::VECTOR_MAX_RESULTS,
            )
            .unwrap_or(3),
            recent: note::parse_number(&card.value("recent"), crate::cardedit::VECTOR_MAX_RECENT)
                .unwrap_or(12),
            min_score: note::parse_number(&card.value("min_score"), 100).unwrap_or(15),
            depth: note::parse_number(&card.value("depth"), note::MAX_DEPTH).unwrap_or(4),
            role: card.value("role"),
            template: card.value("template"),
        };
        if let Err(e) = config::save_vector_memory_in(&self.services.root(), &v) {
            let msg = format!("not saved: {:#}", e);
            self.form.note = Some((msg.clone(), true));
            self.note = Some((msg, true));
            return;
        }
        self.changed = true;
        let msg = if v.enabled {
            if self.emb_cfg.memory_ready() {
                "vector memory saved (on - embeddings)".to_string()
            } else {
                "vector memory saved (on - word matching)".to_string()
            }
        } else {
            "vector memory saved (off)".to_string()
        };
        for k in [
            "enabled",
            "results",
            "recent",
            "min_score",
            "depth",
            "role",
            "template",
        ] {
            self.form.card.mark_saved(k);
        }
        self.form.discard_armed = false;
        self.form.note = Some((msg.clone(), false));
        self.note = Some((msg, false));
    }
}

// ------------------------------------------------------- /summarize-prompt

pub struct SummarizePromptExit {
    pub discarded: bool,
    pub note: Option<(String, bool)>,
}

/// The full-screen `/summarize-prompt` (`/summ-prompt`) editor: the prompt
/// text `/summarize` sends, as a plain text editor (like `/config`, with
/// line numbers), saved to `summarize-prompt.yaml`. It opens on
/// whatever is saved, or the built-in default (the prompt that used to be
/// hard-coded) when nothing is. `:default` in the editor (or saving an
/// empty text) restores that built-in prompt.
pub struct SummarizePromptScreen {
    services: Arc<Services>,
    input: Input,
    orig: String,
    note: Option<(String, bool)>,
    discard_armed: bool,
    scroll: usize,
    /// First visible column when wrapping is off (`editor.wrap: false`).
    hscroll: usize,
    follow: bool,
    text_w: usize,
    view_h: usize,
    text_x: u16,
    cursor_xy: Option<(u16, u16)>,
    quit: bool,
    discarded: bool,
    status: Option<(String, bool)>,
    body_rect: Rect,
    /// A mouse press landed in the editor (phone keyboard handoff).
    tap_keyboard: bool,
}

impl SummarizePromptScreen {
    pub fn new(services: Arc<Services>, cfg: &Input) -> SummarizePromptScreen {
        let text = config::load_summarize_prompt_in(&services.root());
        let mut input = Input::default();
        input.copy_config(cfg);
        input.set_autopair(false);
        input.text = norm_text(&text);
        input.cursor = 0;
        input.enter_insert();
        if input.vim_enabled() {
            input.enter_normal();
        }
        let orig = input.text.clone();
        SummarizePromptScreen {
            services,
            input,
            orig,
            note: None,
            discard_armed: false,
            scroll: 0,
            hscroll: 0,
            follow: true,
            text_w: 60,
            view_h: 10,
            text_x: 0,
            cursor_xy: None,
            quit: false,
            discarded: false,
            status: None,
            body_rect: Rect::default(),
            tap_keyboard: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn exit(&self) -> SummarizePromptExit {
        SummarizePromptExit {
            discarded: self.discarded,
            note: self.status.clone(),
        }
    }

    fn dirty(&self) -> bool {
        self.input.text != self.orig
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let theme = theme::current();
        if area.width < 12 || area.height < 5 {
            f.render_widget(
                Paragraph::new("too small").style(Style::default().fg(theme.muted)),
                area,
            );
            return;
        }
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);
        let title = vec![
            Span::styled(
                " Summarize prompt",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" / summarize-prompt.yaml", Style::default().fg(theme.muted)),
        ];
        let mut right = String::new();
        if self.dirty() {
            right.push_str("unsaved \u{b7} ");
        }
        right.push_str(
            if self.input.text.trim() == crate::summary::DEFAULT_PROMPT {
                "built-in default "
            } else {
                "custom "
            },
        );
        render_status_line(
            f,
            chunks[0],
            title,
            Some(Span::styled(right, Style::default().fg(theme.muted))),
        );

        let body = chunks[2];
        let inner = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.body_rect = inner;
        let live = self.input.command_live();
        let view = live
            .as_ref()
            .and_then(|l| l.text.clone())
            .unwrap_or_else(|| self.input.text.clone());
        // Line numbers in a gutter at the left (like `/config`): the text,
        // the cursor and clicks are all shifted by its width.
        let line_count = view.split('\n').count().max(1);
        let gutter = {
            let g = line_count.to_string().len().max(2) + 1;
            if (inner.width as usize) >= g + 12 {
                g
            } else {
                0
            }
        };
        let visible_w = (inner.width as usize).saturating_sub(gutter).max(1);
        // `editor.wrap: false`: one row per line, sliced at `hscroll`; the
        // stored layout width is then the full logical width (motions and
        // clicks use it, plus `hscroll` for the column).
        let nowrap = !self.input.wrap_enabled();
        let layout_w = if nowrap {
            crate::ui::max_line_cols(&view).max(visible_w)
        } else {
            visible_w
        };
        let view_h = inner.height as usize;
        self.text_w = layout_w;
        self.view_h = view_h;
        self.text_x = inner.x + gutter as u16;
        let view_chars: Vec<char> = view.chars().collect();
        let cur = if live.is_some() {
            0
        } else {
            self.input.cursor.min(view_chars.len())
        };
        let (rows, (crow, ccol), starts) = if nowrap {
            let (l, p, s, hs) = crate::ui::layout_input_nowrap(
                &view,
                cur,
                visible_w,
                self.hscroll,
                self.input.side_scroll_off(),
            );
            self.hscroll = hs;
            (l, p, s)
        } else {
            self.hscroll = 0;
            crate::ui::layout_input(&view, cur, visible_w)
        };
        let cursor_line = crate::ui::logical_line_of(&view_chars, cur);
        let total = rows.len();
        let max_scroll = total.saturating_sub(view_h);
        if self.follow && view_h > 0 {
            // `editor.scroll_off` lines of context above/below the cursor.
            let off = self.input.scroll_off().min(view_h.saturating_sub(1) / 2);
            if crow < self.scroll + off {
                self.scroll = crow.saturating_sub(off);
            } else if crow >= self.scroll + view_h - off {
                self.scroll = crow + 1 + off - view_h;
            }
        }
        self.scroll = self.scroll.min(max_scroll);
        let end = (self.scroll + view_h).min(total);
        let sel = if live.is_some() {
            None
        } else {
            self.input.selection()
        };
        let found = live.as_ref().map(|l| l.marks.clone()).unwrap_or_default();
        let replacing = live.as_ref().is_some_and(|l| l.text.is_some());
        let styles = text_styles(&view_chars);
        let dim = Style::default().fg(theme.muted);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for r in self.scroll..end {
            let start = starts[r];
            let first = nowrap || start == 0 || view_chars.get(start - 1) == Some(&'\n');
            let logical = view_chars[..start].iter().filter(|c| **c == '\n').count();
            let num = if gutter > 0 {
                if first {
                    let lineno = crate::ui::line_number_display(
                        logical,
                        cursor_line,
                        self.input.relative_line_numbers(),
                    );
                    format!("{:>1$} ", lineno, gutter - 1)
                } else {
                    " ".repeat(gutter)
                }
            } else {
                String::new()
            };
            let num_style = if first {
                crate::ui::gutter_number_style(
                    logical,
                    cursor_line,
                    self.input.relative_line_numbers(),
                    theme.fg,
                    theme.muted,
                )
            } else {
                dim
            };
            let mut row_line = input_row_styled(
                &rows[r],
                start,
                &view_chars,
                &styles,
                sel,
                &found,
                replacing,
                &[],
                &[],
            );
            if gutter > 0 {
                row_line.spans.insert(0, Span::styled(num, num_style));
            }
            lines.push(row_line);
        }
        f.render_widget(Paragraph::new(lines), inner);
        self.cursor_xy = if self.input.mode == Mode::Command {
            None
        } else {
            Some((
                self.text_x + ccol.min(visible_w.saturating_sub(1)) as u16,
                inner.y + (crow.saturating_sub(self.scroll)) as u16,
            ))
        };
        if self.input.mode == Mode::Command {
            let keep = (area.width as usize).saturating_sub(2);
            let shown = self.input.command_text().chars().count().min(keep);
            f.set_cursor_position((
                (area.x + 1 + shown as u16).min(area.x + area.width.saturating_sub(1)),
                chunks[4].y,
            ));
        } else if let Some((x, y)) = self.cursor_xy {
            f.set_cursor_position((x, y));
        }

        let footer = chunks[4];
        if self.input.mode == Mode::Command {
            let cs: Vec<char> = self.input.command_text().chars().collect();
            let keep = (area.width as usize).saturating_sub(2);
            let shown: String = cs[cs.len().saturating_sub(keep)..].iter().collect();
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", Style::default().fg(theme.info)),
                    Span::raw(shown),
                ])),
                footer,
            );
        } else if let Some((msg, err)) = &self.note {
            let color = if *err { theme.error } else { theme.success };
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                    Style::default().fg(color),
                )),
                footer,
            );
        } else {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if self.input.vim_enabled() {
                let (tag, color) = match self.input.mode {
                    Mode::Insert => (" INSERT ", theme.success),
                    Mode::Normal => (" NORMAL ", theme.special),
                    Mode::Command => (" COMMAND ", theme.info),
                    Mode::Visual => (" VISUAL ", theme.warning),
                };
                spans.push(Span::styled(
                    tag,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            let hint = if self.dirty() {
                " {{user}}/{{char}} filled in \u{b7} Ctrl+S save \u{b7} :wq save & close \u{b7} :default built-in prompt \u{b7} Esc cancel "
            } else {
                " {{user}}/{{char}} filled in \u{b7} Ctrl+S save \u{b7} :wq save & close \u{b7} :default built-in prompt \u{b7} Esc close "
            };
            spans.push(Span::styled(hint, theme.hint_style()));
            f.render_widget(Paragraph::new(Line::from(spans)), footer);
        }
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                && self.body_rect.contains(Position::new(m.column, m.row))
            {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.on_mouse(m),
            Event::Paste(s) => {
                if self.input.mode == Mode::Command {
                    return None;
                }
                let text = s.replace("\r\n", "\n").replace('\r', "\n");
                self.input.paste_text(&text);
                self.input.clamp_normal();
                self.follow = true;
                None
            }
            _ => None,
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
                None
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll = self.scroll.saturating_add(3);
                None
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.body_rect.contains(pos) {
                    let row = self.scroll + (m.row - self.body_rect.y) as usize;
                    let col = (m.column.saturating_sub(self.text_x)) as usize + self.hscroll;
                    let idx = crate::ui::index_at(&self.input.text, self.text_w.max(1), row, col);
                    self.input.mouse_press(idx, m.column, m.row);
                    if self.input.tap_move_cursor() {
                        self.input.cursor = idx;
                        self.input.cancel_pending();
                        self.input.clamp_normal();
                    }
                    self.follow = true;
                } else {
                    // Pressing outside the text ends a released selection.
                    self.input.clear_mouse_selection();
                }
                None
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let r = self.body_rect;
                if r.width > 0 && r.height > 0 {
                    let cy = m.row.clamp(r.y, r.y + r.height - 1);
                    let row = self.scroll + (cy - r.y) as usize;
                    let col = (m.column.saturating_sub(self.text_x)) as usize + self.hscroll;
                    let idx = crate::ui::index_at(&self.input.text, self.text_w.max(1), row, col);
                    if self.input.mouse_drag(idx, m.column, m.row) {
                        self.follow = true;
                    }
                }
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.input.mouse_release();
                self.input.take_clipboard()
            }
            _ => None,
        }
    }

    fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if ctrl && k.code == KeyCode::Char('s') {
            self.save(false);
            return None;
        }
        self.note = None;
        self.follow = true;
        let was_armed = std::mem::replace(&mut self.discard_armed, false);
        let width = self.text_w.max(1);
        let page = self.view_h.saturating_sub(1).max(1);
        let mut clip: Option<String> = None;
        let mut write = false;
        let mut quit_after = false;
        let mut close = false;
        let mode = self.input.mode;
        let tab_spaces = self.input.mode == Mode::Insert;

        if mode == Mode::Command {
            match k.code {
                KeyCode::Char('u') if ctrl => self.input.command_clear(),
                KeyCode::Char('w') if ctrl => self.input.command_delete_word(),
                KeyCode::Char(ch) if !ctrl && !alt => self.input.command_push(ch),
                KeyCode::Backspace => self.input.command_backspace(),
                KeyCode::Esc => self.input.cancel_command(),
                KeyCode::Enter
                    if matches!(self.input.command_text().trim(), "default" | "reset") =>
                {
                    self.reset_default();
                }
                KeyCode::Enter => match self.input.run_command() {
                    Ok(msg) if !msg.is_empty() => self.note = Some((msg, false)),
                    Ok(_) => {}
                    Err(e) => self.note = Some((e, true)),
                },
                _ => {}
            }
            if self.input.take_write_req() {
                write = true;
            }
            if self.input.take_quit_req() {
                quit_after = true;
            }
            if let Some(force) = self.input.take_quit_only_req() {
                if force || !self.dirty() {
                    if force && self.dirty() {
                        self.discarded = true;
                    }
                    quit_after = true;
                } else {
                    self.note = Some((
                        "E37: No write since last change (add ! to override)".to_string(),
                        true,
                    ));
                }
            }
        } else if matches!(mode, Mode::Normal | Mode::Visual)
            && !ctrl
            && !alt
            && matches!(k.code, KeyCode::Char(_))
        {
            if let KeyCode::Char(ch) = k.code {
                self.input.normal_key(ch, width);
                clip = self.input.take_clipboard();
            }
        } else if matches!(mode, Mode::Normal | Mode::Visual)
            && ctrl
            && !alt
            && matches!(k.code, KeyCode::Char('u') | KeyCode::Char('d'))
        {
            let dir = if k.code == KeyCode::Char('u') { -1 } else { 1 };
            self.input.move_rows(dir, (self.view_h / 2).max(1), width);
        } else {
            match k.code {
                KeyCode::Esc => match mode {
                    Mode::Visual => self.input.exit_visual(),
                    Mode::Insert if self.input.vim_enabled() => self.input.enter_normal(),
                    _ => {
                        self.input.cancel_pending();
                        if self.dirty() && !was_armed {
                            self.discard_armed = true;
                            self.note = Some((
                                "unsaved changes: Esc again discards, Ctrl+S saves".to_string(),
                                true,
                            ));
                        } else {
                            close = true;
                        }
                    }
                },
                KeyCode::Enter => match mode {
                    Mode::Insert => self.input.insert_char('\n'),
                    Mode::Normal => {
                        self.input.move_vertical(1, width);
                    }
                    _ => {}
                },
                KeyCode::Backspace => self.input.backspace(),
                KeyCode::Delete => self.input.delete(),
                KeyCode::Left if alt && !ctrl => self.input.word_left(width),
                KeyCode::Right if alt && !ctrl => self.input.word_right(width),
                KeyCode::Left => self.input.left(),
                KeyCode::Right => self.input.right(),
                KeyCode::Up => {
                    self.input.move_vertical(-1, width);
                }
                KeyCode::Down => {
                    self.input.move_vertical(1, width);
                }
                KeyCode::Home => self.input.home(),
                KeyCode::End => self.input.end(),
                KeyCode::PageUp => {
                    for _ in 0..page {
                        self.input.move_vertical(-1, width);
                    }
                }
                KeyCode::PageDown => {
                    for _ in 0..page {
                        self.input.move_vertical(1, width);
                    }
                }
                KeyCode::Tab if tab_spaces && !ctrl && !alt => {
                    self.input.insert_char(' ');
                    self.input.insert_char(' ');
                }
                KeyCode::Char('a') if ctrl => self.input.home(),
                KeyCode::Char('e') if ctrl => self.input.end(),
                KeyCode::Char('w') if ctrl => self.input.delete_word_back(),
                KeyCode::Char(ch) if (!ctrl && !alt) || (ctrl && alt) => self.input.type_char(ch),
                _ => {}
            }
        }
        self.input.clamp_normal();
        if write {
            self.save(close || quit_after);
        } else if close || quit_after {
            if close {
                self.discarded = self.dirty();
                if self.discarded {
                    self.status = Some(("summarize prompt: changes discarded".to_string(), false));
                }
            }
            self.quit = true;
        }
        clip
    }

    /// `:default` (or `:reset`): replace the text with the built-in prompt.
    fn reset_default(&mut self) {
        self.input.cancel_command();
        self.input.text = crate::summary::DEFAULT_PROMPT.to_string();
        self.input.cursor = 0;
        self.input.clamp_normal();
        self.discard_armed = false;
        self.note = Some((
            "built-in default restored (Ctrl+S saves)".to_string(),
            false,
        ));
    }

    fn save(&mut self, close: bool) {
        // Saving an empty text restores (and shows) the built-in prompt.
        let trimmed = self.input.text.trim();
        let text = if trimmed.is_empty() {
            crate::summary::DEFAULT_PROMPT.to_string()
        } else {
            trimmed.to_string()
        };
        if let Err(e) = config::save_summarize_prompt_in(&self.services.root(), &text) {
            let msg = format!("not saved: {:#}", e);
            self.note = Some((msg.clone(), true));
            self.status = Some((msg, true));
            return;
        }
        if self.input.text.trim().is_empty() {
            self.input.text = crate::summary::DEFAULT_PROMPT.to_string();
            self.input.cursor = 0;
            self.input.clamp_normal();
        }
        self.orig = self.input.text.clone();
        self.discard_armed = false;
        let msg = if text == crate::summary::DEFAULT_PROMPT {
            "summarize prompt saved (the built-in default)".to_string()
        } else {
            "summarize prompt saved".to_string()
        };
        self.note = Some((msg.clone(), false));
        self.status = Some((msg, false));
        if close {
            self.quit = true;
        }
    }
}

// ----------------------------------------------------------------- /config

pub struct ConfigExit {
    pub cfg: Option<FileConfig>,
    pub discarded: bool,
    pub note: Option<(String, bool)>,
}

pub struct ConfigScreen {
    services: Arc<Services>,
    input: Input,
    orig: String,
    note: Option<(String, bool)>,
    discard_armed: bool,
    scroll: usize,
    /// First visible column when wrapping is off (`editor.wrap: false`).
    hscroll: usize,
    follow: bool,
    text_w: usize,
    view_h: usize,
    text_x: u16,
    cursor_xy: Option<(u16, u16)>,
    quit: bool,
    discarded: bool,
    cfg: Option<FileConfig>,
    status: Option<(String, bool)>,
    body_rect: Rect,
    /// A mouse press landed in the editor (phone keyboard handoff).
    tap_keyboard: bool,
}

/// The indentation one level in a YAML text, as the text itself uses it:
/// a tab when any line is tab-indented, else the smallest space indent
/// found (the template's 2), else two spaces. (`/config` is otherwise
/// spaces throughout: the template indents by 2 and pasted tabs are
/// turned into spaces by the input box.)
fn config_indent_unit(text: &str) -> String {
    let mut min_spaces: Option<usize> = None;
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let ws: String = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if ws.starts_with('\t') {
            return "\t".to_string();
        }
        if !ws.is_empty() {
            min_spaces = Some(min_spaces.map_or(ws.len(), |m| m.min(ws.len())));
        }
    }
    " ".repeat(min_spaces.unwrap_or(2))
}

/// `indent` with one level (`unit`) removed.
fn strip_one_indent(indent: &str, unit: &str) -> String {
    if let Some(rest) = indent.strip_suffix(unit) {
        rest.to_string()
    } else {
        indent
            .chars()
            .take(indent.chars().count().saturating_sub(1))
            .collect()
    }
}

/// The indent a new line gets when Enter is pressed at `cursor` in
/// `/config`: after a `key:` the next level (one indent unit deeper than
/// the line's own indent), after a `- item` the next item at the same
/// indent, on a blank indented line or an empty `-` one level up, and
/// otherwise the current line's indent copied.
fn config_enter_indent(text: &str, cursor: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let cur = cursor.min(chars.len());
    let ls = chars[..cur]
        .iter()
        .rposition(|c| *c == '\n')
        .map(|p| p + 1)
        .unwrap_or(0);
    let le = chars[cur..]
        .iter()
        .position(|c| *c == '\n')
        .map(|p| cur + p)
        .unwrap_or(chars.len());
    let indent: String = chars[ls..le]
        .iter()
        .take_while(|c| **c == ' ' || **c == '\t')
        .collect();
    let before: String = chars[ls..cur].iter().collect();
    let after: String = chars[cur..le].iter().collect();
    let unit = config_indent_unit(text);
    let trimmed = before.trim_end();
    if trimmed.is_empty() && after.trim().is_empty() {
        return strip_one_indent(&indent, &unit);
    }
    if trimmed.ends_with(':') {
        let content: String = chars[ls..le].iter().collect();
        let mut rest = content.trim_start();
        let mut list_cols = 0usize;
        while let Some(after) = rest.strip_prefix("- ") {
            list_cols += 2;
            rest = after.trim_start();
        }
        return format!("{indent}{}{unit}", " ".repeat(list_cols));
    }
    if after.trim().is_empty() {
        let content: String = chars[ls..le].iter().collect();
        let content = content.trim();
        if content == "-" {
            return strip_one_indent(&indent, &unit);
        }
        if content.starts_with("- ") {
            return format!("{indent}- ");
        }
    }
    indent
}

impl ConfigScreen {
    pub fn new(services: Arc<Services>, text: &str, cfg: &Input) -> ConfigScreen {
        let mut input = Input::default();
        input.copy_config(cfg);
        input.set_autopair(false);
        input.text = norm_text(text);
        input.cursor = 0;
        input.set_hash_comments(true);
        input.enter_insert();
        if input.vim_enabled() {
            input.enter_normal();
        }
        let orig = input.text.clone();
        ConfigScreen {
            services,
            input,
            orig,
            note: None,
            discard_armed: false,
            scroll: 0,
            hscroll: 0,
            follow: true,
            text_w: 60,
            view_h: 10,
            text_x: 0,
            cursor_xy: None,
            quit: false,
            discarded: false,
            cfg: None,
            status: None,
            body_rect: Rect::default(),
            tap_keyboard: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.quit
    }

    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn exit(&self) -> ConfigExit {
        ConfigExit {
            cfg: self.cfg.clone(),
            discarded: self.discarded,
            note: self.status.clone(),
        }
    }

    fn dirty(&self) -> bool {
        self.input.text != self.orig
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let theme = theme::current();
        if area.width < 12 || area.height < 5 {
            f.render_widget(
                Paragraph::new("too small").style(Style::default().fg(theme.muted)),
                area,
            );
            return;
        }
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);
        let title = vec![
            Span::styled(
                " Config",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" / config.yaml", Style::default().fg(theme.muted)),
        ];
        let (status, color) = match config::check_text(&self.input.text) {
            config::TextStatus::Valid => ("YAML valid".to_string(), theme.success),
            config::TextStatus::KeybindConflict { summary, .. } => (summary, theme.error),
            config::TextStatus::Invalid { summary, .. } => (summary, theme.error),
        };
        let mut right = String::new();
        if self.dirty() {
            right.push_str("unsaved \u{b7} ");
        }
        right.push_str(&format!("{status} "));
        render_status_line(
            f,
            chunks[0],
            title,
            Some(Span::styled(
                right,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )),
        );

        let body = chunks[2];
        let inner = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        self.body_rect = inner;
        let live = self.input.command_live();
        let view = live
            .as_ref()
            .and_then(|l| l.text.clone())
            .unwrap_or_else(|| self.input.text.clone());
        let line_count = view.split('\n').count().max(1);
        let gutter = {
            let g = line_count.to_string().len().max(2) + 1;
            if inner.width as usize >= g + 12 {
                g
            } else {
                0
            }
        };
        let visible_w = (inner.width as usize).saturating_sub(gutter).max(1);
        // `editor.wrap: false`: one row per line, sliced at `hscroll`; the
        // stored layout width is then the full logical width (motions and
        // clicks use it, plus `hscroll` for the column).
        let nowrap = !self.input.wrap_enabled();
        let layout_w = if nowrap {
            crate::ui::max_line_cols(&view).max(visible_w)
        } else {
            visible_w
        };
        let view_h = inner.height as usize;
        self.text_w = layout_w;
        self.view_h = view_h;
        self.text_x = inner.x + gutter as u16;
        let view_chars: Vec<char> = view.chars().collect();
        let cur = if live.is_some() {
            0
        } else {
            self.input.cursor.min(view_chars.len())
        };
        let (rows, (crow, ccol), starts) = if nowrap {
            let (l, p, s, hs) = crate::ui::layout_input_nowrap(
                &view,
                cur,
                visible_w,
                self.hscroll,
                self.input.side_scroll_off(),
            );
            self.hscroll = hs;
            (l, p, s)
        } else {
            self.hscroll = 0;
            crate::ui::layout_input(&view, cur, visible_w)
        };
        let cursor_line = crate::ui::logical_line_of(&view_chars, cur);
        let total = rows.len();
        let max_scroll = total.saturating_sub(view_h);
        if self.follow && view_h > 0 {
            // `editor.scroll_off` lines of context above/below the cursor.
            let off = self.input.scroll_off().min(view_h.saturating_sub(1) / 2);
            if crow < self.scroll + off {
                self.scroll = crow.saturating_sub(off);
            } else if crow >= self.scroll + view_h - off {
                self.scroll = crow + 1 + off - view_h;
            }
        }
        self.scroll = self.scroll.min(max_scroll);
        let end = (self.scroll + view_h).min(total);
        let dim = Style::default().fg(theme.muted);
        let sel = if live.is_some() {
            None
        } else {
            self.input.selection()
        };
        let found = live.as_ref().map(|l| l.marks.clone()).unwrap_or_default();
        let replacing = live.as_ref().is_some_and(|l| l.text.is_some());
        let comments = crate::cardedit::hash_comment_ranges(&view);
        let styles = text_styles(&view_chars);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for r in self.scroll..end {
            let start = starts[r];
            let first = nowrap || start == 0 || view_chars.get(start - 1) == Some(&'\n');
            let logical = view_chars[..start].iter().filter(|c| **c == '\n').count();
            let num = if gutter > 0 {
                if first {
                    let lineno = crate::ui::line_number_display(
                        logical,
                        cursor_line,
                        self.input.relative_line_numbers(),
                    );
                    format!("{:>1$} ", lineno, gutter - 1)
                } else {
                    " ".repeat(gutter)
                }
            } else {
                String::new()
            };
            let num_style = if first {
                crate::ui::gutter_number_style(
                    logical,
                    cursor_line,
                    self.input.relative_line_numbers(),
                    theme.fg,
                    theme.muted,
                )
            } else {
                dim
            };
            let mut row_line = input_row_styled(
                &rows[r],
                start,
                &view_chars,
                &styles,
                sel,
                &found,
                replacing,
                &[],
                &comments,
            );
            row_line.spans.insert(0, Span::styled(num, num_style));
            lines.push(row_line);
        }
        f.render_widget(Paragraph::new(lines), inner);
        self.cursor_xy = if self.input.mode == Mode::Command {
            None
        } else {
            Some((
                self.text_x + ccol.min(visible_w.saturating_sub(1)) as u16,
                inner.y + (crow.saturating_sub(self.scroll)) as u16,
            ))
        };
        if self.input.mode == Mode::Command {
            let keep = (area.width as usize).saturating_sub(2);
            let shown = self.input.command_text().chars().count().min(keep);
            f.set_cursor_position((
                (area.x + 1 + shown as u16).min(area.x + area.width.saturating_sub(1)),
                chunks[4].y,
            ));
        } else if let Some((x, y)) = self.cursor_xy {
            f.set_cursor_position((x, y));
        }

        let footer = chunks[4];
        if self.input.mode == Mode::Command {
            let cs: Vec<char> = self.input.command_text().chars().collect();
            let keep = (area.width as usize).saturating_sub(2);
            let shown: String = cs[cs.len().saturating_sub(keep)..].iter().collect();
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(":", Style::default().fg(theme.info)),
                    Span::raw(shown),
                ])),
                footer,
            );
        } else if let Some((msg, err)) = &self.note {
            let color = if *err { theme.error } else { theme.success };
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                    Style::default().fg(color),
                )),
                footer,
            );
        } else {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if self.input.vim_enabled() {
                let (tag, color) = match self.input.mode {
                    Mode::Insert => (" INSERT ", theme.success),
                    Mode::Normal => (" NORMAL ", theme.special),
                    Mode::Command => (" COMMAND ", theme.info),
                    Mode::Visual => (" VISUAL ", theme.warning),
                };
                spans.push(Span::styled(
                    tag,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            let hint = if self.dirty() {
                " Ctrl+S save \u{b7} :wq save & close \u{b7} Esc cancel "
            } else {
                " Ctrl+S save \u{b7} :wq save & close \u{b7} Esc close "
            };
            spans.push(Span::styled(hint, theme.hint_style()));
            f.render_widget(Paragraph::new(Line::from(spans)), footer);
        }
    }

    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                && self.body_rect.contains(Position::new(m.column, m.row))
            {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Mouse(m) => self.on_mouse(m),
            Event::Paste(s) => {
                if self.input.mode == Mode::Command {
                    return None;
                }
                let text = s.replace("\r\n", "\n").replace('\r', "\n");
                self.input.paste_text(&text);
                self.input.clamp_normal();
                self.follow = true;
                None
            }
            _ => None,
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
                None
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll = self.scroll.saturating_add(3);
                None
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.body_rect.contains(pos) {
                    let row = self.scroll + (m.row - self.body_rect.y) as usize;
                    let col = (m.column.saturating_sub(self.text_x)) as usize + self.hscroll;
                    let idx = crate::ui::index_at(&self.input.text, self.text_w.max(1), row, col);
                    self.input.mouse_press(idx, m.column, m.row);
                    if self.input.tap_move_cursor() {
                        self.input.cursor = idx;
                        self.input.cancel_pending();
                        self.input.clamp_normal();
                    }
                    self.follow = true;
                } else {
                    // Pressing outside the text ends a released selection.
                    self.input.clear_mouse_selection();
                }
                None
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let r = self.body_rect;
                if r.width > 0 && r.height > 0 {
                    let cy = m.row.clamp(r.y, r.y + r.height - 1);
                    let row = self.scroll + (cy - r.y) as usize;
                    let col = (m.column.saturating_sub(self.text_x)) as usize + self.hscroll;
                    let idx = crate::ui::index_at(&self.input.text, self.text_w.max(1), row, col);
                    if self.input.mouse_drag(idx, m.column, m.row) {
                        self.follow = true;
                    }
                }
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.input.mouse_release();
                self.input.take_clipboard()
            }
            _ => None,
        }
    }

    async fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.quit {
            return None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        if ctrl && k.code == KeyCode::Char('s') {
            self.save(false).await;
            return None;
        }
        self.note = None;
        self.follow = true;
        let was_armed = std::mem::replace(&mut self.discard_armed, false);
        let width = self.text_w.max(1);
        let page = self.view_h.saturating_sub(1).max(1);
        let mut clip: Option<String> = None;
        let mut write = false;
        let mut quit_after = false;
        let mut close = false;
        let mode = self.input.mode;
        let tab_spaces = self.input.mode == Mode::Insert;

        if mode == Mode::Command {
            match k.code {
                KeyCode::Char('u') if ctrl => self.input.command_clear(),
                KeyCode::Char('w') if ctrl => self.input.command_delete_word(),
                KeyCode::Char(ch) if !ctrl && !alt => self.input.command_push(ch),
                KeyCode::Backspace => self.input.command_backspace(),
                KeyCode::Esc => self.input.cancel_command(),
                KeyCode::Enter => match self.input.run_command() {
                    Ok(msg) if !msg.is_empty() => self.note = Some((msg, false)),
                    Ok(_) => {}
                    Err(e) => self.note = Some((e, true)),
                },
                _ => {}
            }
            if self.input.take_write_req() {
                write = true;
            }
            if self.input.take_quit_req() {
                quit_after = true;
            }
            if let Some(force) = self.input.take_quit_only_req() {
                if force || !self.dirty() {
                    if force && self.dirty() {
                        self.discarded = true;
                    }
                    quit_after = true;
                } else {
                    self.note = Some((
                        "E37: No write since last change (add ! to override)".to_string(),
                        true,
                    ));
                }
            }
        } else if matches!(mode, Mode::Normal | Mode::Visual)
            && !ctrl
            && !alt
            && matches!(k.code, KeyCode::Char(_))
        {
            if let KeyCode::Char(ch) = k.code {
                // `o`/`O` open a line and drop into INSERT inside `Input`,
                // bypassing the Enter auto-indent: capture the new line's
                // indent first (`o`: by the Enter rule for the line below,
                // `O`: the current line's indent), then insert it once the
                // line is open.
                let open_indent = if mode == Mode::Normal && matches!(ch, 'o' | 'O') {
                    let chars: Vec<char> = self.input.text.chars().collect();
                    let cur = self.input.cursor.min(chars.len());
                    if ch == 'o' {
                        let le = chars[cur..]
                            .iter()
                            .position(|c| *c == '\n')
                            .map(|p| cur + p)
                            .unwrap_or(chars.len());
                        Some(config_enter_indent(&self.input.text, le))
                    } else {
                        let ls = chars[..cur]
                            .iter()
                            .rposition(|c| *c == '\n')
                            .map(|p| p + 1)
                            .unwrap_or(0);
                        Some(
                            chars[ls..]
                                .iter()
                                .take_while(|c| **c == ' ' || **c == '\t')
                                .collect::<String>(),
                        )
                    }
                } else {
                    None
                };
                self.input.normal_key(ch, width);
                if let Some(indent) = open_indent {
                    if self.input.mode == Mode::Insert {
                        for c in indent.chars() {
                            self.input.insert_char(c);
                        }
                    }
                }
                clip = self.input.take_clipboard();
            }
        } else if matches!(mode, Mode::Normal | Mode::Visual)
            && ctrl
            && !alt
            && matches!(k.code, KeyCode::Char('u') | KeyCode::Char('d'))
        {
            let dir = if k.code == KeyCode::Char('u') { -1 } else { 1 };
            self.input.move_rows(dir, (self.view_h / 2).max(1), width);
        } else {
            match k.code {
                KeyCode::Esc => match mode {
                    Mode::Visual => self.input.exit_visual(),
                    Mode::Insert if self.input.vim_enabled() => self.input.enter_normal(),
                    _ => {
                        self.input.cancel_pending();
                        if self.dirty() && !was_armed {
                            self.discard_armed = true;
                            self.note = Some((
                                "unsaved changes: Esc again discards, Ctrl+S saves".to_string(),
                                true,
                            ));
                        } else {
                            close = true;
                        }
                    }
                },
                KeyCode::Enter => match mode {
                    // Auto-indent like a YAML editor: after `key:` the new
                    // line indents one level (in the file's own tab/space
                    // unit), after `- item` the next item follows.
                    Mode::Insert => {
                        let indent = config_enter_indent(&self.input.text, self.input.cursor);
                        self.input.insert_char('\n');
                        for c in indent.chars() {
                            self.input.insert_char(c);
                        }
                    }
                    Mode::Normal => {
                        self.input.move_vertical(1, width);
                    }
                    _ => {}
                },
                KeyCode::Backspace => self.input.backspace(),
                KeyCode::Delete => self.input.delete(),
                KeyCode::Left if alt && !ctrl => self.input.word_left(width),
                KeyCode::Right if alt && !ctrl => self.input.word_right(width),
                KeyCode::Left => self.input.left(),
                KeyCode::Right => self.input.right(),
                KeyCode::Up => {
                    self.input.move_vertical(-1, width);
                }
                KeyCode::Down => {
                    self.input.move_vertical(1, width);
                }
                KeyCode::Home => self.input.home(),
                KeyCode::End => self.input.end(),
                KeyCode::PageUp => {
                    for _ in 0..page {
                        self.input.move_vertical(-1, width);
                    }
                }
                KeyCode::PageDown => {
                    for _ in 0..page {
                        self.input.move_vertical(1, width);
                    }
                }
                KeyCode::Tab if tab_spaces && !ctrl && !alt => {
                    // One indent level, in the file's own tab/space unit.
                    for c in config_indent_unit(&self.input.text).chars() {
                        self.input.insert_char(c);
                    }
                }
                KeyCode::Char('a') if ctrl => self.input.home(),
                KeyCode::Char('e') if ctrl => self.input.end(),
                KeyCode::Char('w') if ctrl => self.input.delete_word_back(),
                KeyCode::Char(ch) if (!ctrl && !alt) || (ctrl && alt) => self.input.type_char(ch),
                _ => {}
            }
        }
        self.input.clamp_normal();
        if write {
            self.save(close || quit_after).await;
        } else if close || quit_after {
            if close {
                self.discarded = self.dirty() && self.cfg.is_none();
                if self.discarded {
                    self.status = Some(("config: changes discarded".to_string(), false));
                }
            }
            self.quit = true;
        }
        clip
    }

    async fn save(&mut self, close: bool) {
        let text = self.input.text.clone();
        let cfg = match config::parse_text(&text) {
            Ok(c) => c,
            Err(e) => {
                let msg = match config::check_text(&text) {
                    config::TextStatus::KeybindConflict { summary, .. } => {
                        format!("not saved: {summary}")
                    }
                    _ => format!("not saved: {:#}", e),
                };
                self.note = Some((msg.clone(), true));
                self.status = Some((msg, true));
                return;
            }
        };
        if let Err(e) = config::write_text_async(&self.services, &text).await {
            let msg = format!("{:#}", e);
            self.note = Some((msg.clone(), true));
            self.status = Some((msg, true));
            return;
        }
        self.input.configure(cfg.vim().enabled, cfg.vim().keys());
        self.input.set_wrap(cfg.editor().wrap);
        self.input
            .set_relative_line_numbers(cfg.editor().relative_line_numbers);
        self.input.set_scroll_off(cfg.editor().scroll_off);
        self.input.set_side_scroll_off(cfg.editor().side_scroll_off);
        if let Some(l) = cfg.vim().leader_char() {
            self.input.set_leader(l);
        }
        self.orig = text;
        self.discard_armed = false;
        self.cfg = Some(cfg);
        let msg = "config.yaml saved and applied".to_string();
        self.note = Some((msg.clone(), false));
        self.status = Some((msg, false));
        if close {
            self.quit = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_ui_explains_embeddings_word_fallback_and_independent_connection() {
        use crate::embeddings::{ConnectionKind, EmbeddingConnection};
        let mut emb = EmbeddingConfig::default();
        emb.connections = vec![EmbeddingConnection {
            id: "c1".into(),
            name: "Lore".into(),
            kind: ConnectionKind::Api,
            url: "http://lore.test/v1".into(),
            api_key: String::new(),
            model: "embed".into(),
            model_path: String::new(),
            onnx_device: crate::embeddings::OnnxDevice::Cpu,
            runtime: crate::embeddings::OnnxRuntime::Tract,
        }];
        emb.lorebooks.connection = "c1".into();
        emb.memory.connection = "c1".into();
        let (status, info) = memory_ui(&emb, true);
        assert_eq!(status, "embeddings on ");
        assert!(info[0].contains("embeddings via Lore (Api)"), "{info:?}");

        emb.connections.push(EmbeddingConnection {
            id: "c2".into(),
            name: "MemLocal".into(),
            kind: ConnectionKind::LocalM2v,
            url: String::new(),
            api_key: String::new(),
            model: String::new(),
            model_path: "/tmp/m.m2v".into(),
            onnx_device: crate::embeddings::OnnxDevice::Cpu,
            runtime: crate::embeddings::OnnxRuntime::Tract,
        });
        emb.memory.connection = "c2".into();
        let (status, info) = memory_ui(&emb, true);
        assert_eq!(status, "embeddings on ");
        assert!(
            info[0].contains("embeddings via MemLocal (LocalM2v)"),
            "{info:?}"
        );

        emb.memory.connection = "c1".into();
        emb.connections[0].url.clear();
        let (status, info) = memory_ui(&emb, true);
        assert_eq!(status, "word matching \u{b7} embeddings incomplete ");
        assert!(info[0].contains("word matching fallback"), "{info:?}");

        emb.memory.enabled = false;
        let (status, info) = memory_ui(&emb, true);
        assert_eq!(status, "word matching ");
        assert!(info[0].contains("embeddings are off"), "{info:?}");

        emb.lorebooks.enabled = true;
        emb.connections[0].url = "http://lore.test/v1".into();
        emb.memory.enabled = true;
        let (status, info) = memory_ui(&emb, false);
        assert_eq!(status, "embeddings on \u{b7} memory off ");
        assert!(info[0].contains("Memory is off"), "{info:?}");
        assert!(info[1].contains("turn Memory on"), "{info:?}");
    }

    #[tokio::test]
    async fn summarize_prompt_is_a_plain_editor_with_line_numbers() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-summarize-prompt-test-{}",
            uuid::Uuid::new_v4()
        ));
        let services = Arc::new(Services::new().expect("services"));
        services.set_root(crate::config::StorageRoot::for_root(dir.clone()));
        let mut screen = SummarizePromptScreen::new(services.clone(), &Input::default());

        // Opens straight on the built-in prompt text (nothing saved yet)…
        assert_eq!(screen.input.text, crate::summary::DEFAULT_PROMPT);
        // …drawn with a line-number gutter at the left: " 1 You are…".
        let backend = ratatui::backend::TestBackend::new(100, 24);
        let mut term = ratatui::Terminal::new(backend).expect("terminal");
        term.draw(|f| screen.draw(f)).expect("draw");
        let buf = term.backend().buffer().clone();
        assert_eq!(screen.text_x, 4, "text starts right of the gutter");
        assert_eq!(buf[(2, 2)].symbol(), "1");
        assert_eq!(buf[(4, 2)].symbol(), "Y");
        let first_row: String = (0..60).map(|x| buf[(x, 2)].symbol()).collect();
        assert!(
            first_row.contains("1 You are the archivist"),
            "{first_row:?} should carry its line number"
        );

        // Ctrl+S writes the edited text to summarize-prompt.yaml.
        screen.input.text = "Custom prompt".to_string();
        screen
            .on_event(Event::Key(KeyEvent::new(
                KeyCode::Char('s'),
                KeyModifiers::CONTROL,
            )))
            .await;
        let yaml = std::fs::read_to_string(dir.join("summarize-prompt.yaml")).expect("saved yaml");
        assert!(yaml.contains("Custom prompt"), "{yaml}");
        assert_eq!(
            config::load_summarize_prompt_in(&services.root()),
            "Custom prompt"
        );
        assert!(!screen.dirty());

        // `:default` puts the built-in prompt back.
        screen.input.text = "mine".to_string();
        for code in [KeyCode::Char(':'), KeyCode::Char('d')] {
            screen
                .on_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
                .await;
        }
        for c in "efault".chars() {
            screen
                .on_event(Event::Key(KeyEvent::new(
                    KeyCode::Char(c),
                    KeyModifiers::NONE,
                )))
                .await;
        }
        screen
            .on_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await;
        assert_eq!(screen.input.text, crate::summary::DEFAULT_PROMPT);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standalone_editors_slice_when_wrap_is_off_and_count_relatively() {
        let services = Arc::new(Services::new().expect("services"));
        let mut cfg = Input::default();
        cfg.set_wrap(false);
        cfg.set_relative_line_numbers(true);

        // /config with the cursor on its second line: 1, 2, 1.
        let mut screen = ConfigScreen::new(services.clone(), "a: 1\nb: 2\nc: 3", &cfg);
        screen.input.cursor = 6;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| screen.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        for (word, no) in [("a: 1", "1"), ("b: 2", "2"), ("c: 3", "1")] {
            let row = rows.iter().find(|r| r.contains(word)).expect("row");
            let at = row[..row.find(word).unwrap()].chars().count();
            let prefix: String = row.chars().take(at).collect();
            assert!(
                prefix.split_whitespace().last() == Some(no),
                "{word:?} numbered {no}: {row:?}"
            );
        }
        // Relative mode: the cursor line's number in normal fg, the
        // distance numbers muted.
        let theme = theme::current();
        for (word, fg) in [("b: 2", theme.fg), ("a: 1", theme.muted)] {
            let y = rows.iter().position(|r| r.contains(word)).unwrap() as u16;
            let row = &rows[y as usize];
            let at = row[..row.find(word).unwrap()].chars().count() as u16;
            assert_eq!(buf[(at - 2, y)].fg, fg, "{word:?} number colour");
        }

        // merged: summarize_prompt_slices_to_the_cursor_without_wrap

        services.set_root(crate::config::StorageRoot::for_root(
            std::env::temp_dir().join(format!("tarpi-summ-editor-test-{}", uuid::Uuid::new_v4())),
        ));
        let mut screen = SummarizePromptScreen::new(services, &cfg);
        let long = "0123456789".repeat(10);
        screen.input.text = format!("{long}\nsecond");
        screen.input.cursor = 100;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
        term.draw(|f| screen.draw(f)).unwrap();
        assert!(
            screen.hscroll > 0,
            "cursor at col 100 scrolls: {}",
            screen.hscroll
        );
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        assert!(
            rows.iter().any(|r| r.contains(&long[screen.hscroll..])),
            "prompt sliced at hscroll {}: {rows:?}",
            screen.hscroll
        );
    }

    #[tokio::test]
    async fn config_enter_auto_indents_like_yaml() {
        let services = Arc::new(Services::new().expect("services"));
        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        let enter = async |screen: &mut ConfigScreen| {
            screen
                .on_event(Event::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                )))
                .await;
            screen.input.text.clone()
        };
        let new_screen = |text: &str| {
            let mut s = ConfigScreen::new(services.clone(), text, &cfg);
            s.input.cursor = s.input.text.chars().count();
            s
        };

        // After `key:` at the top level: one 2-space level in (the
        // template's unit, and the default when nothing is indented yet).
        let mut s = new_screen("editor:");
        assert_eq!(enter(&mut s).await, "editor:\n  ");
        // Nested: current indent (2) + one unit (2).
        let mut s = new_screen("editor:\n  vim:");
        assert_eq!(enter(&mut s).await, "editor:\n  vim:\n    ");
        // A plain value line keeps its indent.
        let mut s = new_screen("a:\n  b: 1");
        assert_eq!(enter(&mut s).await, "a:\n  b: 1\n  ");
        // A list item continues at the same indent with the next `-`.
        let mut s = new_screen("items:\n  - one");
        assert_eq!(enter(&mut s).await, "items:\n  - one\n  - ");
        // Enter on an empty list item dedents out of the list.
        let mut s = new_screen("items:\n  - one\n  - ");
        assert_eq!(enter(&mut s).await, "items:\n  - one\n  - \n");
        // Enter on a blank indented line dedents one level.
        let mut s = new_screen("a:\n  ");
        assert_eq!(enter(&mut s).await, "a:\n  \n");
        // A tab-indented file indents with a tab.
        let mut s = new_screen("\tkey:");
        assert_eq!(enter(&mut s).await, "\tkey:\n\t\t");
        // A 4-space file indents by 4.
        let mut s = new_screen("a:\n    b:");
        assert_eq!(enter(&mut s).await, "a:\n    b:\n        ");
        // Mapping keys inside list items indent past the key column.
        let mut s = new_screen("- key:");
        assert_eq!(enter(&mut s).await, "- key:\n    ");
        // Whitespace-only blank lines are not indentation evidence.
        let mut s = new_screen("a:\n    b: 1\n \nc:");
        assert_eq!(enter(&mut s).await, "a:\n    b: 1\n \nc:\n    ");

        // merged: normal_mode_o_and_O_open_indented_lines_too

        let vcfg = Input::default();
        let new_vim_screen = |text: &str, cursor: usize| {
            let mut s = ConfigScreen::new(services.clone(), text, &vcfg);
            s.input.cursor = cursor;
            s
        };
        let key = |c: char| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        // `o` after `key:` opens the indented line below, in INSERT.
        let mut s = new_vim_screen("editor:", 7);
        s.on_event(key('o')).await;
        assert_eq!(s.input.text, "editor:\n  ");
        assert_eq!(s.input.mode, Mode::Insert);
        // Nested `o`: current indent + one unit.
        let mut s = new_vim_screen("editor:\n  vim:", 14);
        s.on_event(key('o')).await;
        assert_eq!(s.input.text, "editor:\n  vim:\n    ");
        // `O` above a line copies that line's indent.
        let mut s = new_vim_screen("editor:\n  vim:", 10);
        s.on_event(key('O')).await;
        assert_eq!(s.input.text, "editor:\n  \n  vim:");
        assert_eq!(s.input.mode, Mode::Insert);
        // Visual `o` still swaps the selection ends (no line opened).
        let mut s = new_vim_screen("ab\ncd", 0);
        s.on_event(key('v')).await;
        s.on_event(key('l')).await;
        s.on_event(key('o')).await;
        assert_eq!(s.input.text, "ab\ncd");
        assert_eq!(s.input.mode, Mode::Visual);
        // A pending operator (`d` then `o`) opens nothing.
        let mut s = new_vim_screen("ab\ncd", 0);
        s.on_event(key('d')).await;
        s.on_event(key('o')).await;
        assert_eq!(s.input.text, "ab\ncd");
        assert_eq!(s.input.mode, Mode::Normal);

        // The /config header shows a long error summary truncated to fit
        // beside the title (instead of hiding it entirely).
        let mut s = new_screen("editor:\n  elative_line_numbers: true\n");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| s.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        let header: String = (0..buf.area.width).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(
            header.contains("unknown option"),
            "error visible in the header: {header:?}"
        );
        assert!(header.contains('\u{2026}'), "truncated: {header:?}");

        // Tab inserts one detected indent unit too.
        let mut s = new_screen("a:\n    b: 1");
        s.on_event(Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)))
            .await;
        assert_eq!(s.input.text, "a:\n    b: 1    ");
    }
    #[tokio::test]
    async fn full_screen_text_editors_signal_a_text_tap() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-text-tap-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let services = Arc::new(Services::new().expect("services"));
        services.set_root(crate::config::StorageRoot::for_root(dir.clone()));
        let click = |x, y| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };

        let mut cfg = ConfigScreen::new(
            services.clone(),
            "chars_per_token: 3.2\n",
            &Input::default(),
        );
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        term.draw(|f| cfg.draw(f)).unwrap();
        let body = cfg.body_rect;
        cfg.on_event(click(body.x + 2, body.y + 1)).await;
        assert!(cfg.take_tap_keyboard(), "config editor tap is reported");
        assert!(!cfg.take_tap_keyboard(), "reported once");
        cfg.on_event(click(0, 0)).await;
        assert!(
            !cfg.take_tap_keyboard(),
            "a tap outside the editor is ignored"
        );

        let mut sum = SummarizePromptScreen::new(services.clone(), &Input::default());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        term.draw(|f| sum.draw(f)).unwrap();
        let body = sum.body_rect;
        sum.on_event(click(body.x + 2, body.y + 1)).await;
        assert!(sum.take_tap_keyboard(), "summarize prompt tap is reported");
        sum.on_event(click(0, 0)).await;
        assert!(!sum.take_tap_keyboard());
        let _ = std::fs::remove_dir_all(&dir);
    }
    fn form_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn form_list_gg_and_g_jump_when_vim_motions_are_on_only() {
        let mut form = Form::new(
            CardModal::persona("A", "B", "text", &Input::default()),
            &Input::default(),
        );
        assert_eq!(form.sel, 0);
        form.common_key(form_key(KeyCode::Char('G')));
        assert_eq!(form.sel, 2);
        form.common_key(form_key(KeyCode::Char('g')));
        assert_eq!(form.sel, 2, "a lone g waits for gg");
        form.common_key(form_key(KeyCode::Char('g')));
        assert_eq!(form.sel, 0);

        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        let mut form = Form::new(CardModal::persona("A", "B", "text", &cfg), &cfg);
        form.common_key(form_key(KeyCode::Char('G')));
        assert_eq!(form.sel, 0);
        form.common_key(form_key(KeyCode::Char('g')));
        form.common_key(form_key(KeyCode::Char('g')));
        assert_eq!(form.sel, 0);
    }

}
