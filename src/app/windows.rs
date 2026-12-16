//! The chat screen's open windows and pending questions.
//!
//! Every modal (`/char`, `/note`, `/config`, `/prompt`, `/presets`, the
//! pickers and the yes/no asks) used to be its own loose `Option` field on
//! `App`, so the twenty sibling modules could open, replace or forget any of
//! them at will. They live in `Windows` now, behind named accessors; the
//! "which window is on top" checks (`other_window_open`) and the ask queues
//! have one place to change.

use super::CardModal;
use super::GreetAsk;
use super::GreetEdit;
use super::ImageModal;
use super::ImportAsk;
use super::LoreAsk;
use super::PersonaEdit;
use super::PickKind;
use super::Picker;
use super::PosEdit;
use super::PresetScreen;
use super::PromptView;
use super::SysEdit;

/// Which modal window is on top, in one priority order shared by key
/// handling, mouse routing, rendering and the deferred-ask gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    ImportAsk,
    LoreAsk,
    GreetAsk,
    GreetEdit,
    ImageModal,
    CardModal,
    PosEdit,
    PresetScreen,
    Picker,
    PromptView,
    ShowHelp,
}

/// What a paste event should do while `modal` is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteRoute {
    CardModal,
    GreetEdit,
    Swallow,
    Input,
}

impl ActiveModal {
    pub fn paste_route(self) -> PasteRoute {
        match self {
            ActiveModal::CardModal => PasteRoute::CardModal,
            ActiveModal::GreetEdit => PasteRoute::GreetEdit,
            ActiveModal::ImageModal
            | ActiveModal::PosEdit
            | ActiveModal::PromptView
            | ActiveModal::ShowHelp => PasteRoute::Input,
            ActiveModal::ImportAsk
            | ActiveModal::LoreAsk
            | ActiveModal::GreetAsk
            | ActiveModal::PresetScreen
            | ActiveModal::Picker => PasteRoute::Swallow,
        }
    }

    /// The area this window draws into: the modal area, or the whole screen
    /// for the start-up character picker.
    pub fn rect(self, modal: ratatui::layout::Rect, screen: ratatui::layout::Rect, startup_pick: bool) -> ratatui::layout::Rect {
        match self {
            ActiveModal::Picker if startup_pick => screen,
            _ => modal,
        }
    }
}

pub struct Windows {
    import_ask: Option<ImportAsk>,
    import_pending: Vec<ImportAsk>,
    picker: Option<(PickKind, Picker)>,
    pos_edit: Option<PosEdit>,
    lore_ask: Option<LoreAsk>,
    greet_ask: Option<GreetAsk>,
    greet_edit: Option<GreetEdit>,
    lore_pending: Vec<LoreAsk>,
    persona_edit: Option<PersonaEdit>,
    sys_edit: Option<SysEdit>,
    preset_screen: Option<PresetScreen>,
    preset_form_edit: Option<Option<String>>,
    preset_block_edit: Option<String>,
    note_edit: bool,
    vector_edit: bool,
    config_edit: bool,
    prompt_view: Option<PromptView>,
    card_modal: Option<CardModal>,
    image_modal: Option<ImageModal>,
    show_help: bool,
}

impl Default for Windows {
    fn default() -> Self {
        Windows {
            import_ask: None,
            import_pending: Vec::new(),
            picker: None,
            pos_edit: None,
            lore_ask: None,
            greet_ask: None,
            greet_edit: None,
            lore_pending: Vec::new(),
            persona_edit: None,
            sys_edit: None,
            preset_screen: None,
            preset_form_edit: None,
            preset_block_edit: None,
            note_edit: false,
            vector_edit: false,
            config_edit: false,
            prompt_view: None,
            card_modal: None,
            image_modal: None,
            show_help: false,
        }
    }
}

