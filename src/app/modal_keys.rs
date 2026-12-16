//! Key routing for the top modal window (the window is chosen once by
//! `Windows::active_modal`).

use super::{ActiveModal, App, KeyCode, KeyEvent, KeyModifiers, Mode, PresetScreenKind};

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
                // The tabbed preset edit: Tab / Shift+Tab switch pages from
                // the form page too (like `/prompt`), in every mode and on
                // every row — except where Tab is spoken for: a spelling
                // menu, a `:` command line, or the block form on top. The
                // page numbers (1–4) switch here only in NORMAL mode, never
                // while typing (INSERT gets the digits as text).
                let on_form_tab = self.ui.windows.preset_block_edit().is_none()
                    && self
                        .ui.windows
                        .preset_screen()
                        .is_some_and(|s| s.kind == PresetScreenKind::Form);
                if on_form_tab && !self.ui.spell.has_menu() {
                    let command_mode = self
                        .ui.windows
                        .card_modal()
                        .map_or(true, |c| c.input.mode == Mode::Command);
                    let normal_mode = self
                        .ui.windows
                        .card_modal()
                        .is_some_and(|c| c.input.mode == Mode::Normal);
                    let go: Option<usize> = match k.code {
                        KeyCode::Tab if !command_mode => Some(1),
                        KeyCode::BackTab if !command_mode => Some(3),
                        KeyCode::Char(c @ '1'..='4') if normal_mode => {
                            Some(c as usize - '1' as usize)
                        }
                        _ => None,
                    };
                    if let Some(idx) = go {
                        if !k.modifiers.contains(KeyModifiers::CONTROL)
                            && !k.modifiers.contains(KeyModifiers::ALT)
                        {
                            // From the form page (index 0): Tab goes to the
                            // next page, BackTab wraps to the last.
                            self.switch_preset_tab(idx).await;
                            return;
                        }
                    }
                }
                self.on_card_key(k).await;
            }
            ActiveModal::PosEdit => {
                if let Some(e) = self.ui.windows.pos_edit_mut() {
                    let act = e.handle_key(k);
                    self.pos_action(act).await;
                }
            }
            ActiveModal::PresetScreen => {
                self.preset_screen_key(k).await;
            }
            ActiveModal::Picker => {
                if let Some((_, p)) = self.ui.windows.picker_mut() {
                    let act = p.handle_key(k);
                    self.picker_action(act).await;
                }
            }
            ActiveModal::PromptView => {
                self.prompt_key(k);
            }
            ActiveModal::ShowHelp => {
                // The help window scrolls; any other key closes it.
                let page = self.ui.layout.help_page.max(1);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(1)
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(1)
                    }
                    KeyCode::PageUp => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_sub(page)
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        self.ui.layout.help_scroll = self.ui.layout.help_scroll.saturating_add(page)
                    }
                    KeyCode::Home | KeyCode::Char('g') => self.ui.layout.help_scroll = 0,
                    KeyCode::End | KeyCode::Char('G') => self.ui.layout.help_scroll = usize::MAX,
                    _ => {
                        self.ui.windows.set_show_help(false);
                        self.ui.layout.help_scroll = 0;
                    }
                }
            }
        }
    }
}
