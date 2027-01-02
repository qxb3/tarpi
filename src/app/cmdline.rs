//! The command line (the input box): the `/command` menu, path completion
//! after `/import `, and the command history.

use super::cmds;
use super::App;
use super::Comp;
use super::KeyEvent;
use super::Mode;
use crate::keybinds::Action;

impl App {
    /// The commands the menu offers for `word`: built-in matches in table
    /// order, then active plugin commands under the `Plugins` section.
    pub(super) fn menu_commands(&self, word: &str) -> Vec<cmds::MenuCmd> {
        let lower = word.to_lowercase();
        let mut out: Vec<cmds::MenuCmd> = cmds::matches(word)
            .into_iter()
            .map(cmds::MenuCmd::from_builtin)
            .collect();
        let Some(rt) = self.runtime.services.plugin_runtime() else {
            return out;
        };
        let guard = rt.lock().unwrap_or_else(|e| e.into_inner());
        let mut by_name = Vec::new();
        let mut by_alias = Vec::new();
        for (_name, reg) in guard.runtime.commands() {
            if reg.hidden {
                continue;
            }
            let cmd = cmds::MenuCmd::from_plugin(&reg);
            if cmd.name.to_lowercase().starts_with(&lower) {
                by_name.push(cmd);
            } else if cmd
                .aliases
                .iter()
                .any(|a| a.to_lowercase().starts_with(&lower))
            {
                by_alias.push(cmd);
            }
        }
        out.extend(by_name);
        out.extend(by_alias);
        out
    }

    /// The completion menu, when it should show: the box is in INSERT mode
    /// and holds one `/word` and nothing else. The entries are the commands
    /// that word starts; then the highlighted entry (the top one until Tab /
    /// the arrows move it) and whether it has been filled into the box yet.
    pub fn completion(&self) -> Option<(Vec<cmds::MenuCmd>, usize, bool)> {
        if !self.ui.command_menu
            || self.chat_session.editing.is_some()
            || self.chat_session.comp.done
            || self.chat_session.input.mode != Mode::Insert
        {
            return None;
        }
        // While cycling, the list stays that of the word typed at the start,
        // even though the box now holds the full command name.
        if let Some(base) = &self.chat_session.comp.base {
            let list = self.menu_commands(base);
            if let Some(c) = list.get(self.chat_session.comp.sel) {
                // The box holds the filled-in name (and the space after it,
                // for a command that takes an argument).
                if self.chat_session.input.text == c.fill() {
                    return Some((list, self.chat_session.comp.sel, true));
                }
            }
        }
        let list = self.menu_commands(cmds::typed_word(&self.chat_session.input.text)?);
        if list.is_empty() {
            None
        } else {
            Some((list, 0, false))
        }
    }

