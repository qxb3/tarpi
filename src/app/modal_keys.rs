//! Key routing for the top modal window (the window is chosen once by
//! `Windows::active_modal`).

use super::{ActiveModal, App, KeyCode, KeyEvent, KeyModifiers};

impl App {
    /// Key handling for the window on top (selected once by
    /// [`Windows::active_modal`]).
    pub(super) async fn on_modal_key(&mut self, modal: ActiveModal, k: KeyEvent) {
        match modal {
            ActiveModal::ImportAsk => {
                if let Some(a) = self.ui.windows.import_ask_mut() {
                    let act = a.handle_key(k);
                    self.import_ask_action(act);
                }
            }
            ActiveModal::LoreAsk => {
                if let Some(a) = self.ui.windows.lore_ask_mut() {
                    let act = a.handle_key(k);
                    self.lore_ask_action(act);
                }
            }
            ActiveModal::GreetAsk => {
                if let Some(a) = self.ui.windows.greet_ask_mut() {
                    let act = a.handle_key(k);
                    self.greet_ask_action(act).await;
                }
            }
            ActiveModal::GreetEdit => {
                if let Some(g) = self.ui.windows.greet_edit_mut() {
                    let act = g.handle_key(k);
                    self.greet_edit_action(act).await;
                }
            }
            ActiveModal::ImageModal => {
                // Any key closes the picture.
                self.ui.windows.set_image_modal(None);
            }
            ActiveModal::CardModal => {
                self.on_card_key(k).await;
            }
            ActiveModal::PosEdit => {
                let vim = self.chat_session.input.vim_enabled();
                let act = self
                    .ui
                    .windows
                    .pos_edit_mut()
                    .map(|e| e.handle_key_vim(k, vim));
                if let Some(act) = act {
                    self.pos_action(act).await;
                }
            }
            ActiveModal::Picker => {
                let vim = self.chat_session.input.vim_enabled();
                let act = self
                    .ui
                    .windows
                    .picker_mut()
                    .map(|(_, p)| p.handle_key_vim(k, vim));
                if let Some(act) = act {
                    self.picker_action(act).await;
                }
            }
            ActiveModal::ChatSearch => {
                self.search_key(k);
            }
            ActiveModal::PromptView => {
                self.prompt_key(k);
            }
            ActiveModal::ShowHelp => {
                // Searchable reference: typing filters, arrows/wheel scroll,
                // Stop clears a search first and then closes the overlay.
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                let alt = k.modifiers.contains(KeyModifiers::ALT);
                let page = self.ui.layout.help_page.max(1);
                if self.is_key(crate::keybinds::Action::Stop, &k) {
                    if !self.ui.windows.help_query().is_empty() {
                        self.ui.windows.help_clear();
                        self.ui.layout.help_scroll = 0;
                    } else {
                        self.ui.windows.set_show_help(false);
                        self.ui.layout.help_scroll = 0;
                    }
                } else if self.is_key(crate::keybinds::Action::Help, &k)
                    || self.is_key(crate::keybinds::Action::QuitOrClear, &k)
                {
                    self.ui.windows.set_show_help(false);
                    self.ui.layout.help_scroll = 0;
                } else if self.is_key(crate::keybinds::Action::CursorUp, &k) {
                    self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(1);
                } else if self.is_key(crate::keybinds::Action::CursorDown, &k) {
                    self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(1);
                } else if self.is_key(crate::keybinds::Action::PageUp, &k) {
                    self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(page);
                } else if self.is_key(crate::keybinds::Action::PageDown, &k) {
                    self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(page);
                } else if self.is_key(crate::keybinds::Action::LineStart, &k) {
                    self.ui.layout.help_scroll = 0;
                } else if self.is_key(crate::keybinds::Action::LineEnd, &k) {
                    self.ui.layout.help_scroll = usize::MAX;
                } else if self.is_key(crate::keybinds::Action::Backspace, &k) {
                    self.ui.windows.help_backspace();
                    self.ui.layout.help_scroll = 0;
                } else if self.is_key(crate::keybinds::Action::ClearLine, &k) {
                    self.ui.windows.help_clear();
                    self.ui.layout.help_scroll = 0;
                } else if let KeyCode::Char(c) = k.code {
                    if !ctrl && !alt {
                        self.ui.windows.help_push(c);
                        self.ui.layout.help_scroll = 0;
                    }
                }
            }
        }
    }
}