impl Windows {
    pub fn import_ask(&self) -> Option<&ImportAsk> {
        self.import_ask.as_ref()
    }
    pub fn import_ask_mut(&mut self) -> Option<&mut ImportAsk> {
        self.import_ask.as_mut()
    }
    pub fn set_import_ask(&mut self, value: Option<ImportAsk>) {
        self.import_ask = value;
    }
    pub fn take_import_ask(&mut self) -> Option<ImportAsk> {
        self.import_ask.take()
    }

    pub fn push_import_ask(&mut self, ask: ImportAsk) {
        self.import_pending.push(ask);
    }
    pub fn has_pending_import(&self) -> bool {
        !self.import_pending.is_empty()
    }
    pub fn first_pending_import(&mut self) -> Option<ImportAsk> {
        if self.import_pending.is_empty() {
            None
        } else {
            Some(self.import_pending.remove(0))
        }
    }

    pub fn picker(&self) -> Option<&(PickKind, Picker)> {
        self.picker.as_ref()
    }
    pub fn picker_mut(&mut self) -> Option<&mut (PickKind, Picker)> {
        self.picker.as_mut()
    }
    pub fn set_picker(&mut self, value: Option<(PickKind, Picker)>) {
        self.picker = value;
    }
    pub fn pos_edit(&self) -> Option<&PosEdit> {
        self.pos_edit.as_ref()
    }
    pub fn pos_edit_mut(&mut self) -> Option<&mut PosEdit> {
        self.pos_edit.as_mut()
    }
    pub fn set_pos_edit(&mut self, value: Option<PosEdit>) {
        self.pos_edit = value;
    }
    pub fn take_pos_edit(&mut self) -> Option<PosEdit> {
        self.pos_edit.take()
    }

    pub fn lore_ask(&self) -> Option<&LoreAsk> {
        self.lore_ask.as_ref()
    }
    pub fn lore_ask_mut(&mut self) -> Option<&mut LoreAsk> {
        self.lore_ask.as_mut()
    }
    pub fn set_lore_ask(&mut self, value: Option<LoreAsk>) {
        self.lore_ask = value;
    }
    pub fn take_lore_ask(&mut self) -> Option<LoreAsk> {
        self.lore_ask.take()
    }
    pub fn push_lore_ask(&mut self, ask: LoreAsk) {
        self.lore_pending.push(ask);
    }
    pub fn has_pending_lore(&self) -> bool {
        !self.lore_pending.is_empty()
    }
    pub fn first_pending_lore(&mut self) -> Option<LoreAsk> {
        if self.lore_pending.is_empty() {
            None
        } else {
            Some(self.lore_pending.remove(0))
        }
    }

    pub fn greet_ask(&self) -> Option<&GreetAsk> {
        self.greet_ask.as_ref()
    }
    pub fn greet_ask_mut(&mut self) -> Option<&mut GreetAsk> {
        self.greet_ask.as_mut()
    }
    pub fn set_greet_ask(&mut self, value: Option<GreetAsk>) {
        self.greet_ask = value;
    }
    pub fn take_greet_ask(&mut self) -> Option<GreetAsk> {
        self.greet_ask.take()
    }

    pub fn greet_edit(&self) -> Option<&GreetEdit> {
        self.greet_edit.as_ref()
    }
    pub fn greet_edit_mut(&mut self) -> Option<&mut GreetEdit> {
        self.greet_edit.as_mut()
    }
    pub fn set_greet_edit(&mut self, value: Option<GreetEdit>) {
        self.greet_edit = value;
    }
    pub fn take_greet_edit(&mut self) -> Option<GreetEdit> {
        self.greet_edit.take()
    }

    pub(super) fn persona_edit(&self) -> Option<&PersonaEdit> {
        self.persona_edit.as_ref()
    }
    pub(super) fn set_persona_edit(&mut self, value: Option<PersonaEdit>) {
        self.persona_edit = value;
    }
    pub(super) fn take_persona_edit(&mut self) -> Option<PersonaEdit> {
        self.persona_edit.take()
    }