    /// History walk. Up puts the newest thing sent or run before in the box
    /// (a message or a `/command`, in the order they happened); then Up goes
    /// further back and Down forward, and Down past the newest puts back
    /// what was in the box when the walk started. Typing or editing anything
    /// ends the walk (the keys then do what they always did, this press
    /// included — except on a bare `/`, see below). A multi-line draft is
    /// left to the cursor keys: a walk only starts from a single-line draft
    /// (an empty box, a normal one, or a bare `/`), though a recalled entry
    /// may itself be several lines and still be walked through. Tab /
    /// Shift+Tab stay the command menu's keys.
    /// Returns false when the key is not for the history.
    pub(super) fn history_key(&mut self, k: &KeyEvent) -> bool {
        if self.chat_session.input.mode != Mode::Insert || self.chat_session.editing.is_some() {
            return false;
        }
        let up = self.is_key(Action::HistoryPrev, k);
        let down = self.is_key(Action::HistoryNext, k);
        if !up && !down {
            return false;
        }
        // A walk only goes on while the box still shows the entry it put there.
        if let Some(p) = self.chat_session.hist.pos() {
            if self.chat_session.hist.get(p) != Some(&self.chat_session.input.text) {
                // Edited since: the walk is over, and this press is not
                // reused to start a new one — unless the box is now a bare
                // `/` or empty, which starts a walk right away. Wasting the
                // press there would let the completion menu fill a command
                // name over the `/`, after which no walk could ever start
                // again (the history would seem lost).
                self.chat_session.hist.clear_pos();
                if self.chat_session.input.text != "/" && !self.chat_session.input.text.is_empty() {
                    return false;
                }
            }
        }
        // Only Up starts a walk: from a bare `/`, an empty box, or a
        // single-line normal draft. (A half-typed `/word` belongs to the
        // completion menu below.)
        if self.chat_session.hist.pos().is_none() {
            if !up {
                return false;
            }
            let text = &self.chat_session.input.text;
            if !(text == "/" || (!text.starts_with('/') && !text.contains('\n'))) {
                return false;
            }
        }
        let Some(step) = crate::history::walk(
            self.chat_session.hist.pos(),
            up,
            self.chat_session.hist.len(),
        ) else {
            return false;
        };
        let to = match step {
            crate::history::Walk::To(i) => i,
            crate::history::Walk::Back => {
                // Past the newest: back to what was there before.
                let draft = self.chat_session.hist.take_draft();
                self.chat_session.hist.clear_pos();
                self.chat_session.comp = Comp::default();
                self.set_input_text(&draft);
                return true;
            }
        };
        if self.chat_session.hist.pos().is_none() {
            self.chat_session
                .hist
                .set_draft(self.chat_session.input.text.clone());
        }
        let entry = self.chat_session.hist.get(to).cloned();
        let Some(entry) = entry else {
            return false;
        };
        self.chat_session.hist.set_pos(Some(to));
        self.chat_session.comp = Comp::default();
        self.set_input_text(&entry);
        true
    }

    /// The top command is highlighted from the start. Tab / Down move the
    /// highlight to the next one and Shift+Tab / Up to the previous one
    /// (wrapping), filling it into the box; the first press already leaves
    /// the top one. Esc only hides the menu (see `hide_menu_key`).
    /// Returns false when the key is not for the menu.
    pub(super) fn completion_key(&mut self, k: &KeyEvent) -> bool {
        let step: i32 = if self.is_key(Action::Complete, k) || self.is_key(Action::MenuNext, k) {
            1
        } else if self.is_key(Action::MenuPrev, k) {
            -1
        } else {
            return false;
        };
        let Some((list, sel, picked)) = self.completion() else {
            return false;
        };
        let n = list.len() as i32;
        let (base, idx) = if picked {
            (
                self.chat_session.comp.base.clone().unwrap_or_default(),
                (sel as i32 + step).rem_euclid(n) as usize,
            )
        } else {
            let typed = cmds::typed_word(&self.chat_session.input.text)
                .unwrap_or("")
                .to_string();
            // Nothing filled in yet: the top entry is only highlighted, so
            // the first Tab (or arrow) already moves on from it.
            (typed, step.rem_euclid(n) as usize)
        };
        let fill = list[idx].fill();
        self.set_input_text(&fill);
        self.chat_session.comp = Comp {
            base: Some(base),
            sel: idx,
            done: false,
        };
        true
    }

    /// Enter on a half-typed command chooses the highlighted one. A command
    /// that takes an argument (`/imp` -> `/import `) is filled in with a space
    /// after it and nothing is run yet; any other (`/ch` -> `/chats`) is
    /// filled in and runs at once (this returns false so the key goes on to
    /// run it). A word that already is a command or short form (`/c`, `/nc`)
    /// is left as typed and runs. Returns true when it only completed.
    pub(super) fn apply_top_completion(&mut self) -> bool {
        let Some((list, sel, picked)) = self.completion() else {
            return false;
        };
        // Already filled in with Tab / the arrows: it runs as it stands.
        if picked {
            return false;
        }
        let word = cmds::typed_word(&self.chat_session.input.text)
            .unwrap_or("")
            .to_lowercase();
        let complete = list.iter().any(|c| {
            c.name.eq_ignore_ascii_case(&word)
                || c.aliases.iter().any(|a| a.eq_ignore_ascii_case(&word))
        });
        if complete {
            return false;
        }
        let top = list[sel].clone();
        self.set_input_text(&top.fill());
        self.chat_session.comp = Comp::default();
        top.args
    }

