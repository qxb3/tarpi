//! The `/system` window and its form.

use super::persona;
use super::sysprompt;
use super::App;
use super::CardModal;
use super::PickItem;
use super::PickKind;
use super::Picker;
use super::SysEdit;
use super::NEW_SYSPROMPT;

impl App {
    /// Re-read the active system prompt from the services root into the
    /// snapshot before applying it, so a saved or switched prompt is used at once.
    fn refresh_sysprompt_snapshot(&mut self) {
        let persona = self.runtime.config.files().persona().clone();
        let formatting = self.runtime.config.files().formatting().clone();
        let preset_fp = self.runtime.config.files().preset_fingerprint();
        let sys = sysprompt::current_in(&self.runtime.services.root());
        self.runtime
            .config
            .files_mut()
            .install(persona, sys, formatting, preset_fp);
        self.apply_runtime();
    }

    /// `/system`: choose the system prompt, make a new one (the first row),
    /// edit one (`e`) or delete one (`d`).
    pub(super) async fn open_sysprompt_picker(&mut self) {
        let stamp = self.stamp();
        let active = sysprompt::current_in(&self.runtime.services.root()).map(|p| p.id);
        let mut items = vec![PickItem {
            key: NEW_SYSPROMPT.to_string(),
            label: "+ new system prompt".to_string(),
            detail: String::new(),
            current: false,
            deletable: false,
            editable: false,
        }];
        let list = match sysprompt::list_async(&self.runtime.services).await {
            Ok(list) => list,
            Err(e) => {
                self.set_status(format!("system prompts: {:#}", e), true);
                return;
            }
        };
        if !self.stamp_current(&stamp) {
            return;
        }
        let none_yet = list.is_empty();
        items.extend(list.into_iter().map(|p| PickItem {
            label: p.name.clone(),
            detail: persona::brief(&p.content, 80),
            current: active.as_ref() == Some(&p.id),
            deletable: true,
            editable: true,
            key: p.id,
        }));
        let mut picker = Picker::new("system prompt", items);
        if none_yet {
            picker.note = Some((
                "none yet: make one with + new, or run tarpi import-st".to_string(),
                false,
            ));
        }
        self.ui
            .windows
            .set_picker(Some((PickKind::SysPrompts, picker)));
    }

    /// Open the system prompt form for `id`, or an empty one for a new prompt.
    pub(super) async fn open_sysprompt_form(&mut self, id: Option<String>) {
        let (name, content, post_history) = match &id {
            None => (String::new(), String::new(), String::new()),
            Some(i) => match match sysprompt::list_async(&self.runtime.services).await {
                Ok(list) => list,
                Err(e) => {
                    self.set_status(format!("system prompts: {:#}", e), true);
                    return;
                }
            }
            .into_iter()
            .find(|p| p.id == *i)
            {
                Some(p) => (p.name, p.content, p.post_history),
                None => {
                    self.set_status("that system prompt no longer exists", true);
                    return;
                }
            },
        };
        self.ui.windows.set_card_modal(Some(CardModal::sysprompt(
            &name,
            &content,
            &post_history,
            &self.chat_session.input,
        )));
        self.ui.windows.set_sys_edit(Some(SysEdit { id }));
    }

    /// Ctrl+S in the system prompt form: create or update the prompt, then
    /// show the `/system` window again. On a failure the form stays open.
    pub(super) async fn save_sysprompt_form(&mut self, close: bool) {
        let (name, content, post_history) = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                (m.value("name"), m.value("content"), m.value("post_history"))
            }
            None => return,
        };
        if name.is_empty() {
            self.card_note("give the system prompt a name", true);
            return;
        }
        let existing = self.ui.windows.sys_edit().and_then(|e| e.id.clone());
        let (saved, msg) = match sysprompt::put_async(
            &self.runtime.services,
            existing.as_deref(),
            &name,
            &content,
            &post_history,
        )
        .await
        {
            Ok(p) if existing.is_some() => (p, format!("saved system prompt {}", name)),
            Ok(p) => (p, format!("created system prompt {}", name)),
            Err(e) => {
                self.card_note(format!("could not save the system prompt: {:#}", e), true);
                return;
            }
        };
        // The prompt in use may just have been edited.
        self.refresh_sysprompt_snapshot();
        if !close {
            // Stay in the form; a new prompt now exists, so later saves update it.
            self.ui.windows.set_sys_edit(Some(SysEdit {
                id: Some(saved.id.clone()),
            }));
            if let Some(m) = self.ui.windows.card_modal_mut() {
                for k in ["name", "content", "post_history"] {
                    m.mark_saved(k);
                }
            }
            self.card_note(msg.clone(), false);
            self.set_status(msg, false);
            return;
        }
        self.ui.windows.set_card_modal(None);
        self.ui.windows.set_sys_edit(None);
        self.open_sysprompt_picker().await;
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.note = Some((msg, false));
        }
    }

    /// Delete a system prompt chosen in the `/system` window; the window stays
    /// open. The one in use can't be deleted.
    pub(super) async fn sysprompt_delete(&mut self, key: &str) {
        let in_use = sysprompt::current_in(&self.runtime.services.root())
            .map(|p| p.id == key)
            .unwrap_or(false);
        let note = if in_use {
            (
                "that system prompt is in use \u{2014} switch to another one first".to_string(),
                true,
            )
        } else {
            match sysprompt::remove_async(&self.runtime.services, key).await {
                Ok(()) => {
                    if let Some((_, p)) = self.ui.windows.picker_mut() {
                        p.remove(key);
                    }
                    ("deleted the system prompt".to_string(), false)
                }
                Err(e) => (format!("could not delete the system prompt: {:#}", e), true),
            }
        };
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.note = Some(note);
        }
    }

    /// Make `id` the system prompt in use: remembered in tarpi's
    /// `system-prompt.jsonl` and used by this chat from the next message on.
    pub(super) async fn switch_sysprompt(&mut self, id: &str) {
        if sysprompt::current_in(&self.runtime.services.root())
            .map(|p| p.id == id)
            .unwrap_or(false)
        {
            return;
        }
        let p = match sysprompt::activate_async(&self.runtime.services, id).await {
            Ok(p) => p,
            Err(e) => {
                self.set_status(format!("could not switch the system prompt: {:#}", e), true);
                return;
            }
        };
        self.refresh_sysprompt_snapshot();
        self.set_status(format!("system prompt: {}", p.name), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    #[tokio::test]
    async fn switching_system_prompt_applies_it_from_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-sysprompt-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        sysprompt::put_async(&app.runtime.services, None, "One", "first", "")
            .await
            .unwrap();
        let two = sysprompt::put_async(&app.runtime.services, None, "Two", "second", "")
            .await
            .unwrap();
        app.switch_sysprompt(&two.id).await;
        assert_eq!(
            sysprompt::current_in(&root).map(|p| p.id),
            Some(two.id.clone())
        );
        assert_eq!(
            app.runtime.config.files().sysprompt().map(|p| p.id.clone()),
            Some(two.id)
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
