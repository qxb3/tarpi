//! Spell checking of the input box and its suggestion menu.

use super::App;
use super::DefaultHasher;
use super::KeyEvent;
use super::Mode;
use super::SpellMenu;
use crate::keybinds::Action;
use std::hash::{Hash, Hasher};

impl App {
    /// Misspelled words (char ranges) of `text`, the text of the input box.
    /// Empty when spell checking is off. The word the cursor is in is left
    /// alone while typing (INSERT mode), since it is not finished yet.
    pub fn spell_marks(&self, text: &str) -> Vec<(usize, usize)> {
        // The `/config` window holds YAML, not prose: nothing is underlined.
        if self.ui.windows.config_edit() {
            return Vec::new();
        }
        let input = match self.ui.windows.card_modal() {
            Some(c) => &c.input,
            None => &self.chat_session.input,
        };
        let typing = (input.mode == crate::input::Mode::Insert && !self.spell_rested())
            .then_some(input.cursor);
        match self.ui.spell.checker() {
            Some(sp) => sp.marks_typing(text, typing),
            None => Vec::new(),
        }
    }

    /// Update the spell checker caches before a frame is drawn (names, the
    /// rest timer, and the extra names of the open form). Kept out of the
    /// renderer so drawing only reads state.
    pub fn prepare_draw(&mut self) {
        self.spell_names();
        self.spell_touch();
        if !self.ui.spell.is_on() {
            return;
        }
        let extra = if self.ui.windows.config_edit() {
            Vec::new()
        } else {
            self.ui
                .windows
                .card_modal()
                .and_then(|m| m.fields.iter().find(|x| x.key == "name"))
                .map(|x| x.text.clone())
                .into_iter()
                .collect::<Vec<_>>()
        };
        let refs: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
        if let Some(sp) = self.ui.spell.checker_mut() {
            sp.set_extra(&refs);
        }
    }

    /// The text box being typed into: the one of the open `/char` or persona
    /// window, otherwise the chat box.
    pub(super) fn spell_input(&self) -> &crate::input::Input {
        match self.ui.windows.card_modal() {
            Some(c) => &c.input,
            None => &self.chat_session.input,
        }
    }

    /// Note a change of text, cursor or mode: the menu closes and the rest
    /// timer (the word at the cursor is underlined once it is over) starts
    /// again.
    pub fn spell_touch(&mut self) {
        let mut h = DefaultHasher::new();
        let inp = self.spell_input();
        inp.text.hash(&mut h);
        inp.cursor.hash(&mut h);
        (inp.mode as u8).hash(&mut h);
        self.ui.windows.card_modal().map(|c| c.focus).hash(&mut h);
        let key = h.finish();
        self.ui.spell.touch(key);
    }

    /// The cursor has not moved and nothing was typed for a second.
    pub fn spell_rested(&self) -> bool {
        self.ui.spell.rested()
    }

    /// The misspelled word the cursor is in (or right behind), if any.
    pub(super) fn spell_word_at_cursor(&mut self) -> Option<((usize, usize), String)> {
        let inp = self.spell_input();
        if !matches!(inp.mode, Mode::Insert | Mode::Normal) {
            return None;
        }
        // In the windows the Name fields are not checked.
        if let Some(c) = self.ui.windows.card_modal() {
            let f = c.fields.get(c.focus)?;
            if !f.editable || f.key == "name" || c.pick_of(c.focus).is_some() {
                return None;
            }
        }
        let text = inp.text.clone();
        let cur = inp.cursor;
        let (s, e) = self
            .ui
            .spell
            .checker()?
            .marks(&text)
            .into_iter()
            .find(|&(s, e)| cur >= s && cur <= e)?;
        let word: String = text.chars().skip(s).take(e - s).collect();
        Some(((s, e), word))
    }

    /// Open the menu for the word at the cursor.
    pub(super) fn spell_open(&mut self) -> bool {
        self.spell_names();
        let Some((range, word)) = self.spell_word_at_cursor() else {
            return false;
        };
        let sugg = self
            .ui
            .spell
            .checker_mut()
            .map(|sp| sp.suggest(&word, 6))
            .unwrap_or_default();
        if sugg.is_empty() {
            return false;
        }
        self.ui.spell.set_menu(SpellMenu {
            range,
            word,
            sugg,
            sel: 0,
        });
        true
    }