    /// Esc or Ctrl+C while a menu above the input box is showing (the
    /// `/command` menu, the `/import` path menu or the spelling menu) hides
    /// that menu and does nothing else: no quitting, no stopping a reply, no
    /// leaving the mode. The command menu stays shut until the next key (like
    /// after a click) and the path menu until Tab opens it again; what is in
    /// the box is left as it is. Returns
    /// false when no menu is showing (or for any other key).
    pub(super) fn hide_menu_key(&mut self, k: &KeyEvent) -> bool {
        if !self.is_key(Action::Stop, k) && !self.is_key(Action::QuitOrClear, k) {
            return false;
        }
        if self.ui.spell.has_menu() {
            self.ui.spell.clear_menu();
            return true;
        }
        if self.ui.windows.card_modal().is_none() {
            if self.ui.path.is_open() {
                self.ui.path.set_open(false);
                self.chat_session.comp = Comp::default();
                return true;
            }
            if self.completion().is_some() {
                self.chat_session.comp = Comp {
                    base: None,
                    sel: 0,
                    done: true,
                };
                return true;
            }
        }
        false
    }

    /// Whether the box is in a state where the path menu may be used: INSERT
    /// mode, no message being edited, no command history walk going on.
    pub(super) fn path_usable(&self) -> bool {
        self.chat_session.editing.is_none()
            && self.chat_session.hist.pos().is_none()
            && self.chat_session.input.mode == Mode::Insert
    }

