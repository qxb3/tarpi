//! The chat screen's open windows and pending questions.
//!
//! Every modal (`/char`, `/note`, `/config`, `/prompt`, `/presets`, the
//! pickers and the yes/no asks) used to be its own loose `Option` field on
//! `App`, so the twenty sibling modules could open, replace or forget any of
//! them at will. They live in `Windows` now, behind named accessors; the
//! "which window is on top" checks (`other_window_open`) and the ask queues
//! have one place to change.

use super::*;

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

    /// Any window except the one named is open. Used to defer the pending
    /// import/lorebook asks until nothing else is in the way.
    pub fn any_open(&self) -> bool {
        self.card_modal.is_some()
            || self.image_modal.is_some()
            || self.import_ask.is_some()
            || self.picker.is_some()
            || self.pos_edit.is_some()
            || self.preset_screen.is_some()
            || self.prompt_view.is_some()
            || self.lore_ask.is_some()
            || self.greet_ask.is_some()
            || self.greet_edit.is_some()
            || self.show_help
    }
}
