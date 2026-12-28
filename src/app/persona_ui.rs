//! The `/persona` window, its position window and its form.

use super::persona;
use super::App;
use super::CardModal;
use super::PersonaEdit;
use super::PickItem;
use super::PickKind;
use super::Picker;
use super::PosAction;
use super::PosEdit;
use super::NEW_PERSONA;

/// Change where persona `id` is injected, in the root the services own.
fn set_injection_in(
    root: &crate::config::StorageRoot,
    id: &str,
    position: i64,
    depth: i64,
    role: i64,
) -> anyhow::Result<persona::Persona> {
    let dir = root
        .persona_dir()
        .ok_or_else(|| anyhow::anyhow!("no config directory on this system"))?;
    let mut p = persona::list_in(root)
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| anyhow::anyhow!("no persona '{}'", id))?;
    p.position = position;
    p.depth = depth.clamp(0, 999);
    p.role = role.clamp(0, 2);
    let store =
        crate::store::Store::<persona::Persona>::new(dir, "yaml", crate::store::IdRule::Strict);
    store.save(&p)?;
    Ok(p)
}

impl App {
    /// Re-read the active persona from the services root into the snapshot
    /// before applying it, so a saved or switched persona is used at once.
    fn refresh_persona_snapshot(&mut self) {
        let sys = self.runtime.config.files().sysprompt().cloned();
        let formatting = self.runtime.config.files().formatting().clone();
        let preset_fp = self.runtime.config.files().preset_fingerprint();
        let persona = persona::current_in(&self.runtime.services.root());
        self.runtime
            .config
            .files_mut()
            .install(persona, sys, formatting, preset_fp);
        self.apply_runtime();
    }

    /// `/persona`: choose who you are in this chat, make a new persona (the
    /// first row), edit one (`e`) or delete one (`d`).
    pub(super) async fn open_persona_picker(&mut self) {
        let stamp = self.stamp();
        let active = persona::current_in(&self.runtime.services.root()).id;
        let mut items = vec![PickItem {
            key: NEW_PERSONA.to_string(),
            label: "+ new persona".to_string(),
            detail: String::new(),
            current: false,
            deletable: false,
            editable: false,
        }];
        let list = match persona::list_async(&self.runtime.services).await {
            Ok(list) => list,
            Err(e) => {
                self.set_status(format!("personas: {:#}", e), true);
                return;
            }
        };
        items.extend(list.into_iter().map(|p| PickItem {
            label: p.label(),
            detail: persona::brief(&p.description, 80),
            current: p.id == active,
            deletable: true,
            editable: true,
            key: p.id,
        }));
        if !self.stamp_current(&stamp) {
            return;
        }
        let mut picker = Picker::new("persona", items);
        picker.position_key = true;
        self.ui
            .windows
            .set_picker(Some((PickKind::Personas, picker)));
    }