    /// The command whose path the menu is completing (`import`), as
    /// typed in the box; `import` when it does not match (the menu
    /// then cannot be open anyway).
    fn path_cmd(&self) -> &'static str {
        crate::pathcomp::typed_command(&self.chat_session.input.text)
            .map(|(cmd, _)| cmd)
            .unwrap_or("import")
    }

    /// The path menu of `/import`, when it should
    /// show: Tab opened it (see `path_key`), the box is in INSERT mode and
    /// holds the command and a path (see `pathcomp::typed_arg`) that has
    /// entries. Gives the entries, the highlighted one (the top one until
    /// Tab / the arrows move it) and whether it has been filled into the
    /// box. It does not depend on `command_menu`: it never opens by itself.
    pub fn path_completion(&self) -> Option<(Vec<crate::pathcomp::Entry>, usize, bool)> {
        if !self.ui.path.is_open() || !self.path_usable() {
            return None;
        }
        let arg = crate::pathcomp::typed_arg(&self.chat_session.input.text)?;
        // While cycling, the list stays that of the path typed at the start,
        // even though the box now holds one of its entries.
        if let Some(base) = &self.chat_session.comp.base {
            let list = self.ui.path.entries(base);
            if let Some(e) = list.get(self.chat_session.comp.sel) {
                if arg == e.insert {
                    return Some((list, self.chat_session.comp.sel, true));
                }
            }
        }
        let list = self.ui.path.entries(arg);
        if list.is_empty() {
            None
        } else {
            Some((list, 0, false))
        }
    }

    /// Keys of the path menu. After `/import ` (and a path, if one is typed
    /// already) **Tab opens** the menu and fills in its first entry at once; it
    /// never opens by itself. Once open, Tab (or Down) goes on to the next
    /// entry on each press; Shift+Tab (or Up) starts from the last entry and moves
    /// back; both wrap. Enter chooses the highlighted entry like the command
    /// menu does: a folder is opened (the menu lists what is inside), a file
    /// is filled in and imported at once; with an entry already filled in,
    /// Enter on a folder opens it and on a file imports it. Esc / Ctrl+C
    /// only hide the menu (see `hide_menu_key`).
    /// Returns false when the key is not for the menu.
    pub(super) fn path_key(&mut self, k: &KeyEvent) -> bool {
        if !self.ui.path.is_open() {
            // Complete on `/import <path>` opens the menu. While the command
            // menu is cycling, it belongs to the menu, except on `/import `
            // itself (already filled in): that goes on to the paths.
            let opens = self.is_key(Action::Complete, k);
            let cmd_menu_has_complete = match self.completion() {
                Some((list, sel, picked)) => !(picked && list[sel].name == "import"),
                None => false,
            };
            if opens && self.path_usable() && !cmd_menu_has_complete {
                let typed =
                    crate::pathcomp::typed_arg(&self.chat_session.input.text).map(str::to_string);
                if let Some(arg) = typed {
                    let list = self.ui.path.entries(&arg);
                    if let Some(first) = list.first() {
                        // Opens the menu and fills in the very first entry
                        // right away; the next Tab goes on to the second.
                        self.ui.path.set_open(true);
                        let cmd = self.path_cmd();
                        self.set_input_text(&format!("/{cmd} {}", first.insert));
                        self.chat_session.comp = Comp {
                            base: Some(arg),
                            sel: 0,
                            done: false,
                        };
                        return true;
                    }
                }
            }
            return false;
        }
        if self.is_key(Action::Send, k) {
            let Some((list, sel, picked)) = self.path_completion() else {
                return false;
            };
            let e = &list[sel];
            if picked {
                if e.is_dir {
                    // The folder is already in the box; forgetting the
                    // cycle makes the menu list its contents.
                    self.chat_session.comp = Comp::default();
                    return true;
                }
                // A file that is filled in: import it.
                return false;
            }
            // Nothing filled in yet: choose the highlighted entry.
            let (insert, is_dir) = (e.insert.clone(), e.is_dir);
            let cmd = self.path_cmd();
            self.set_input_text(&format!("/{cmd} {}", insert));
            self.chat_session.comp = Comp::default();
            // A folder: the menu goes on with what is inside. A file: the
            // key goes on to send the command, which imports it.
            return is_dir;
        }
        let step: i32 = if self.is_key(Action::Complete, k) || self.is_key(Action::MenuNext, k) {
            1
        } else if self.is_key(Action::MenuPrev, k) {
            -1
        } else {
            return false;
        };
        let Some((list, sel, picked)) = self.path_completion() else {
            return false;
        };
        let n = list.len() as i32;
        let (base, idx) = if picked {
            (
                self.chat_session.comp.base.clone().unwrap_or_default(),
                (sel as i32 + step).rem_euclid(n) as usize,
            )
        } else {
            let typed = crate::pathcomp::typed_arg(&self.chat_session.input.text)
                .unwrap_or("")
                .to_string();
            (typed, if step > 0 { 0 } else { (n - 1) as usize })
        };
        let cmd = self.path_cmd();
        self.set_input_text(&format!("/{cmd} {}", list[idx].insert));
        self.chat_session.comp = Comp {
            base: Some(base),
            sel: idx,
            done: false,
        };
        true
    }

    /// An entry was clicked in the path menu: fill it in. A folder is opened
    /// (the menu goes on with what is inside); a file closes the menu.
    pub(super) fn accept_path(&mut self, i: usize) {
        let Some((list, _, _)) = self.path_completion() else {
            return;
        };
        let Some(e) = list.get(i) else {
            return;
        };
        let (insert, is_dir) = (e.insert.clone(), e.is_dir);
        let cmd = self.path_cmd();
        self.set_input_text(&format!("/{cmd} {}", insert));
        self.chat_session.comp = Comp::default();
        // A folder keeps the menu open on its contents; a file closes it.
        self.ui.path.set_open(is_dir);
    }

    /// A command was clicked in the menu: fill it in and close the menu.
    /// Returns true when the command takes nothing more, so it should run now.
    pub(super) fn accept_completion(&mut self, name: &str) -> bool {
        let args = self
            .menu_commands(name)
            .iter()
            .find(|c| c.name == name)
            .is_none_or(|c| c.args);
        let text = if args {
            format!("/{} ", name)
        } else {
            format!("/{}", name)
        };
        self.set_input_text(&text);
        self.chat_session.comp = Comp {
            base: None,
            sel: 0,
            done: true,
        };
        !args
    }

    /// Replace the whole box with `text`, cursor at the end.
    pub(crate) fn set_input_text(&mut self, text: &str) {
        self.chat_session.input.clear();
        self.chat_session.input.insert_str(text);
        self.chat_session.input.cursor = self.chat_session.input.len_chars();
        self.chat_session.scroll = 0;
    }
}
