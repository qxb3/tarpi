//! Mouse and touch: clicks, taps on messages, the wheel and the finger-drag
//! gesture that swipes a reply.

use super::chat;
use super::ui;
use super::ActiveModal;
use super::App;
use super::Effect;
use super::MouseButton;
use super::MouseEvent;
use super::MouseEventKind;
use super::Position;
use super::WheelAction;

impl App {
    /// A stable key for the clickable element under `pos` (a button, menu
    /// row, picker row, etc.), if any. Pointer motion only redraws when this
    /// changes, so hovering empty space or moving inside the same element is
    /// free.
    fn hover_key(&self, pos: Position) -> Option<(u8, u16, u16)> {
        let button = |r: ratatui::layout::Rect| -> Option<(u8, u16, u16)> {
            (r.width > 0 && r.height > 0 && r.contains(pos)).then_some((1, r.x, r.y))
        };
        let spell_row = || -> Option<(u8, u16, u16)> {
            if self.ui.layout.spell_area.contains(pos)
                && self.ui.layout.spell_rows.iter().any(|(y, _)| *y == pos.y)
            {
                Some((4, pos.y, 0))
            } else {
                None
            }
        };
        match self.ui.windows.active_modal() {
            None => {
                if self.ui.startup_pick || self.chat_session.pending_ask.is_some() {
                    return None;
                }
                if let Some(k) = spell_row() {
                    return Some(k);
                }
                if self.ui.layout.comp_area.contains(pos) {
                    if self.ui.layout.comp_rows.iter().any(|(y, _)| *y == pos.y) {
                        return Some((2, pos.y, 0));
                    }
                    if self.ui.layout.path_rows.iter().any(|(y, _)| *y == pos.y) {
                        return Some((3, pos.y, 0));
                    }
                }
                if let Some(&(r, _)) = self
                    .ui
                    .layout
                    .attachment_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                {
                    return Some((9, r.x, r.y));
                }
                button(self.ui.layout.send_btn)
                    .or_else(|| button(self.ui.layout.card_btn))
                    .or_else(|| button(self.ui.layout.scroll_below_area))
            }
            Some(ActiveModal::ImportAsk) => self
                .ui
                .windows
                .import_ask()
                .and_then(|a| button(a.import_area).or_else(|| button(a.cancel_area))),
            Some(ActiveModal::LoreAsk) => self
                .ui
                .windows
                .lore_ask()
                .and_then(|a| button(a.yes_area).or_else(|| button(a.no_area))),
            Some(ActiveModal::GreetAsk) => self
                .ui
                .windows
                .greet_ask()
                .and_then(|a| button(a.yes_area).or_else(|| button(a.no_area))),
            Some(ActiveModal::GreetEdit) => self
                .ui
                .windows
                .greet_edit()
                .and_then(|g| button(g.save_area).or_else(|| button(g.cancel_area))),
            Some(ActiveModal::CardModal) => {
                if let Some(k) = spell_row() {
                    return Some(k);
                }
                self.ui.windows.card_modal().and_then(|m| {
                    button(m.cancel_btn)
                        .or_else(|| button(m.save_btn))
                        .or_else(|| {
                            let row = m.hits.iter().find(|h| h.y == pos.y)?;
                            let clickable = m.input.mode != crate::input::Mode::Command
                                && m.fields.get(row.field).is_some_and(|f| f.editable);
                            clickable.then_some((8, pos.y, 0))
                        })
                })
            }
            Some(ActiveModal::PosEdit) => self.ui.windows.pos_edit().and_then(|e| {
                if !e.rows_area.contains(pos) {
                    return None;
                }
                let row = (pos.y.saturating_sub(e.rows_area.y)) as usize;
                (row < e.rows().len()).then_some((7, pos.y, 0))
            }),
            Some(ActiveModal::Picker) => self.ui.windows.picker().and_then(|(_, p)| {
                if !p.rows.contains(pos) {
                    return None;
                }
                let row = (pos.y.saturating_sub(p.rows.y)) as usize;
                let idx = p.first + row;
                (row < p.rows.height as usize && idx < p.items.len()).then_some((5, pos.y, 0))
            }),
            Some(ActiveModal::ChatSearch) => self.ui.windows.search().and_then(|s| {
                if !s.rows.contains(pos) {
                    return None;
                }
                let row = (pos.y.saturating_sub(s.rows.y)) as usize;
                let idx = s.first + row;
                (row < s.rows.height as usize && idx < s.hits.len()).then_some((6, pos.y, 0))
            }),
            Some(_) => None,
        }
    }

