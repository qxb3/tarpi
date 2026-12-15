//! Spell checking of the input box and its suggestion menu.

use super::*;

impl App {
    /// Misspelled words (char ranges) of `text`, the text of the input box.
    /// Empty when spell checking is off. The word the cursor is in is left
    /// alone while typing (INSERT mode), since it is not finished yet.
    pub fn spell_marks(&mut self, text: &str) -> Vec<(usize, usize)> {
        // The `/config` window holds YAML, not prose: nothing is underlined.
        if self.windows.config_edit() {
            return Vec::new();
        }
        self.spell_touch();
        let typing = (self.input.mode == crate::input::Mode::Insert && !self.spell_rested())
            .then_some(self.input.cursor);
        self.spell_names();
        match self.spell.checker_mut() {
            Some(sp) => sp.marks_typing(text, typing),
            None => Vec::new(),
        }
    }

    /// The text box being typed into: the one of the open `/char` or persona
    /// window, otherwise the chat box.
    pub(super) fn spell_input(&self) -> &crate::input::Input {
        match self.windows.card_modal() {
            Some(c) => &c.input,
            None => &self.input,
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
        self.windows.card_modal().map(|c| c.focus).hash(&mut h);
        let key = h.finish();
        self.spell.touch(key);
    }

    /// The cursor has not moved and nothing was typed for a second.
    pub fn spell_rested(&self) -> bool {
        self.spell.rested()
    }

    /// The misspelled word the cursor is in (or right behind), if any.
    pub(super) fn spell_word_at_cursor(&mut self) -> Option<((usize, usize), String)> {
        let inp = self.spell_input();
        if !matches!(inp.mode, Mode::Insert | Mode::Normal) {
            return None;
        }
        // In the windows the Name fields are not checked.
        if let Some(c) = self.windows.card_modal() {
            let f = c.fields.get(c.focus)?;
            if !f.editable || f.key == "name" || c.pick_of(c.focus).is_some() {
                return None;
            }
        }
        let text = inp.text.clone();
        let cur = inp.cursor;
        let (s, e) = self
            .spell
            .checker_mut()?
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
            .spell
            .checker_mut()
            .map(|sp| sp.suggest(&word, 6))
            .unwrap_or_default();
        if sugg.is_empty() {
            return false;
        }
        self.spell.set_menu(SpellMenu {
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
        if !self.spell.is_on()
            || self.windows.config_edit()
            || !matches!(self.spell_input().mode, Mode::Insert | Mode::Normal)
            || k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            || (self.windows.card_modal().is_none()
                && (self.completion().is_some() || self.path_completion().is_some()))
        {
            self.spell.clear_menu();
            return false;
        }
        if !self.spell.has_menu() {
            return k.code == KeyCode::Tab && self.spell_open();
        }
        let Some(m) = self.spell.menu_mut() else {
            return false;
        };
        let n = m.sugg.len().max(1);
        match k.code {
            KeyCode::Tab | KeyCode::Down => m.sel = (m.sel + 1) % n,
            KeyCode::BackTab | KeyCode::Up => m.sel = (m.sel + n - 1) % n,
            KeyCode::Enter => {
                let i = m.sel;
                self.spell_accept(i);
            }
            KeyCode::Esc => self.spell.clear_menu(),
            _ => {
                self.spell.clear_menu();
                return false;
            }
        }
        true
    }

    /// Replace the misspelled word with suggestion `i`.
    pub fn spell_accept(&mut self, i: usize) {
        let Some(m) = self.spell.take_menu() else {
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
        match self.windows.card_modal_mut() {
            Some(c) => {
                put(&mut c.input);
                c.follow = true;
                c.sync();
            }
            None => {
                put(&mut self.input);
                self.scroll_to_bottom();
            }
        }
    }

    /// Tell the spell checker the names it must accept (character, persona).
    pub fn spell_names(&mut self) {
        if !self.spell.is_on() {
            return;
        }
        // The character (its name and card file name) and every persona
        // (names and titles), so nothing the story is about gets marked.
        let avatar = self.character.avatar.trim_end_matches(".png").to_string();
        let mut names: Vec<String> = vec![
            self.character.name.clone(),
            avatar,
            self.config.user_name().to_string(),
            self.config.persona_title().to_string(),
        ];
        for p in crate::persona::list() {
            names.push(p.name);
            names.push(p.title);
        }
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        if let Some(sp) = self.spell.checker_mut() {
            sp.set_names(&refs);
        }
    }
}
