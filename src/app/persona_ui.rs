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

impl App {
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
                match persona::set_injection(&id, position, depth, role) {
                    Ok(p) => {
                        // The active persona may just have been changed.
                        self.apply_runtime();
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
        self.apply_runtime();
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
        if persona::current_in(&self.runtime.services.root()).id == id {
            return;
        }
        let p = match persona::activate(id) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(format!("could not switch the persona: {:#}", e), true);
                return;
            }
        };
        self.apply_runtime();
        self.set_status(format!("now chatting as {}", p.label()), false);
    }
}