    pub(super) fn sys_edit(&self) -> Option<&SysEdit> {
        self.sys_edit.as_ref()
    }
    pub(super) fn set_sys_edit(&mut self, value: Option<SysEdit>) {
        self.sys_edit = value;
    }
    pub(super) fn take_sys_edit(&mut self) -> Option<SysEdit> {
        self.sys_edit.take()
    }

    pub fn preset_screen(&self) -> Option<&PresetScreen> {
        self.preset_screen.as_ref()
    }
    pub fn preset_screen_mut(&mut self) -> Option<&mut PresetScreen> {
        self.preset_screen.as_mut()
    }
    pub fn set_preset_screen(&mut self, value: Option<PresetScreen>) {
        self.preset_screen = value;
    }
    pub fn take_preset_screen(&mut self) -> Option<PresetScreen> {
        self.preset_screen.take()
    }
    pub fn preset_form_edit(&self) -> Option<&Option<String>> {
        self.preset_form_edit.as_ref()
    }
    pub fn set_preset_form_edit(&mut self, value: Option<Option<String>>) {
        self.preset_form_edit = value;
    }
    pub fn take_preset_form_edit(&mut self) -> Option<Option<String>> {
        self.preset_form_edit.take()
    }
    pub fn preset_block_edit(&self) -> Option<&String> {
        self.preset_block_edit.as_ref()
    }
    pub fn set_preset_block_edit(&mut self, value: Option<String>) {
        self.preset_block_edit = value;
    }
    pub fn take_preset_block_edit(&mut self) -> Option<String> {
        self.preset_block_edit.take()
    }
    pub fn note_edit(&self) -> bool {
        self.note_edit
    }
    pub fn set_note_edit(&mut self, on: bool) {
        self.note_edit = on;
    }

    pub fn vector_edit(&self) -> bool {
        self.vector_edit
    }
    pub fn set_vector_edit(&mut self, on: bool) {
        self.vector_edit = on;
    }

    pub fn config_edit(&self) -> bool {
        self.config_edit
    }
    pub fn set_config_edit(&mut self, on: bool) {
        self.config_edit = on;
    }

    pub fn prompt_view(&self) -> Option<&PromptView> {
        self.prompt_view.as_ref()
    }
    pub fn prompt_view_mut(&mut self) -> Option<&mut PromptView> {
        self.prompt_view.as_mut()
    }
    pub fn set_prompt_view(&mut self, value: Option<PromptView>) {
        self.prompt_view = value;
    }
    pub fn card_modal(&self) -> Option<&CardModal> {
        self.card_modal.as_ref()
    }
    pub fn card_modal_mut(&mut self) -> Option<&mut CardModal> {
        self.card_modal.as_mut()
    }
    pub fn set_card_modal(&mut self, value: Option<CardModal>) {
        self.card_modal = value;
    }
    pub fn take_card_modal(&mut self) -> Option<CardModal> {
        self.card_modal.take()
    }
    pub fn image_modal(&self) -> Option<&ImageModal> {
        self.image_modal.as_ref()
    }
    pub fn image_modal_mut(&mut self) -> Option<&mut ImageModal> {
        self.image_modal.as_mut()
    }
    pub fn set_image_modal(&mut self, value: Option<ImageModal>) {
        self.image_modal = value;
    }
    pub fn show_help(&self) -> bool {
        self.show_help
    }
    pub fn set_show_help(&mut self, on: bool) {
        self.show_help = on;
    }

