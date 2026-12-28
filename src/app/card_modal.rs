//! The `/char` card window and the `/char-img` picture window.

use super::charstore;
use super::App;
use super::Effect;
use super::ImageModal;
use super::KeyCode;
use super::KeyEvent;
use super::KeyModifiers;
use super::Mode;
use super::MouseButton;
use super::MouseEvent;
use super::MouseEventKind;
use super::Position;
use super::Value;

impl App {
    /// `/char-img`: show the card's picture in a square window. The
    /// read + decode run on the Parse lane; the modal opens
    /// when the stamped result lands (`UiMsg::ImageReady`).
    pub(super) async fn open_image_modal(&mut self) {
        let avatar = if self.chat_session.character.avatar.trim().is_empty() {
            self.chat_session.chat.avatar().to_string()
        } else {
            self.chat_session.character.avatar.clone()
        };
        let name = self.chat_session.character.name.clone();
        let root = self.runtime.services.root();
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No inbox (tests): decode inline as before.
            let res = match charstore::image_in(&root, &avatar) {
                Ok(bytes) => ImageModal::new(&name, &bytes),
                Err(e) => Err(e),
            };
            match res {
                Ok(m) => self.ui.windows.set_image_modal(Some(m)),
                Err(e) => self.set_status(format!("{:#}", e), true),
            }
            return;
        };
        let stamp = self.stamp();
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let _permit = services
                .lanes
                .acquire(crate::services::Lane::Parse, &services.stats)
                .await;
            let res = tokio::task::spawn_blocking(move || {
                let bytes = charstore::image_in(&root, &avatar)?;
                ImageModal::new(&name, &bytes)
            })
            .await;
            let out = match res {
                Ok(Ok(m)) => Ok(m),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(e) => Err(format!(
                    "image load {}",
                    crate::services::describe_join_failure(e)
                )),
            };
            let _ = inbox
                .send(crate::services::UiMsg::ImageReady { stamp, result: out })
                .await;
        });
    }

    /// Open a clicked chat picture in the same full-screen viewer as
    /// `/char-img`, reusing the already-decoded image from the cache.
    pub(super) fn open_inline_image_modal(&mut self, key: &str, title: &str) {
        if let Some(image) = crate::inlineimg::ready(key) {
            let title = if title.trim().is_empty() {
                "image"
            } else {
                title
            };
            self.ui
                .windows
                .set_image_modal(Some(ImageModal::from_loaded(title, image)));
        }
    }

    pub(super) async fn cancel_card_modal(&mut self) {
        let dirty = self
            .ui
            .windows
            .card_modal()
            .map(|m| m.dirty())
            .unwrap_or(false);
        self.ui.windows.set_card_modal(None);
        if self.ui.windows.take_persona_edit().is_some() {
            // Back to the persona window.
            self.open_persona_picker().await;
            if dirty {
                self.set_status("persona: changes discarded", false);
            }
            return;
        }
        if self.ui.windows.take_sys_edit().is_some() {
            // Back to the system prompt window.
            self.open_sysprompt_picker().await;
            if dirty {
                self.set_status("system prompt: changes discarded", false);
            }
            return;
        }
        if self.ui.windows.note_edit() {
            self.ui.windows.set_note_edit(false);
            if dirty {
                self.set_status("author's note: changes discarded", false);
            }
            return;
        }
        if self.ui.windows.vector_edit() {
            self.ui.windows.set_vector_edit(false);
            if dirty {
                self.set_status("vector memory: changes discarded", false);
            }
            return;
        }
        if self.ui.windows.config_edit() {
            self.ui.windows.set_config_edit(false);
            if dirty {
                self.set_status("config: changes discarded", false);
            }
            return;
        }
        if dirty {
            self.set_status("character card: changes discarded", false);
        }
    }

    /// Write every changed field of the form to the card. The form stays open
    /// (Ctrl+S, `:w`, Save) unless `close` is set (`:wq`). On a failure it
    /// stays open either way (what was already written counts as saved).
    pub(super) async fn save_card_modal(&mut self, close: bool) {
        if self.ui.windows.persona_edit().is_some() {
            self.save_persona_form(close).await;
            return;
        }
        if self.ui.windows.sys_edit().is_some() {
            self.save_sysprompt_form(close).await;
            return;
        }
        if self.ui.windows.note_edit() {
            self.save_note_form(close).await;
            return;
        }
        if self.ui.windows.vector_edit() {
            self.save_vector_form(close).await;
            return;
        }
        if self.ui.windows.config_edit() {
            self.save_config_form(close).await;
            return;
        }
        let changes = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                m.changes()
            }
            None => return,
        };
        if changes.is_empty() {
            if close {
                self.ui.windows.set_card_modal(None);
            } else {
                self.card_note("no changes to save", false);
            }
            self.set_status("character card: no changes to save", false);
            return;
        }
        let avatar = self.chat_session.character.avatar.clone();
        let total = changes.len();
        for (key, value) in changes {
            if let Err(e) =
                charstore::set_field_async(&self.runtime.services, &avatar, key, &value).await
            {
                self.card_note(format!("{:#}", e), true);
                self.set_status(format!("{:#}", e), true);
                return;
            }
            self.apply_card_field(key, &value);
            if let Some(m) = self.ui.windows.card_modal_mut() {
                m.mark_saved(key);
            }
        }
        let msg = format!(
            "saved to the character card ({} field{})",
            total,
            if total == 1 { "" } else { "s" }
        );
        if close {
            self.ui.windows.set_card_modal(None);
        } else {
            self.card_note(msg.clone(), false);
        }
        self.set_status(msg, false);
    }

    /// Keep the card held in memory in step with what was just saved.
    pub(super) fn apply_card_field(&mut self, key: &str, value: &Value) {
        let text = value.as_str().unwrap_or("").to_string();
        let ch = &mut self.chat_session.character;
        match key {
            "name" => ch.set_name(text),
            "description" => ch.set_description(text),
            "personality" => ch.set_personality(text),
            "scenario" => ch.set_scenario(text),
            "first_mes" => ch.set_first_mes(text),
            "mes_example" => ch.set_mes_example(text),
            "system_prompt" => ch.set_system_prompt(text),
            "post_history_instructions" => ch.set_post_history_instructions(text),
            "depth_prompt" => {
                let prompt = value.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
                ch.set_depth_prompt(if prompt.trim().is_empty() {
                    None
                } else {
                    Some(crate::character::DepthPrompt {
                        prompt: prompt.to_string(),
                        depth: value.get("depth").and_then(|v| v.as_u64()).unwrap_or(4) as usize,
                        role: value
                            .get("role")
                            .and_then(|v| v.as_str())
                            .unwrap_or("system")
                            .to_string(),
                    })
                });
            }
            "alternate_greetings" => {
                ch.set_alternate_greetings(
                    value
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .map(|x| x.to_string())
                                .collect::<Vec<String>>()
                        })
                        .unwrap_or_default(),
                );
            }
            _ => {}
        }
    }

    /// A one-line message inside the `/character` window.
    pub(super) fn card_note(&mut self, msg: impl Into<String>, is_error: bool) {
        if let Some(m) = self.ui.windows.card_modal_mut() {
            m.note = msg.into();
            m.note_err = is_error;
        }
    }

    /// Keys in the `/character` window. The focused field is edited with the
    /// chat box's own editor, so INSERT / NORMAL / VISUAL / `:` all work.
    pub(super) async fn on_card_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // Esc / Ctrl+C with the spelling menu open only hide the menu.
        if self.hide_menu_key(&k) {
            return;
        }
        if ctrl {
            match k.code {
                KeyCode::Char('c') => {
                    self.quit().await;
                    return;
                }
                KeyCode::Char('s') => {
                    // Saves and stays; `:wq` saves and closes.
                    self.save_card_modal(false).await;
                    return;
                }
                _ => {}
            }
        }
        // A row of choices (`/note`, `/memory`): arrows change it, nothing is typed.
        if self
            .ui
            .windows
            .card_modal()
            .is_some_and(|c| c.pick_of(c.focus).is_some())
        {
            self.on_pick_key(k).await;
            return;
        }
        // Tab opens the spelling menu on a misspelled word.
        if self.spell_key(&k) {
            return;
        }
        let half_dir = match k.code {
            KeyCode::Char('u') if ctrl && !alt => -1,
            KeyCode::Char('d') if ctrl && !alt => 1,
            _ => 0,
        };

        // Only the `/config` window: Tab types two spaces (YAML indent).
        let tab_spaces = self.ui.windows.config_edit();
        let mut cancel = false;
        let mut cmd_result: Option<Result<String, String>> = None;
        let mut write = false;
        let mut quit = false;
        let mut quit_only: Option<bool> = None;
        let mut clip: Option<String> = None;
        {
            let Some(c) = self.ui.windows.card_modal_mut() else {
                return;
            };
            c.note.clear();
            c.note_err = false;
            let was_armed = std::mem::replace(&mut c.discard_armed, false);
            c.follow = true;
            let width = c.text_w.max(1);
            let page = c.view_h.saturating_sub(1).max(1);

            if c.input.mode == Mode::Command {
                // `:` command line (`:%s/find/new/g` and friends).
                match k.code {
                    KeyCode::Char('u') if ctrl => c.input.command_clear(),
                    KeyCode::Char('w') if ctrl => c.input.command_delete_word(),
                    KeyCode::Char(ch) if !ctrl && !alt => c.input.command_push(ch),
                    KeyCode::Backspace => c.input.command_backspace(),
                    KeyCode::Esc => c.input.cancel_command(),
                    KeyCode::Enter => {
                        cmd_result = Some(c.input.run_command());
                        write = c.input.take_write_req();
                        quit = c.input.take_quit_req();
                        quit_only = c.input.take_quit_only_req();
                    }
                    _ => {}
                }
            } else if half_dir != 0 && matches!(c.input.mode, Mode::Normal | Mode::Visual) {
                // Ctrl+U / Ctrl+D: half a window up / down; reaching the
                // edge of the field moves on into the neighbouring one.
                c.half_page(half_dir);
            } else if matches!(c.input.mode, Mode::Normal | Mode::Visual)
                && !ctrl
                && !alt
                && matches!(k.code, KeyCode::Char(_))
            {
                // NORMAL / VISUAL mode: letters are vim commands. In a
                // one-line field `o`/`O` (open a line below/above) is
                // refused: it would put a line break in a name or title.
                if let KeyCode::Char(ch) = k.code {
                    let opens_line = c.input.mode == Mode::Normal
                        && c.focused_single_line()
                        && matches!(ch, 'o' | 'O');
                    if !opens_line {
                        c.normal_key(ch);
                        clip = c.input.take_clipboard();
                    }
                }
            } else {
                let mode = c.input.mode;
                match k.code {
                    KeyCode::Esc => match mode {
                        Mode::Visual => c.input.exit_visual(),
                        // Like vim: Esc leaves INSERT mode.
                        Mode::Insert if c.input.vim_enabled() => c.input.enter_normal(),
                        _ => {
                            c.input.cancel_pending();
                            if c.dirty() && !was_armed {
                                c.discard_armed = true;
                                c.note =
                                    "unsaved changes: Esc again discards, Ctrl+S saves".to_string();
                                c.note_err = true;
                            } else {
                                cancel = true;
                            }
                        }
                    },
                    KeyCode::Enter => match mode {
                        // A one-line field (a name, a title) takes no line
                        // break: Enter moves on, as in NORMAL mode.
                        Mode::Insert if c.focused_single_line() => c.down(),
                        Mode::Insert => c.input.insert_char('\n'),
                        Mode::Normal => c.down(),
                        _ => {}
                    },
                    KeyCode::Backspace => c.input.backspace(),
                    KeyCode::Delete => c.input.delete(),
                    KeyCode::Left if alt && !ctrl => c.input.word_left(width),
                    KeyCode::Right if alt && !ctrl => c.input.word_right(width),
                    KeyCode::Left => c.input.left(),
                    KeyCode::Right => c.input.right(),
                    KeyCode::Up => c.up(),
                    KeyCode::Down => c.down(),
                    KeyCode::Home => c.input.home(),
                    KeyCode::End => c.input.end(),
                    KeyCode::PageUp => {
                        for _ in 0..page {
                            c.up();
                        }
                    }
                    KeyCode::PageDown => {
                        for _ in 0..page {
                            c.down();
                        }
                    }
                    KeyCode::Tab if tab_spaces && !ctrl && !alt && mode == Mode::Insert => {
                        c.input.insert_char(' ');
                        c.input.insert_char(' ');
                    }
                    KeyCode::Char('a') if ctrl => c.input.home(),
                    KeyCode::Char('e') if ctrl => c.input.end(),
                    KeyCode::Char('w') if ctrl => c.input.delete_word_back(),
                    // INSERT mode; typing the NORMAL-mode keys (`qq`) quickly
                    // switches to NORMAL mode.
                    KeyCode::Char(ch) if (!ctrl && !alt) || (ctrl && alt) => c.input.type_char(ch),
                    _ => {}
                }
            }
            c.input.clamp_normal();
            c.sync();
        }
        if let Some(text) = clip {
            self.runtime.effects.push(Effect::CopyClipboard(text));
        }
        if cancel {
            self.cancel_card_modal().await;
            return;
        }
        if write {
            // `:w` = Ctrl+S / the Save button (stays open); `:wq` closes too.
            self.save_card_modal(quit).await;
            return;
        }
        if let Some(force) = quit_only {
            let dirty = self.ui.windows.card_modal().is_some_and(|c| c.dirty());
            if force || !dirty {
                self.cancel_card_modal().await;
            } else {
                let msg = "E37: No write since last change (add ! to override)".to_string();
                self.card_note(msg.clone(), true);
                self.set_status(msg, true);
            }
            return;
        }
        match cmd_result {
            Some(Ok(msg)) if !msg.is_empty() => {
                self.card_note(msg.clone(), false);
                self.set_status(msg, false);
            }
            Some(Err(msg)) => {
                self.card_note(msg.clone(), true);
                self.set_status(msg, true);
            }
            _ => {}
        }
    }

    pub(super) async fn on_card_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                if let Some(c) = self.ui.windows.card_modal_mut() {
                    c.follow = false;
                    c.scroll = if up {
                        c.scroll.saturating_sub(3)
                    } else {
                        c.scroll.saturating_add(3)
                    };
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.ui.spell.has_menu() {
                    // A click on a suggestion puts it in; anywhere else closes the menu.
                    if self.ui.layout.spell_area.contains(pos) {
                        if let Some(&(_, i)) =
                            self.ui.layout.spell_rows.iter().find(|(y, _)| *y == m.row)
                        {
                            self.spell_accept(i);
                        }
                        return;
                    }
                    self.ui.spell.clear_menu();
                }
                let (cancel, save) = match self.ui.windows.card_modal() {
                    Some(c) => (c.cancel_btn.contains(pos), c.save_btn.contains(pos)),
                    None => return,
                };
                if cancel {
                    self.cancel_card_modal().await;
                } else if save {
                    self.save_card_modal(false).await;
                } else {
                    let mut tap_text = false;
                    if let Some(c) = self.ui.windows.card_modal_mut() {
                        // A press anywhere in the window ends the previous
                        // selection; `click` then records a fresh press point
                        // when it lands in a text field.
                        tap_text = c.click_opens_keyboard(m.row);
                        c.input.clear_mouse_selection();
                        c.click(m.column, m.row);
                    }
                    if tap_text {
                        self.open_keyboard_on_tap();
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(c) = self.ui.windows.card_modal_mut() {
                    c.drag(m.column, m.row);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // Releasing a drag selection in a field copies it.
                let clip = match self.ui.windows.card_modal_mut() {
                    Some(c) => {
                        c.input.mouse_release();
                        c.input.take_clipboard()
                    }
                    None => None,
                };
                if let Some(text) = clip {
                    self.runtime.effects.push(Effect::CopyClipboard(text));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cardedit::CardModal;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    fn app_with_persona() -> App {
        let state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        let character = Character {
            name: "Tarpi".to_string(),
            avatar: "Tarpi.png".to_string(),
            ..Character::default()
        };
        let mut app = App::for_test(json!({}), character, state);
        app.ui.windows.set_card_modal(Some(CardModal::persona(
            "Al",
            "Dr",
            "text",
            &crate::input::Input::default(),
        )));
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn image_modal_reads_the_card_from_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-image-modal-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let chars_dir = root.characters_dir().unwrap();
        std::fs::create_dir_all(&chars_dir).unwrap();
        let mut img = image::RgbImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(chars_dir.join("Tarpi.png"), &png).unwrap();

        let state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        let mut app = App::for_test(
            json!({}),
            Character {
                name: "Tarpi".into(),
                avatar: "Tarpi.png".into(),
                ..Character::default()
            },
            state,
        );
        app.runtime.services.set_root(root);
        app.open_image_modal().await;
        assert!(app.ui.windows.image_modal().is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn single_line_card_fields_refuse_line_breaks() {
        let mut app = app_with_persona();
        // The persona form opens in INSERT on Name (a one-line field):
        // Enter there moves on to Title instead of breaking the name.
        assert_eq!(app.ui.windows.card_modal().unwrap().focus, 0);
        app.on_card_key(key(KeyCode::Enter)).await;
        let m = app.ui.windows.card_modal().unwrap();
        assert_eq!(m.fields[0].text, "Al");
        assert_eq!(m.focus, 1, "Enter in Title (also one-line) moves on too");
        app.on_card_key(key(KeyCode::Enter)).await;
        let m = app.ui.windows.card_modal().unwrap();
        assert_eq!(m.focus, 2, "and from Title on to Description");

        // Description is multi-line: Enter there still breaks the line.
        app.on_card_key(key(KeyCode::Enter)).await;
        let m = app.ui.windows.card_modal().unwrap();
        assert!(m.fields[2].text.contains('\n'), "{:?}", m.fields[2].text);

        // Back on Name (Up out of Description, through Title), then NORMAL
        // mode: `o` cannot open a line in a one-line field either.
        for _ in 0..4 {
            app.on_card_key(key(KeyCode::Up)).await;
        }
        assert_eq!(app.ui.windows.card_modal().unwrap().focus, 0);
        app.on_card_key(key(KeyCode::Esc)).await;
        assert_eq!(
            app.ui.windows.card_modal().unwrap().input.mode,
            Mode::Normal
        );
        app.on_card_key(key(KeyCode::Char('o'))).await;
        let m = app.ui.windows.card_modal().unwrap();
        assert_eq!(m.fields[0].text, "Al");
        assert_eq!(m.input.mode, Mode::Normal);
    }
}