    /// The `/persona` window again, with the cursor on persona `id`.
    pub(super) async fn open_persona_picker_at(&mut self, id: &str) {
        self.open_persona_picker().await;
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            if let Some(i) = p.items.iter().position(|it| it.key == id) {
                p.sel = i;
            }
        }
    }

    /// `p` in the `/persona` window: the window for where the description of
    /// persona `id` goes into the prompt.
    pub(super) async fn open_persona_pos(&mut self, id: String) {
        let list = match persona::list_async(&self.runtime.services).await {
            Ok(list) => list,
            Err(e) => {
                self.set_status(format!("personas: {:#}", e), true);
                return;
            }
        };
        match list.into_iter().find(|p| p.id == id) {
            Some(p) => {
                self.ui.windows.set_pos_edit(Some(PosEdit::new(
                    p.id.clone(),
                    p.label(),
                    p.position,
                    p.depth,
                    p.role,
                )));
            }
            None => {
                self.set_status("that persona no longer exists", true);
                self.open_persona_picker().await;
            }
        }
    }

    /// Enter / Esc in the position window: save to the persona's file (and use
    /// it from the next reply on), or leave it as it was. Either way the
    /// `/persona` window comes back. A failed save keeps the window open.
    pub(super) async fn pos_action(&mut self, act: PosAction) {
        match act {
            PosAction::None => {}
            PosAction::Cancel => {
                if let Some(e) = self.ui.windows.take_pos_edit() {
                    self.open_persona_picker_at(&e.id).await;
                }
            }
            PosAction::Save => {
                let Some(e) = self.ui.windows.pos_edit() else {
                    return;
                };
                let (id, position, depth, role) = (e.id.clone(), e.position, e.depth, e.role);
                let root = self.runtime.services.root();
                match set_injection_in(&root, &id, position, depth, role) {
                    Ok(p) => {
                        // The active persona may just have been changed.
                        self.refresh_persona_snapshot();
                        self.ui.windows.set_pos_edit(None);
                        self.open_persona_picker_at(&id).await;
                        let msg = format!(
                            "{}: {}",
                            p.name,
                            crate::posedit::position_note(p.position, p.depth, p.role)
                        );
                        if let Some((_, pk)) = self.ui.windows.picker_mut() {
                            pk.note = Some((msg, false));
                        }
                    }
                    Err(err) => {
                        if let Some(e) = self.ui.windows.pos_edit_mut() {
                            e.note = Some(format!("could not save: {:#}", err));
                        }
                    }
                }
            }
        }
    }

    /// Open the persona form for `id`, or an empty one for a new persona.
    pub(super) async fn open_persona_form(&mut self, id: Option<String>) {
        let (name, title, description) = match &id {
            None => (String::new(), String::new(), String::new()),
            Some(a) => match match persona::list_async(&self.runtime.services).await {
                Ok(list) => list,
                Err(e) => {
                    self.set_status(format!("personas: {:#}", e), true);
                    return;
                }
            }
            .into_iter()
            .find(|p| p.id == *a)
            {
                Some(p) => (p.name, p.title, p.description),
                None => {
                    self.set_status("that persona no longer exists", true);
                    return;
                }
            },
        };
        self.ui.windows.set_card_modal(Some(CardModal::persona(
            &name,
            &title,
            &description,
            &self.chat_session.input,
        )));
        self.ui
            .windows
            .set_persona_edit(Some(PersonaEdit { avatar: id }));
    }

    /// Ctrl+S in the persona form: create or update the persona, then show the
    /// persona window again. On a failure the form stays open.
    pub(super) async fn save_persona_form(&mut self, close: bool) {
        let (name, title, description) = match self.ui.windows.card_modal_mut() {
            Some(m) => {
                m.sync();
                (m.value("name"), m.value("title"), m.value("description"))
            }
            None => return,
        };
        if name.is_empty() {
            self.card_note("give the persona a name", true);
            return;
        }
        let existing = self
            .ui
            .windows
            .persona_edit()
            .and_then(|e| e.avatar.clone());
        let (saved, msg) = match persona::put_async(
            &self.runtime.services,
            existing.as_deref(),
            &name,
            &title,
            &description,
        )
        .await
        {
            Ok(p) if existing.is_some() => (p, format!("saved persona {}", name)),
            Ok(p) => (p, format!("created persona {}", name)),
            Err(e) => {
                self.card_note(format!("could not save the persona: {:#}", e), true);
                return;
            }
        };
        // The active persona may just have been edited.
        self.refresh_persona_snapshot();
        if !close {
            // Stay in the form. A new persona now exists: further saves
            // update it instead of making another one.
            self.ui.windows.set_persona_edit(Some(PersonaEdit {
                avatar: Some(saved.id.clone()),
            }));
            if let Some(m) = self.ui.windows.card_modal_mut() {
                for k in ["name", "title", "description"] {
                    m.mark_saved(k);
                }
            }
            self.card_note(msg.clone(), false);
            self.set_status(msg, false);
            return;
        }
        self.ui.windows.set_card_modal(None);
        self.ui.windows.set_persona_edit(None);
        self.open_persona_picker().await;
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.note = Some((msg, false));
        }
    }

    /// Delete a persona chosen in the `/persona` window; the window stays open.
    pub(super) async fn persona_delete(&mut self, key: &str) {
        let note = if persona::current_in(&self.runtime.services.root()).id == key {
            (
                "that persona is in use \u{2014} switch to another one first".to_string(),
                true,
            )
        } else {
            match persona::remove_async(&self.runtime.services, key).await {
                Ok(()) => {
                    if let Some((_, p)) = self.ui.windows.picker_mut() {
                        p.remove(key);
                    }
                    ("deleted the persona".to_string(), false)
                }
                Err(e) => (format!("could not delete the persona: {:#}", e), true),
            }
        };
        if let Some((_, p)) = self.ui.windows.picker_mut() {
            p.note = Some(note);
        }
    }

    /// Make `id` the active persona: remembered in tarpi's persona folder and
    /// used by this chat from the next message on.
    pub(super) async fn switch_persona(&mut self, id: &str) {
        let root = self.runtime.services.root();
        if persona::current_in(&root).id == id {
            return;
        }
        let dir = match root.persona_dir() {
            Some(dir) => dir,
            None => {
                self.set_status(
                    "could not switch the persona: no config directory on this system",
                    true,
                );
                return;
            }
        };
        let Some(p) = persona::list_in(&root).into_iter().find(|p| p.id == id) else {
            self.set_status(
                format!("could not switch the persona: no persona '{}'", id),
                true,
            );
            return;
        };
        if let Err(e) = crate::store::ActivePointer::new(dir.join("active")).write(&p.id) {
            self.set_status(format!("could not switch the persona: {:#}", e), true);
            return;
        }
        self.refresh_persona_snapshot();
        self.set_status(format!("now chatting as {}", p.label()), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    fn app_with_root(dir: &std::path::Path) -> (App, crate::config::StorageRoot) {
        let root = crate::config::StorageRoot::for_root(dir.to_path_buf());
        let app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        (app, root)
    }

    #[tokio::test]
    async fn saving_a_persona_form_uses_the_services_root_and_applies_it() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-persona-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, root) = app_with_root(&dir);
        app.ui.windows.set_card_modal(Some(CardModal::persona(
            "Al",
            "Dr",
            "desc",
            &crate::input::Input::default(),
        )));
        app.ui
            .windows
            .set_persona_edit(Some(PersonaEdit { avatar: None }));
        app.save_persona_form(true).await;
        let list = persona::list_in(&root);
        assert!(
            list.iter().any(|p| p.name == "Al"),
            "the persona was written under the services root"
        );
        assert_eq!(app.runtime.config.user_name(), "Al");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn switching_persona_uses_and_applies_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-persona-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, root) = app_with_root(&dir);
        persona::put_async(&app.runtime.services, None, "Al", "", "a")
            .await
            .unwrap();
        let bob = persona::put_async(&app.runtime.services, None, "Bob", "", "b")
            .await
            .unwrap();
        app.switch_persona(&bob.id).await;
        assert_eq!(persona::current_in(&root).id, bob.id);
        assert_eq!(app.runtime.config.user_name(), "Bob");
        let _ = std::fs::remove_dir_all(dir);
    }
}