    /// Keys for the spelling menu: Tab opens it on a misspelled word (and,
    /// open, moves down); Shift+Tab / Up / Down move; Enter puts the
    /// highlighted entry in; Esc closes it. Returns false when the key is
    /// not for the menu (and then closes it).
    pub(super) fn spell_key(&mut self, k: &KeyEvent) -> bool {
        if !self.ui.spell.is_on()
            || self.ui.windows.config_edit()
            || !matches!(self.spell_input().mode, Mode::Insert | Mode::Normal)
            || (self.ui.windows.card_modal().is_none()
                && (self.completion().is_some() || self.path_completion().is_some()))
        {
            self.ui.spell.clear_menu();
            return false;
        }
        if !self.ui.spell.has_menu() {
            return self.is_key(Action::Complete, k) && self.spell_open();
        }
        let next = self.is_key(Action::Complete, k) || self.is_key(Action::MenuNext, k);
        let prev = self.is_key(Action::MenuPrev, k);
        let accept = self.is_key(Action::Send, k);
        let cancel = self.is_key(Action::Stop, k) || self.is_key(Action::QuitOrClear, k);
        let Some(m) = self.ui.spell.menu_mut() else {
            return false;
        };
        let n = m.sugg.len().max(1);
        if next {
            m.sel = (m.sel + 1) % n;
        } else if prev {
            m.sel = (m.sel + n - 1) % n;
        } else if accept {
            let i = m.sel;
            self.spell_accept(i);
        } else if cancel {
            self.ui.spell.clear_menu();
        } else {
            self.ui.spell.clear_menu();
            return false;
        }
        true
    }

    /// Replace the misspelled word with suggestion `i`.
    pub fn spell_accept(&mut self, i: usize) {
        let Some(m) = self.ui.spell.take_menu() else {
            return;
        };
        let Some(new) = m.sugg.get(i) else {
            return;
        };
        let put = |inp: &mut crate::input::Input| {
            // One undo step of its own: `u` puts the misspelled word back.
            inp.replace_chars(m.range.0, m.range.1, new);
            // In NORMAL mode the cursor sits on a letter, not after the last one.
            inp.clamp_normal();
        };
        match self.ui.windows.card_modal_mut() {
            Some(c) => {
                put(&mut c.input);
                c.follow = true;
                c.sync();
            }
            None => {
                put(&mut self.chat_session.input);
                self.scroll_to_bottom();
            }
        }
    }

    /// Tell the spell checker the names it must accept (character, persona).
    /// Runs per frame from `prepare_draw`, so the persona directory is
    /// only listed when something the list depends on changed (a persona
    /// write bumps `persona::generation`); otherwise the checker's
    /// existing list stands.
    pub fn spell_names(&mut self) {
        if !self.ui.spell.is_on() {
            return;
        }
        let root = self.runtime.services.root();
        let mut key_h = DefaultHasher::new();
        crate::persona::generation().hash(&mut key_h);
        root.key("persona").hash(&mut key_h);
        self.chat_session.character.name.hash(&mut key_h);
        self.chat_session.character.avatar.hash(&mut key_h);
        self.runtime.config.user_name().hash(&mut key_h);
        self.runtime.config.persona_title().hash(&mut key_h);
        let key = key_h.finish();
        if self.ui.spell.names_fresh(key) {
            return;
        }
        // The character (its name and card file name) and every persona
        // (names and titles), so nothing the story is about gets marked.
        let avatar = self
            .chat_session
            .character
            .avatar
            .trim_end_matches(".png")
            .to_string();
        let mut names: Vec<String> = vec![
            self.chat_session.character.name.clone(),
            avatar,
            self.runtime.config.user_name().to_string(),
            self.runtime.config.persona_title().to_string(),
        ];
        for p in crate::persona::list_in(&root) {
            names.push(p.name);
            names.push(p.title);
        }
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        if let Some(sp) = self.ui.spell.checker_mut() {
            sp.set_names(&refs);
        }
        self.ui.spell.set_names_key(key);
    }
}