    /// The window on top, or `None` when the chat screen has the input.
    /// This is the single priority order: every dispatcher asks here.
    pub fn active_modal(&self) -> Option<ActiveModal> {
        if self.import_ask.is_some() {
            Some(ActiveModal::ImportAsk)
        } else if self.lore_ask.is_some() {
            Some(ActiveModal::LoreAsk)
        } else if self.greet_ask.is_some() {
            Some(ActiveModal::GreetAsk)
        } else if self.greet_edit.is_some() {
            Some(ActiveModal::GreetEdit)
        } else if self.image_modal.is_some() {
            Some(ActiveModal::ImageModal)
        } else if self.card_modal.is_some() {
            Some(ActiveModal::CardModal)
        } else if self.pos_edit.is_some() {
            Some(ActiveModal::PosEdit)
        } else if self.preset_screen.is_some() {
            Some(ActiveModal::PresetScreen)
        } else if self.picker.is_some() {
            Some(ActiveModal::Picker)
        } else if self.prompt_view.is_some() {
            Some(ActiveModal::PromptView)
        } else if self.show_help {
            Some(ActiveModal::ShowHelp)
        } else {
            None
        }
    }

    /// Any window open? Derived from [`Windows::active_modal`], used to defer
    /// the pending import/lorebook asks until nothing else is in the way.
    pub fn any_open(&self) -> bool {
        self.active_modal().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::PresetScreenKind;
    use crate::character::Character;
    use crate::input::Input;

    fn prompt_view() -> PromptView {
        PromptView {
            texts: [String::new(), String::new()],
            tab: 0,
            title: String::new(),
            scroll: 0,
            page: 10,
            wrapped: Vec::new(),
            wrapped_w: 0,
        }
    }

    fn picker() -> (PickKind, Picker) {
        (
            PickKind::Chats,
            Picker::new("chats", Vec::new()),
        )
    }

    #[test]
    fn active_modal_follows_one_priority_order() {
        let mut w = Windows::default();
        assert_eq!(w.active_modal(), None);
        assert!(!w.any_open());

        w.set_show_help(true);
        assert_eq!(w.active_modal(), Some(ActiveModal::ShowHelp));
        w.set_prompt_view(Some(prompt_view()));
        assert_eq!(
            w.active_modal(),
            Some(ActiveModal::PromptView),
            "the prompt window sits above help"
        );
        w.set_picker(Some(picker()));
        assert_eq!(
            w.active_modal(),
            Some(ActiveModal::Picker),
            "a picker sits above the prompt window"
        );
        w.set_preset_screen(Some(PresetScreen::new(PresetScreenKind::Lint)));
        assert_eq!(
            w.active_modal(),
            Some(ActiveModal::PresetScreen),
            "the preset screen sits above a picker"
        );
        w.set_pos_edit(Some(PosEdit::new(
            "p".into(),
            "P".into(),
            0,
            2,
            0,
        )));
        assert_eq!(w.active_modal(), Some(ActiveModal::PosEdit));
        let mut input = Input::default();
        input.insert_str("x");
        w.set_card_modal(Some(CardModal::new(&Character::default(), &input)));
        assert_eq!(
            w.active_modal(),
            Some(ActiveModal::CardModal),
            "the form card on top of the preset screen wins mouse and keys"
        );
        w.set_greet_ask(Some(GreetAsk::new("first message".into())));
        assert_eq!(
            w.active_modal(),
            Some(ActiveModal::GreetAsk),
            "a question dialog is above the card modal"
        );
        assert!(w.any_open(), "any_open is derived from the active stack");
    }

    #[test]
    fn paste_route_follows_the_active_modal() {
        assert_eq!(ActiveModal::CardModal.paste_route(), PasteRoute::CardModal);
        assert_eq!(ActiveModal::GreetEdit.paste_route(), PasteRoute::GreetEdit);
        assert_eq!(ActiveModal::Picker.paste_route(), PasteRoute::Swallow);
        assert_eq!(ActiveModal::PromptView.paste_route(), PasteRoute::Input);
        let mut w = Windows::default();
        w.set_show_help(true);
        w.set_prompt_view(Some(prompt_view()));
        let modal = w.active_modal().unwrap();
        assert_eq!(modal.paste_route(), PasteRoute::Input);
    }
}