    /// Pointer motion without a button. Updates the stored hover position and
    /// reports whether it changed which clickable element is under the pointer
    /// (only then does the screen need a new frame).
    pub(crate) fn on_hover_move(&mut self, m: MouseEvent) -> bool {
        let old = self.ui.pointer.hover().map(|(c, r)| Position::new(c, r));
        let new = Position::new(m.column, m.row);
        let changed = old.and_then(|p| self.hover_key(p)) != self.hover_key(new);
        self.ui.pointer.set_hover(Some((m.column, m.row)));
        changed
    }

    pub(super) async fn on_mouse(&mut self, m: MouseEvent) {
        // Remember where the pointer is so buttons can highlight under it.
        self.ui.pointer.set_hover(Some((m.column, m.row)));
        if let Some(modal) = self.ui.windows.active_modal() {
            self.on_modal_mouse(modal, m).await;
            return;
        }
        if self.chat_session.pending_ask.is_some() {
            self.on_ask_mouse(m).await;
            return;
        }
        match m.kind {
            // The wheel scrolls whatever is under the pointer: the text box
            // when it is over the box, the chat everywhere else.
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                if self
                    .ui
                    .layout
                    .input_area
                    .contains(Position::new(m.column, m.row))
                {
                    let (total, visible) = self.ui.layout.input_rows;
                    let max = total.saturating_sub(visible);
                    let base = self
                        .ui
                        .pointer
                        .input_scroll()
                        .unwrap_or(self.ui.layout.input_first_row);
                    let next = if up {
                        base.saturating_sub(3)
                    } else {
                        (base + 3).min(max)
                    };
                    self.ui.pointer.set_input_scroll(Some(next.min(max)));
                } else {
                    match self.wheel_gesture(m.column, m.row) {
                        WheelAction::Swipe(dir) => self.swipe(dir).await,
                        WheelAction::Ignore => {}
                        WheelAction::Scroll if up => {
                            self.chat_session.scroll = self.chat_session.scroll.saturating_add(3)
                        }
                        WheelAction::Scroll => {
                            self.chat_session.scroll = self.chat_session.scroll.saturating_sub(3)
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // Releasing a drag selection in the input box copies it.
                if self.chat_session.input.mouse_release().is_some() {
                    if let Some(text) = self.chat_session.input.take_clipboard() {
                        self.runtime.effects.push(Effect::CopyClipboard(text));
                    }
                }
                let Some((x0, y0)) = self.ui.pointer.take_press() else {
                    return;
                };
                let dx = m.column as i32 - x0 as i32;
                let dy = m.row as i32 - y0 as i32;
                if dx.abs() >= 6 && dx.abs() > dy.abs() * 2 {
                    // Finger / pointer moved left: next swipe; right: previous.
                    self.swipe(if dx < 0 { 1 } else { -1 }).await;
                } else if dx.abs() <= 1 && dy.abs() <= 1 {
                    self.tap_message(x0, y0).await;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.ui.pointer.clear_press();
                let pos = Position::new(m.column, m.row);
                // Clicking an attachment chip removes it from the draft.
                if let Some(&(_, idx)) = self
                    .ui
                    .layout
                    .attachment_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                {
                    if let Some(att) = self.chat_session.attachments.remove(idx) {
                        self.set_status(
                            format!("removed {} {}", att.kind_label(), att.name()),
                            false,
                        );
                    }
                    return;
                }
                // Pressing outside the input box ends its mouse selection
                // (inside the box, `mouse_press` does the same).
                if !self.ui.layout.input_text_area.contains(pos) {
                    self.chat_session.input.clear_mouse_selection();
                }
                if self.ui.spell.has_menu() && self.ui.layout.spell_area.contains(pos) {
                    // A click on a suggestion puts it in.
                    if let Some(&(_, i)) =
                        self.ui.layout.spell_rows.iter().find(|(y, _)| *y == m.row)
                    {
                        self.spell_accept(i);
                    }
                    return;
                }
                if self.ui.layout.comp_area.contains(pos) {
                    // A click on a command of the menu fills it in.
                    let clicked = self
                        .ui
                        .layout
                        .comp_rows
                        .iter()
                        .find(|(y, _)| *y == m.row)
                        .map(|(_, name)| name.clone());
                    if let Some(name) = clicked {
                        if self.accept_completion(&name) {
                            self.submit().await;
                        }
                    } else if let Some(&(_, i)) =
                        self.ui.layout.path_rows.iter().find(|(y, _)| *y == m.row)
                    {
                        // ... and a click on a path of the `/import` menu.
                        self.accept_path(i);
                    }
                    return;
                }
                if self.chat_session.scroll > 0 && self.ui.layout.scroll_below_area.contains(pos) {
                    // The "↓ n lines below" indicator: straight to the bottom.
                    self.scroll_to_bottom();
                    return;
                }
                if self.ui.layout.card_btn.contains(pos) {
                    self.commit_edit_to_card().await;
                } else if self.ui.layout.send_btn.contains(pos) {
                    // Send / Save, or Stop while a reply is streaming.
                    if self.is_generating() {
                        self.cancel_generation().await;
                    } else {
                        self.submit().await;
                    }
                } else if self.ui.layout.msg_area.contains(pos) {
                    // Not a click yet: it may become a swipe. Decided on release.
                    self.ui.pointer.set_press(Some((m.column, m.row)));
                } else if self.ui.layout.input_area.width > 0
                    && self.ui.layout.input_area.height > 0
                    && self.ui.layout.input_area.contains(pos)
                {
                    // Click inside the composer (normal or editing): move the
                    // cursor there when the press lands on the text rows.
                    let inner = self.ui.layout.input_text_area;
                    if inner.width > 0 && inner.height > 0 && inner.contains(pos) {
                        // Engaging the composer goes straight back to the
                        // newest message, like typing does.
                        self.scroll_to_bottom();
                        let row = self.ui.layout.input_first_row + (m.row - inner.y) as usize;
                        let col = (m.column - inner.x) as usize;
                        let idx = ui::index_at(
                            &self.chat_session.input.text,
                            self.ui.layout.input_w,
                            row,
                            col,
                        );
                        // Remember the press point: a drag from here
                        // selects text (see the Drag arm below).
                        self.chat_session.input.mouse_press(idx, m.column, m.row);
                        if self.chat_session.tap_move_cursor {
                            self.chat_session.input.cursor = idx;
                            self.chat_session.input.cancel_pending();
                            self.chat_session.input.clamp_normal();
                        }
                    }
                    // The whole composer box is a tap target for the phone
                    // keyboard, including its border lines, not only the
                    // text rows inside it.
                    self.open_keyboard_on_tap();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                // Dragging in the input box selects its text (VISUAL mode
                // when vim is on). A press that began in the transcript
                // recorded no press point, so tap/swipe there is untouched.
                let inner = self.ui.layout.input_text_area;
                if inner.width > 0 && inner.height > 0 {
                    let cx = m.column.clamp(inner.x, inner.x + inner.width - 1);
                    let cy = m.row.clamp(inner.y, inner.y + inner.height - 1);
                    let row = self.ui.layout.input_first_row + (cy - inner.y) as usize;
                    let col = (cx - inner.x) as usize;
                    let idx = ui::index_at(
                        &self.chat_session.input.text,
                        self.ui.layout.input_w,
                        row,
                        col,
                    );
                    self.chat_session.input.mouse_drag(idx, m.column, m.row);
                }
            }
            _ => {}
        }
    }

    /// Mouse handling for the window on top (selected once by
    /// [`Windows::active_modal`]).
    async fn on_modal_mouse(&mut self, modal: ActiveModal, m: MouseEvent) {
        match modal {
            ActiveModal::CardModal => self.on_card_mouse(m).await,
            ActiveModal::ImportAsk => {
                if let Some(a) = self.ui.windows.import_ask_mut() {
                    let act = a.on_mouse(m);
                    self.import_ask_action(act);
                }
            }
            ActiveModal::LoreAsk => {
                if let Some(a) = self.ui.windows.lore_ask_mut() {
                    let act = a.on_mouse(m);
                    self.lore_ask_action(act);
                }
            }
            ActiveModal::GreetAsk => {
                if let Some(a) = self.ui.windows.greet_ask_mut() {
                    let act = a.on_mouse(m);
                    self.greet_ask_action(act).await;
                }
            }
            ActiveModal::GreetEdit => {
                let mut tap_text = false;
                if let Some(g) = self.ui.windows.greet_edit_mut() {
                    if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                        tap_text = g.click_opens_keyboard(m.column, m.row);
                    }
                    let act = g.on_mouse(m);
                    let clip = g.edit.clipboard.take();
                    self.greet_edit_action(act).await;
                    if let Some(text) = clip {
                        self.runtime.effects.push(Effect::CopyClipboard(text));
                    }
                }
                if tap_text {
                    self.open_keyboard_on_tap();
                }
            }
            ActiveModal::ImageModal => {
                if matches!(m.kind, MouseEventKind::Down(_)) {
                    self.ui.windows.set_image_modal(None);
                }
            }
            ActiveModal::PosEdit => {
                if let Some(e) = self.ui.windows.pos_edit_mut() {
                    let act = e.on_mouse(m);
                    self.pos_action(act).await;
                }
            }
            ActiveModal::Picker => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    let act = p.on_mouse(m);
                    self.picker_action(act).await;
                }
            }
            ActiveModal::ChatSearch => {
                // The wheel moves through results; a click on a result jumps
                // to that message.
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        if let Some(s) = self.ui.windows.search_mut() {
                            s.move_by(-3);
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        if let Some(s) = self.ui.windows.search_mut() {
                            s.move_by(3);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        let pos = Position::new(m.column, m.row);
                        if self
                            .ui
                            .windows
                            .search()
                            .is_some_and(|s| s.query_area.contains(pos))
                        {
                            self.open_keyboard_on_tap();
                            return;
                        }
                        let jump = self.ui.windows.search().and_then(|s| {
                            if !s.rows.contains(pos) {
                                return None;
                            }
                            let idx = s.first + (m.row - s.rows.y) as usize;
                            s.hits.get(idx).map(|h| h.message)
                        });
                        if let Some(message) = jump {
                            self.search_jump_to(message);
                        }
                    }
                    _ => {}
                }
            }
            ActiveModal::PromptView => {
                // The wheel scrolls the prompt; a click closes it.
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        if let Some(v) = self.ui.windows.prompt_view_mut() {
                            v.scroll = v.scroll.saturating_sub(3);
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        if let Some(v) = self.ui.windows.prompt_view_mut() {
                            v.scroll = v.scroll.saturating_add(3);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.ui.windows.set_prompt_view(None)
                    }
                    _ => {}
                }
            }
            ActiveModal::ShowHelp => {
                // The wheel scrolls the help; a click closes it.
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(3)
                    }
                    MouseEventKind::ScrollDown => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(3)
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        let pos = Position::new(m.column, m.row);
                        if self.ui.layout.help_query_area.contains(pos) {
                            self.open_keyboard_on_tap();
                        } else {
                            self.ui.windows.set_show_help(false);
                            self.ui.windows.help_clear();
                            self.ui.layout.help_scroll = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Swipes on a phone, the hack. Termux drops the sideways part of a finger
    /// drag but still sends a wheel event per row of vertical movement, and
    /// each one carries the finger's *current column*. A sideways swipe with a
    /// slight slant therefore shows up as wheel events whose column jumps a
    /// long way over a row or two, while a normal scroll stays in one column.
    /// Such a burst is a swipe: moving left is the next swipe, right the
    /// previous one. The burst's first event has already scrolled the chat, so
    /// that is undone, and the rest of the burst (including the fling that
    /// follows) is ignored so that one drag flips exactly one swipe.
    pub(super) fn wheel_gesture(&mut self, col: u16, row: u16) -> WheelAction {
        let swipeable = self.swipe_bar_info().is_some();
        let (action, restore_scroll) = self.ui.pointer.wheel_gesture(
            col,
            row,
            self.ui.terminal.touch(),
            self.chat_session.scroll,
            swipeable,
        );
        if let Some(scroll) = restore_scroll {
            self.chat_session.scroll = scroll;
        }
        action
    }

    /// A click or tap at (`col`, `row`) in the message area: the ‹n/m› counter
    /// on the last reply flips its swipes (left half: previous, right half:
    /// next); a thinking block collapses/expands; an inline picture opens full
    /// screen; anywhere else on a message opens it for editing.
    pub(super) async fn tap_message(&mut self, col: u16, row: u16) {
        // Clicking an inline picture opens it in the full-screen picture
        // viewer (the same window `/char-img` uses).
        let pos = Position::new(col, row);
        if let Some(hit) = self
            .ui
            .layout
            .image_hits
            .iter()
            .find(|hit| hit.rect.contains(pos))
            .cloned()
        {
            self.open_inline_image_modal(&hit.key, &hit.title);
            return;
        }
        let line =
            self.ui.layout.view_start + row.saturating_sub(self.ui.layout.msg_area.y) as usize;
        // A click on the streaming reply's thinking block folds/unfolds
        // it too (it is not in `line_map`: it lands as a message when the
        // reply finishes, carrying the flip with it).
        if let Some((s, e)) = self.ui.render.pending_range() {
            if line >= s && line < e {
                self.ui.render.flip_pending();
                return;
            }
        }
        let Some(&(idx, start, _)) = self
            .ui
            .layout
            .line_map
            .iter()
            .find(|(_, s, e)| line >= *s && line < *e)
        else {
            return;
        };
        // The layout is from the last draw; the chat may have changed since.
        if idx >= self.chat_session.chat.messages().len() {
            return;
        }
        // A click on a thinking block folds/unfolds it (in any mode).
        if self.ui.render.is_reasoning_line(idx, line) {
            self.ui.render.toggle(idx);
            return;
        }
        if line == start && idx == 0 && !chat::is_user(&self.chat_session.chat.messages()[0]) {
            // The `branch n/m` counter of a summarized chat flips the branch.
            let m = &self.chat_session.chat.messages()[0];
            if let Some((cur, total)) = chat::branch_pos(m) {
                let rel = col.saturating_sub(self.ui.layout.msg_text_x) as usize;
                let name: String = {
                    let n = chat::name(m);
                    if n.trim().is_empty() {
                        self.chat_session.character.name.clone()
                    } else {
                        n
                    }
                };
                let (from, to) = ui::branch_zone(&name, cur, total);
                if rel >= from && rel < to {
                    let mid = (from + to) / 2;
                    self.switch_branch(if rel < mid { -1 } else { 1 }).await;
                    return;
                }
            }
        }
        if line == start && idx + 1 == self.chat_session.chat.messages().len() {
            let m = &self.chat_session.chat.messages()[idx];
            if !chat::is_user(m) {
                if let Some((cur, total)) = chat::swipe_pos(m) {
                    if total > 1 {
                        let rel = col.saturating_sub(self.ui.layout.msg_text_x) as usize;
                        let branch = if idx == 0 { chat::branch_pos(m) } else { None };
                        let name: String = {
                            let n = chat::name(m);
                            if n.trim().is_empty() {
                                self.chat_session.character.name.clone()
                            } else {
                                n
                            }
                        };
                        let (from, to) = ui::swipe_zone(&name, cur, total, branch);
                        if rel >= from && rel < to {
                            let mid = (from + to) / 2;
                            self.swipe(if rel < mid { -1 } else { 1 }).await;
                            return;
                        }
                    }
                }
            }
        }
        self.begin_edit(idx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;

    fn app() -> App {
        let chat = ChatState::from_parts(
            "",
            "",
            "",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            Vec::new(),
        );
        App::for_test(serde_json::json!({}), Character::default(), chat)
    }

    #[tokio::test]
    async fn tapping_with_a_stale_line_map_does_not_panic() {
        let mut a = app();
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 40, 10);
        a.ui.layout.view_start = 0;
        // A frame from before the chat was emptied: no message 0 or 7 now.
        a.ui.layout.line_map = vec![(0, 0, 2), (7, 2, 4)];
        a.tap_message(1, 0).await;
        a.tap_message(1, 2).await;
        assert!(a.chat_session.editing.is_none());
    }

    #[tokio::test]
    async fn older_reply_has_no_swipe_counter_or_button() {
        let mut a = app();
        a.chat_session.character.name = "Al".into();
        let mut old = chat::assistant_message("Al", "old one", "m", "t", "t");
        chat::add_swipe(&mut old, "old two", "m", "t", "t");
        chat::set_swipe(&mut old, 0);
        a.chat_session.chat.push_message(old);
        a.chat_session
            .chat
            .push_message(chat::user_message("User", "next"));
        a.ui.layout.msg_area = ratatui::layout::Rect::new(0, 0, 40, 10);
        a.ui.layout.msg_text_x = 0;
        a.ui.layout.view_start = 0;
        a.ui.layout.line_map = vec![(0, 0, 2), (1, 2, 4)];
        let (from, to) = ui::swipe_zone("Al", 0, 2, None);
        a.tap_message(((from + to) / 2) as u16, 0).await;
        assert_eq!(chat::mes(&a.chat_session.chat.messages()[0]), "old one");
        assert_eq!(
            chat::swipe_pos(&a.chat_session.chat.messages()[0]),
            Some((0, 2))
        );
        assert!(
            a.chat_session.editing.is_some(),
            "clicking the old header edits the message instead of swiping it"
        );
    }
}
