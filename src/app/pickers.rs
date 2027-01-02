//! The choose-one windows: `/chars`, `/chats` and the start-up character
//! window.

use super::charstore;
use super::chat;
use super::chatstore;
use super::ui;
use super::App;
use super::Exit;
use super::KeyCode;
use super::KeyEvent;
use super::KeyModifiers;
use super::PickAction;
use super::PickItem;
use super::PickKind;
use super::Picker;
use super::NEW_CHAT;
use super::NEW_PERSONA;
use super::NEW_SYSPROMPT;
use crate::tui::{list_jump, ListJump};
use std::collections::HashMap;

/// Key of a `/chats` row: the character's avatar and the chat file name.
fn chat_key(avatar: &str, file: &str) -> String {
    format!("{}\u{0}{}", avatar, file)
}

/// The avatar and chat file of a `/chats` row key.
fn split_chat_key(key: &str) -> Option<(&str, &str)> {
    key.split_once('\u{0}')
}

impl App {
    /// Start-up: the character window over an empty screen (see `startup_pick`).
    pub async fn open_startup_picker(&mut self) {
        self.ui.startup_pick = true;
        self.open_characters_picker().await;
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.title = "choose a character".to_string();
            // Only the default character: a first start, or no card added since.
            let default_avatar = format!("{}.png", charstore::DEFAULT_STEM);
            if p.items.len() == 1 && p.items[0].key == default_avatar {
                p.footer = vec![
                    format!(
                        "First time here? Press Enter on {} to start chatting.",
                        charstore::DEFAULT_STEM
                    ),
                    "To add your own characters: enter Tarpi, then type /import <card file or chub.ai / pygmalion.chat link>."
                        .to_string(),
                ];
            }
        }
    }

    /// `/characters`: choose another character to chat with.
    pub(super) async fn open_characters_picker(&mut self) {
        let stamp = self.stamp();
        let list = match charstore::list_async(&self.runtime.services).await {
            Ok(list) => list,
            Err(e) => {
                self.set_status(format!("characters: {:#}", e), true);
                return;
            }
        };
        if !self.stamp_current(&stamp) {
            return;
        }
        let mut sorted: Vec<&crate::character::Card> = list.iter().collect();
        sorted.sort_by_key(|c| crate::char_display_name(c).to_lowercase());
        let items: Vec<PickItem> = sorted
            .into_iter()
            .map(|c| {
                let avatar = c.avatar().to_string();
                PickItem {
                    label: format!(
                        "{}{}",
                        if crate::is_fav(c) { "\u{2605} " } else { "" },
                        crate::char_display_name(c)
                    ),
                    detail: String::new(),
                    current: avatar == self.chat_session.chat.avatar() && !self.ui.startup_pick,
                    deletable: true,
                    editable: false,
                    key: avatar,
                }
            })
            .collect();
        let mut p = Picker::new("characters", items);
        p.delete_what = " and its chats".to_string();
        self.ui.windows.set_picker(Some((PickKind::Characters, p)));
    }

    /// `/chats`: open, create or delete any chat.
    pub(super) async fn open_chats_picker(&mut self) {
        let stamp = self.stamp();
        let (chats_res, cards_res) = tokio::join!(
            chatstore::list_all_async(&self.runtime.services),
            charstore::list_async(&self.runtime.services),
        );
        let mut chats = match chats_res {
            Ok(c) => c,
            Err(e) => {
                self.set_status(format!("{:#}", e), true);
                return;
            }
        };
        let characters = match cards_res {
            Ok(c) => c,
            Err(e) => {
                self.set_status(format!("characters: {:#}", e), true);
                return;
            }
        };
        if !self.stamp_current(&stamp) {
            return;
        }
        let names: HashMap<String, String> = characters
            .iter()
            .map(|c| (c.avatar().to_string(), crate::char_display_name(c)))
            .collect();
        // Only chats of characters that are still there can be opened.
        chats.retain(|c| names.contains_key(&c.avatar));
        chats.sort_by(|a, b| {
            b.info
                .last_mes
                .partial_cmp(&a.info.last_mes)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let narrow = ui::term_cols() < 60;
        let current_avatar = self.chat_session.chat.avatar();
        let current_file = self.chat_session.chat.file();
        let mut items = vec![PickItem {
            key: NEW_CHAT.to_string(),
            label: "+ new chat".to_string(),
            detail: String::new(),
            current: false,
            deletable: false,
            editable: false,
        }];
        for c in &chats {
            let id = c.info.file_id.clone();
            // The `_before-summary` copies are kept out of sight.
            if chat::is_summary_backup(&id) {
                continue;
            }
            let char_name = names
                .get(&c.avatar)
                .map(String::as_str)
                .unwrap_or(&c.avatar);
            items.push(PickItem {
                detail: format!(
                    "{} {} \u{b7} {}",
                    c.info.chat_items,
                    if narrow { "msgs" } else { "messages" },
                    crate::when(&c.info)
                ),
                current: c.avatar == current_avatar && id == current_file,
                deletable: true,
                editable: false,
                label: format!("{}/{}", char_name, id),
                key: chat_key(&c.avatar, &id),
            });
        }
        self.ui
            .windows
            .set_picker(Some((PickKind::Chats, Picker::new("chats", items))));
    }

    pub(super) async fn picker_action(&mut self, act: PickAction) {
        let Some(kind) = self.ui.windows.picker().map(|(k, _)| *k) else {
            return;
        };
        match act {
            PickAction::None => {}
            PickAction::Cancel => {
                self.ui.windows.set_picker(None);
                // Nothing is open behind the start-up window: closing it quits.
                if self.ui.startup_pick && kind == PickKind::Characters {
                    self.quit().await;
                }
            }
            PickAction::Choose(key) => {
                let current_key = chat_key(
                    self.chat_session.chat.avatar(),
                    self.chat_session.chat.file(),
                );
                let leaves = match kind {
                    PickKind::Characters => {
                        key != self.chat_session.chat.avatar() || self.ui.startup_pick
                    }
                    PickKind::Chats => key == NEW_CHAT || key != current_key,
                    _ => false,
                };
                if leaves && self.stop_blocked() {
                    // Keep the picker open when a one-shot reply can't be stopped.
                    return;
                }
                self.ui.windows.set_picker(None);
                match kind {
                    PickKind::Characters => {
                        if key != self.chat_session.chat.avatar() || self.ui.startup_pick {
                            self.leave(Exit::Character(key)).await;
                        }
                    }
                    PickKind::Personas => {
                        if key == NEW_PERSONA {
                            self.open_persona_form(None).await;
                        } else {
                            self.switch_persona(&key).await;
                        }
                    }
                    PickKind::SysPrompts => {
                        if key == NEW_SYSPROMPT {
                            self.open_sysprompt_form(None).await;
                        } else {
                            self.switch_sysprompt(&key).await;
                        }
                    }
                    PickKind::Chats => {
                        if key == NEW_CHAT {
                            self.leave(Exit::NewChat).await;
                        } else if key != current_key {
                            if let Some((avatar, file)) = split_chat_key(&key) {
                                self.leave(Exit::Chat {
                                    avatar: avatar.to_string(),
                                    file: file.to_string(),
                                })
                                .await;
                            }
                        }
                    }
                }
            }
            PickAction::Delete(key) => match kind {
                PickKind::Personas => self.persona_delete(&key).await,
                PickKind::SysPrompts => self.sysprompt_delete(&key).await,
                PickKind::Characters => self.character_delete(&key).await,
                _ => self.picker_delete(&key).await,
            },
            PickAction::Position(key) => {
                if kind == PickKind::Personas {
                    self.ui.windows.set_picker(None);
                    self.open_persona_pos(key).await;
                }
            }
            PickAction::Edit(key) => {
                if kind == PickKind::Personas {
                    self.ui.windows.set_picker(None);
                    self.open_persona_form(Some(key)).await;
                } else if kind == PickKind::SysPrompts {
                    self.ui.windows.set_picker(None);
                    self.open_sysprompt_form(Some(key)).await;
                }
            }
        }
    }

    /// Delete a character chosen in the `/chars` window (the question was
    /// asked by the window): its card and every chat it has. The window stays
    /// open, except when it is the character of this chat: then tarpi goes
    /// back to the `choose a character` window, as when the last chat of the
    /// character is deleted. Under `tarpi connect` the files go from the local
    /// copy and the sync passes the delete on (to the server and so to the
    /// other devices).
    pub(super) async fn character_delete(&mut self, avatar: &str) {
        let current = avatar == self.chat_session.chat.avatar() && !self.ui.startup_pick;
        // A reply that is being written in a one-shot chat can't be stopped,
        // and the chat can't be closed under it.
        if current && self.is_generating() && self.chat_session.chat.is_one_shot() {
            if let Some((_, p)) = self.ui.windows.picker_mut() {
                p.note = Some((
                    "one-shot chat: wait for the reply to finish first".to_string(),
                    true,
                ));
            }
            return;
        }
        let name = charstore::get_async(&self.runtime.services, avatar)
            .await
            .map(|v| crate::char_display_name(&v))
            .unwrap_or_else(|_| avatar.to_string());
        let chats = chatstore::list_async(&self.runtime.services, avatar)
            .await
            .map(|l| {
                l.iter()
                    .filter(|c| !chat::is_summary_backup(&c.file_id))
                    .count()
            })
            .unwrap_or(0);
        if current {
            // Stop first: finishing a generation would save the chat again.
            // Then back to the `choose a character` window, like deleting the
            // last chat of the character, instead of leaving tarpi.
            self.ui.windows.set_picker(None);
            self.runtime.exit_to = Some(Exit::Pick);
            self.quit().await;
        }
        let outcome = match charstore::delete_async(&self.runtime.services, avatar).await {
            Err(e) => Err(format!("could not delete {}: {:#}", name, e)),
            Ok(()) => match chatstore::delete_all_async(&self.runtime.services, avatar).await {
                Ok(()) => Ok(()),
                Err(e) => Err(format!(
                    "deleted the card of {} but not all its chats: {:#}",
                    name, e
                )),
            },
        };
        let what = match chats {
            0 => String::new(),
            1 => " and its 1 chat".to_string(),
            n => format!(" and its {} chats", n),
        };
        let card_gone = charstore::get_async(&self.runtime.services, avatar)
            .await
            .is_err();
        if card_gone {
            self.runtime
                .services
                .report(format!("deleted character {}{}", name, what));
        }
        match (outcome, current) {
            (Ok(()), true) => {
                // Nothing to show on this screen any more: the next round
                // opens the `choose a character` window (`Exit::Pick`).
                self.ui.windows.set_picker(None);
            }
            (Ok(()), false) => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    p.remove(avatar);
                    p.note = Some((format!("deleted {}{}", name, what), false));
                }
            }
            (Err(msg), _) => {
                // Not gone: stay in the chat (the card may be half deleted).
                if current && !card_gone {
                    self.runtime.should_quit = false;
                    self.runtime.exit_to = None;
                    // The picker was closed before quitting; keep the error visible.
                    self.set_status(msg, true);
                } else if current && card_gone {
                    self.ui.windows.set_picker(None);
                    self.ui.exit_note = Some(msg);
                } else if let Some((_, p)) = self.ui.windows.picker_mut() {
                    if card_gone {
                        p.remove(avatar);
                    }
                    p.note = Some((msg, true));
                }
            }
        }
    }

    /// Delete a chat file chosen in the `/chats` window; the window stays open.
    pub(super) async fn picker_delete(&mut self, key: &str) {
        let Some((avatar, file)) = split_chat_key(key) else {
            return;
        };
        let avatar = avatar.to_string();
        let file = file.to_string();
        let current_avatar = self.chat_session.chat.avatar().to_string();
        let current_file = self.chat_session.chat.file().to_string();
        let is_current = avatar == current_avatar && file == current_file;
        // The open chat is the only one left for this character: delete it (and
        // its hidden `_before-summary` copies) and go back to the `choose a
        // character` window.
        let only_one_of_character = self
            .ui
            .windows
            .picker()
            .map(|(_, p)| {
                p.items
                    .iter()
                    .filter(|i| {
                        i.deletable
                            && split_chat_key(&i.key)
                                .is_some_and(|(a, _)| a == current_avatar.as_str())
                    })
                    .count()
                    == 1
            })
            .unwrap_or(false);
        if is_current && only_one_of_character {
            // A one-shot reply can't be stopped, so the chat can't be closed
            // or deleted while it is still being written.
            if self.is_generating() && self.chat_session.chat.is_one_shot() {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    p.note = Some((
                        "one-shot chat: wait for the reply to finish first".to_string(),
                        true,
                    ));
                }
                return;
            }
            // Stop first: finishing a generation would save the chat again.
            self.ui.windows.set_picker(None);
            self.runtime.exit_to = Some(Exit::Pick);
            self.quit().await;
            let mut names = vec![file.clone()];
            if let Ok(chats) = chatstore::list_async(&self.runtime.services, &avatar).await {
                let ids: Vec<String> = chats.iter().map(|c| c.file_id.clone()).collect();
                names.extend(chat::backups_of(&file, &ids));
            }
            for name in names {
                let _ = chatstore::delete_async(&self.runtime.services, &avatar, &name).await;
            }
            return;
        }
        let note = if is_current {
            (
                "this chat is open \u{2014} use /newchat to replace it".to_string(),
                true,
            )
        } else {
            match chatstore::delete_async(&self.runtime.services, &avatar, &file).await {
                Ok(()) => {
                    // Drop the deleted chat's hidden `_before-summary` copies too.
                    if let Ok(chats) = chatstore::list_async(&self.runtime.services, &avatar).await
                    {
                        let ids: Vec<String> = chats.iter().map(|c| c.file_id.clone()).collect();
                        for backup in chat::backups_of(&file, &ids) {
                            let _ =
                                chatstore::delete_async(&self.runtime.services, &avatar, &backup)
                                    .await;
                        }
                    }
                    let shown = self
                        .ui
                        .windows
                        .picker()
                        .and_then(|(_, p)| {
                            p.items
                                .iter()
                                .find(|i| i.key == key)
                                .map(|i| i.label.clone())
                        })
                        .unwrap_or_else(|| file.clone());
                    if let Some((_, p)) = self.ui.windows.picker_mut() {
                        p.remove(key);
                    }
                    (format!("deleted {}", shown), false)
                }
                Err(e) => (format!("could not delete {}: {:#}", file, e), true),
            }
        };
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.note = Some(note);
        }
    }

    /// Keys while the cursor is on a row of choices in the `/note` window:
    /// left / right (or `h` / `l`) change it, digits type a number, up / down
    /// (or `j` / `k`, Tab) move between rows, Esc cancels like in a text field.
    pub(super) async fn on_pick_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let big = if k.modifiers.contains(KeyModifiers::SHIFT) {
            10
        } else {
            1
        };
        let mut cancel = false;
        {
            let Some(c) = self.ui.windows.card_modal_mut() else {
                return;
            };
            c.note.clear();
            c.note_err = false;
            let was_armed = std::mem::replace(&mut c.discard_armed, false);
            c.follow = true;
            match list_jump(&mut c.pending_g, &k, c.input.vim_enabled()) {
                ListJump::Pending => return,
                ListJump::First | ListJump::Last => {
                    let last = matches!(k.code, KeyCode::Char('G'));
                    let target = if last {
                        c.fields.iter().rposition(|f| f.editable)
                    } else {
                        c.fields.iter().position(|f| f.editable)
                    };
                    if let Some(target) = target {
                        for _ in 0..c.fields.len() {
                            if c.focus == target {
                                break;
                            }
                            c.move_row(if target > c.focus { 1 } else { -1 });
                        }
                    }
                    return;
                }
                ListJump::None => {}
            }
            match k.code {
                KeyCode::Esc => {
                    if c.dirty() && !was_armed {
                        c.discard_armed = true;
                        c.note = "unsaved changes: Esc again discards, Ctrl+S saves".to_string();
                        c.note_err = true;
                    } else {
                        cancel = true;
                    }
                }
                KeyCode::Left => c.step_pick(-big),
                KeyCode::Right => c.step_pick(big),
                KeyCode::Char('h') if !ctrl && !alt => c.step_pick(-1),
                KeyCode::Char('l') if !ctrl && !alt => c.step_pick(1),
                KeyCode::Char('H') if !ctrl && !alt => c.step_pick(-10),
                KeyCode::Char('L') if !ctrl && !alt => c.step_pick(10),
                KeyCode::PageUp => c.step_pick(-10),
                KeyCode::PageDown => c.step_pick(10),
                KeyCode::Up | KeyCode::BackTab => c.move_row(-1),
                KeyCode::Down | KeyCode::Tab | KeyCode::Enter => c.move_row(1),
                KeyCode::Char('k') if !ctrl && !alt => c.move_row(-1),
                KeyCode::Char('j') if !ctrl && !alt => c.move_row(1),
                KeyCode::Char(ch) if ch.is_ascii_digit() && !ctrl && !alt => c.pick_digit(ch),
                KeyCode::Backspace => c.pick_backspace(),
                _ => {}
            }
            c.sync();
        }
        if cancel {
            self.cancel_card_modal().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::{self, ChatState};
    use serde_json::json;

    fn chat_app(dir: &std::path::Path) -> App {
        let state = ChatState::from_parts(
            "Al.png",
            "Al",
            "Al01",
            chat::ChatMetadata::from(json!({})),
            vec![chat::greeting_message("Al", &["Hello.".into()])],
        );
        let app = App::for_test(
            json!({}),
            Character {
                name: "Al".into(),
                avatar: "Al.png".into(),
                ..Character::default()
            },
            state,
        );
        app.runtime
            .services
            .set_root(crate::config::StorageRoot::for_root(dir.to_path_buf()));
        app
    }

    fn chat_item(avatar: &str, file: &str, current: bool) -> PickItem {
        PickItem {
            key: chat_key(avatar, file),
            label: format!("{}/{}", avatar, file),
            detail: String::new(),
            current,
            deletable: true,
            editable: false,
        }
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-picker-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn deleting_the_only_chat_is_blocked_during_one_shot_generation() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-picker-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = chat_app(&dir);
        let path = crate::chatstore::path_for_in(&root, "Al.png", "Al01").unwrap();
        crate::chatstore::save_async(
            &app.runtime.services,
            "Al.png",
            "Al01",
            &app.chat_session.chat.lines(),
        )
        .await
        .unwrap();
        app.chat_session.chat.set_one_shot();
        app.runtime
            .jobs
            .set_pending(super::super::Pending::streamed("partial reply"));
        app.ui.windows.set_picker(Some((
            PickKind::Chats,
            Picker::new("chats", vec![chat_item("Al.png", "Al01", true)]),
        )));

        app.picker_delete(&chat_key("Al.png", "Al01")).await;

        assert!(path.exists(), "the chat file must not be deleted");
        assert!(app.ui.windows.picker().is_some(), "the picker stays open");
        assert!(app
            .ui
            .windows
            .picker()
            .unwrap()
            .1
            .note
            .as_ref()
            .is_some_and(|(msg, err)| *err && msg.contains("one-shot")));
        assert!(!app.runtime.should_quit);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn deleting_a_chat_removes_its_summary_backups_too() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-picker-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = chat_app(&dir);
        let lines = app.chat_session.chat.lines();
        for name in [
            "Al01",
            "Al01_before-summary",
            "Al01_before-summary2",
            "Al02",
        ] {
            crate::chatstore::save_async(&app.runtime.services, "Al.png", name, &lines)
                .await
                .unwrap();
        }
        app.chat_session.chat = ChatState::from_parts(
            "Al.png",
            "Al",
            "Al02",
            chat::ChatMetadata::from(json!({})),
            vec![chat::greeting_message("Al", &["Hello.".into()])],
        );
        app.ui.windows.set_picker(Some((
            PickKind::Chats,
            Picker::new(
                "chats",
                vec![
                    chat_item("Al.png", "Al01", false),
                    chat_item("Al.png", "Al02", true),
                ],
            ),
        )));

        app.picker_delete(&chat_key("Al.png", "Al01")).await;

        let exists = |name: &str| {
            crate::chatstore::path_for_in(&root, "Al.png", name)
                .unwrap()
                .exists()
        };
        assert!(!exists("Al01"), "the chosen chat is deleted");
        assert!(
            !exists("Al01_before-summary") && !exists("Al01_before-summary2"),
            "its hidden summary backups are deleted too"
        );
        assert!(exists("Al02"), "other chats are left alone");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn deleting_another_characters_chat_uses_its_own_folder() {
        let dir = temp_dir();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = chat_app(&dir);
        let al_lines = app.chat_session.chat.lines();
        let bo_state = ChatState::from_parts(
            "Bo.png",
            "Bo",
            "Bo01",
            chat::ChatMetadata::from(json!({})),
            vec![chat::greeting_message("Bo", &["Hi.".into()])],
        );
        let bo_lines = bo_state.lines();
        for (avatar, name, lines) in [
            ("Al.png", "Al01", &al_lines),
            ("Al.png", "Al02", &al_lines),
            ("Bo.png", "Bo01", &bo_lines),
            ("Bo.png", "Bo01_before-summary", &bo_lines),
        ] {
            crate::chatstore::save_async(&app.runtime.services, avatar, name, lines)
                .await
                .unwrap();
        }
        app.ui.windows.set_picker(Some((
            PickKind::Chats,
            Picker::new(
                "chats",
                vec![
                    chat_item("Bo.png", "Bo01", false),
                    chat_item("Al.png", "Al02", false),
                    chat_item("Al.png", "Al01", true),
                ],
            ),
        )));

        app.picker_delete(&chat_key("Bo.png", "Bo01")).await;

        let exists = |avatar: &str, name: &str| {
            crate::chatstore::path_for_in(&root, avatar, name)
                .unwrap()
                .exists()
        };
        assert!(!exists("Bo.png", "Bo01"), "Bo's chat is deleted");
        assert!(
            !exists("Bo.png", "Bo01_before-summary"),
            "Bo's summary backup is deleted too"
        );
        assert!(exists("Al.png", "Al02"), "Al's chats are left alone");
        assert!(exists("Al.png", "Al01"), "the open chat is left alone");
        let (_, picker) = app.ui.windows.picker().unwrap();
        assert!(picker
            .items
            .iter()
            .all(|i| i.key != chat_key("Bo.png", "Bo01")));
        assert!(!app.runtime.should_quit);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn chats_picker_lists_all_characters_chats() {
        let dir = temp_dir();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = chat_app(&dir);
        for (stem, name) in [("Al", "Al"), ("Bo", "Bo")] {
            let card = json!({
                "spec": "chara_card_v2",
                "spec_version": "2.0",
                "name": name,
                "data": { "name": name, "description": "A character." }
            });
            crate::charstore::save_in(
                &root,
                &serde_json::to_vec(&card).unwrap(),
                &format!("{}.json", stem),
                Some(stem),
                false,
            )
            .unwrap();
        }
        let lines = app.chat_session.chat.lines();
        for (avatar, name) in [("Al.png", "Al01"), ("Al.png", "Al02"), ("Bo.png", "Bo01")] {
            crate::chatstore::save_async(&app.runtime.services, avatar, name, &lines)
                .await
                .unwrap();
        }
        let al01_key = chat_key("Al.png", "Al01");
        let al02_key = chat_key("Al.png", "Al02");
        let bo01_key = chat_key("Bo.png", "Bo01");

        app.open_chats_picker().await;

        let (kind, picker) = app.ui.windows.picker().unwrap();
        assert_eq!(*kind, PickKind::Chats);
        assert_eq!(picker.title, "chats");
        let keys: Vec<&str> = picker.items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys[0], NEW_CHAT);
        assert!(keys.contains(&al01_key.as_str()));
        assert!(keys.contains(&al02_key.as_str()));
        assert!(keys.contains(&bo01_key.as_str()));
        let current: Vec<&str> = picker
            .items
            .iter()
            .filter(|i| i.current)
            .map(|i| i.key.as_str())
            .collect();
        assert_eq!(current, vec![al01_key.as_str()]);
        let bo = picker.items.iter().find(|i| i.key == bo01_key).unwrap();
        assert_eq!(bo.label, "Bo/Bo01");
        let _ = std::fs::remove_dir_all(dir);
    }
}
