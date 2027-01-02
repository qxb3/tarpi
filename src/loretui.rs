//! `/lore`: a full-screen manager for lorebooks, opened from inside a chat like
//! `/api` and `/formatting`. Three screens:
//!
//! - the list of books (new, delete, duplicate, export, on / off),
//! - one book: its settings (name, who it is on for, scan depth, token
//!   budget) and its entries,
//! - one entry: every setting the prompt builder understands (keys, secondary
//!   keys, always on, position, depth, role, order, text).
//!
//! What a book is and how it is stored and imported is in `lorestore`; what a
//! book does in a prompt is in `lorebook` and `textgen`. The text windows are
//! the ones of `/formatting` (`fmttui::MultiEdit`), vim modes included.
//!
//! With `editor.spellcheck: true` the book's description and an entry's text are
//! spell checked like the chat box: misspelled words are underlined and Tab
//! on one opens the suggestions (see `LoreSpell`). Titles and keys are not
//! checked, and their words (and the character's and personas' names) count
//! as spelled right.

use crate::app::SpellMenu;
use crate::fmttui::{
    draw_multi, draw_multi_marked, multi_edit_key, multi_edit_mouse, multi_edit_tap_text, EditEnd,
    MultiEdit, NumericKind,
};
use crate::input::{Input, Mode};
use crate::lorestore::{self, Book, Item, AFTER, BEFORE, DEPTH};
use crate::spell::Checker;
use crate::theme;
use crate::tui::{
    confirm_choice, keep_row_visible, list_jump, nav_selection, ConfirmChoice, ListJump,
};
use crate::ui::{
    arrows, centered, fit_cols as clip, is_hovered, modal_backdrop, place_spell_menu,
    render_status_line, screen_panel, Button, Component, SpellPlace,
};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

// ------------------------------------------------------------------- state

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Books,
    Book,
    Entry,
}

/// The settings of a book.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BF {
    Name,
    Description,
    Global,
    Characters,
    ScanDepth,
    TokenBudget,
}

/// The settings of an entry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EF {
    Title,
    Enabled,
    Keys,
    Secondary,
    Logic,
    Constant,
    Case,
    WholeWords,
    Position,
    Depth,
    Role,
    Order,
    ScanDepth,
    Probability,
    UseProbability,
    Sticky,
    Cooldown,
    Delay,
    Groups,
    GroupOverride,
    GroupWeight,
    UseGroupScoring,
    ExcludeRecursion,
    PreventRecursion,
    DelayUntilRecursion,
    Triggers,
    CharacterFilter,
    IgnoreBudget,
    Vectorized,
    Content,
}

/// A row of the book screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BRow {
    Header(&'static str),
    Setting(BF),
    Entry(usize),
    NoEntries,
}

/// What a text window is for.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Book(BF),
    Item(EF),
    NewBook,
    /// `true`: as SillyTavern World Info.
    ExportPath(bool),
}

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    /// Leave the book with unsaved changes; `true` quits `/lore` altogether.
    Leave(bool),
    DeleteBook,
    DeleteEntry(usize),
}

enum Modal {
    None,
    Edit(Box<MultiEdit>, Target),
    Confirm(Confirm),
    /// Characters whose card has a lorebook: (card file, name, entries), and
    /// the one under the cursor.
    Chars(Vec<(String, String, usize)>, usize),
    /// "On for": every character with a switch (card file, name), and
    /// the one under the cursor.
    Toggle(Vec<(String, String)>, usize),
}

/// The windows that are spell checked: prose, not names or keywords.
fn spell_target(t: Target) -> bool {
    matches!(t, Target::Book(BF::Description) | Target::Item(EF::Content))
}

/// Spell checking of the text windows (config `editor.spellcheck`): the checker, the
/// suggestion menu and the timer that keeps the word being typed from being
/// underlined before it is finished. The same logic as the chat box's, on the
/// `Input` of the open window (see `App::spell_key`).
struct LoreSpell {
    checker: Checker,
    menu: Option<SpellMenu>,
    /// Hash of the text, cursor and mode the timer was started for.
    key: u64,
    since: Instant,
    /// Where the menu was drawn and the screen row of each entry.
    area: Rect,
    rows: Vec<(u16, usize)>,
}

impl LoreSpell {
    fn new() -> LoreSpell {
        LoreSpell {
            checker: Checker::new(),
            menu: None,
            key: 0,
            since: Instant::now(),
            area: Rect::default(),
            rows: Vec::new(),
        }
    }

    /// Note a change of text, cursor or mode: the menu closes and the rest
    /// timer starts again.
    fn touch(&mut self, inp: &Input) {
        let mut h = DefaultHasher::new();
        inp.text.hash(&mut h);
        inp.cursor.hash(&mut h);
        (inp.mode as u8).hash(&mut h);
        let key = h.finish();
        if key != self.key {
            self.key = key;
            self.since = Instant::now();
            self.menu = None;
        }
    }

    fn rested(&self) -> bool {
        self.since.elapsed() >= crate::app::SPELL_DELAY
    }

    /// Misspelled words of the window's text. The word the cursor is in is
    /// left alone while typing (INSERT mode): it is not finished yet.
    fn marks(&mut self, inp: &Input) -> Vec<(usize, usize)> {
        self.touch(inp);
        let typing = (inp.mode == Mode::Insert && !self.rested()).then_some(inp.cursor);
        self.checker.marks_typing(&inp.text, typing)
    }

    /// The misspelled word the cursor is in (or right behind), if any.
    fn word_at_cursor(&mut self, inp: &Input) -> Option<((usize, usize), String)> {
        if !matches!(inp.mode, Mode::Insert | Mode::Normal) {
            return None;
        }
        let cur = inp.cursor;
        let (s, e) = self
            .checker
            .marks(&inp.text)
            .into_iter()
            .find(|&(s, e)| cur >= s && cur <= e)?;
        let word: String = inp.text.chars().skip(s).take(e - s).collect();
        Some(((s, e), word))
    }

    /// Open the menu for the word at the cursor.
    fn open(&mut self, inp: &Input) -> bool {
        let Some((range, word)) = self.word_at_cursor(inp) else {
            return false;
        };
        let sugg = self.checker.suggest(&word, 6);
        if sugg.is_empty() {
            return false;
        }
        self.menu = Some(SpellMenu {
            range,
            word,
            sugg,
            sel: 0,
        });
        true
    }

    /// Replace the misspelled word with suggestion `i`.
    fn accept(&mut self, inp: &mut Input, i: usize) {
        let Some(m) = self.menu.take() else {
            return;
        };
        let Some(new) = m.sugg.get(i) else {
            return;
        };
        // One undo step of its own: `u` puts the misspelled word back.
        inp.replace_chars(m.range.0, m.range.1, new);
        // In NORMAL mode the cursor sits on a letter, not after the last one.
        inp.clamp_normal();
    }

    /// A key in the window: Tab opens the menu on a misspelled word (and,
    /// open, moves down); Shift+Tab / Up / Down move; Enter puts the
    /// highlighted entry in; Esc closes it. Returns false when the key is not
    /// for the menu (which then closes).
    fn key(&mut self, inp: &mut Input, k: &KeyEvent) -> bool {
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            || !matches!(inp.mode, Mode::Insert | Mode::Normal)
        {
            self.menu = None;
            return false;
        }
        if self.menu.is_none() {
            return k.code == KeyCode::Tab && self.open(inp);
        }
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        let n = menu.sugg.len().max(1);
        match k.code {
            KeyCode::Tab | KeyCode::Down => menu.sel = (menu.sel + 1) % n,
            KeyCode::BackTab | KeyCode::Up => menu.sel = (menu.sel + n - 1) % n,
            KeyCode::Enter => {
                let i = menu.sel;
                self.accept(inp, i);
            }
            KeyCode::Esc => self.menu = None,
            _ => {
                self.menu = None;
                return false;
            }
        }
        true
    }
}

struct Tui {
    /// The chat box: only its vim settings are used.
    cfg: Input,
    screen: Screen,
    books: Vec<Book>,
    /// Files in `lorebooks/` that could not be read.
    problems: Vec<String>,
    /// Ids of the books copied from a card whose own lorebook has changed
    /// since (the card was imported again, or its book edited).
    outdated: Vec<String>,
    /// The selected row of each screen.
    sels: [usize; 3],
    /// A first `g` was typed on a list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    follow: bool,
    /// The book being edited, and what its file holds.
    cur: Option<Book>,
    saved: Option<Book>,
    /// A fingerprint of the file `cur` was read from or last saved to: a save
    /// is refused when the file is no longer like that (another device).
    disk: String,
    /// Earlier states of `cur`, newest last (`u` goes back one).
    undo: Vec<Book>,
    /// The entry being edited (entry screen).
    eidx: usize,
    status: Option<(String, bool)>,
    modal: Modal,
    quit: bool,
    rows_rect: Rect,
    /// The character of the chat `/lore` was opened from.
    avatar: String,
    char_name: String,
    /// Spell checking of the text windows (`None`: switched off).
    spell: Option<LoreSpell>,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
    /// Header indicator when lorebook embeddings are enabled (`None`: off).
    embedding_badge: Option<&'static str>,
}

/// A list as it is typed in a window: the items joined with `, `. An item
/// that has a comma in it (or starts with a quote, or has spaces at its ends)
/// is written in "quotes", a quote inside doubled, so that `split_list` reads
/// the same items back and opening a window and accepting it changes nothing.
fn join_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| {
            if s.contains(',') || s.starts_with('"') || s != s.trim() {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The items of a typed list: split on commas, spaces at the ends dropped,
/// spaces inside kept, empty ones left out. An item that starts with a quote
/// runs to the closing quote (`""` inside is one quote), so it may contain
/// commas: `"Smith, John", dragon` is two items. A quote that is not closed
/// takes the rest of the text.
fn split_list(text: &str) -> Vec<String> {
    fn push_item(out: &mut Vec<String>, cur: &mut String, written_quoted: bool) {
        let item = std::mem::take(cur);
        let item = if written_quoted {
            item
        } else {
            item.trim().to_string()
        };
        if !item.is_empty() {
            out.push(item);
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    // `quoted`: inside the quotes. `written_quoted`: the item began with a
    // quote, so the spaces inside it are its own.
    let (mut quoted, mut written_quoted) = (false, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    quoted = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == ',' {
            push_item(&mut out, &mut cur, written_quoted);
            written_quoted = false;
        } else if c == '"' && !written_quoted && cur.trim().is_empty() {
            cur.clear();
            quoted = true;
            written_quoted = true;
        } else if written_quoted && c.is_whitespace() {
            // Spaces after the closing quote are not part of the item.
        } else {
            cur.push(c);
        }
    }
    push_item(&mut out, &mut cur, written_quoted);
    out
}

/// The windows that take a number: (is it a number window, may it be negative).
fn numeric_target(t: Target) -> Option<bool> {
    match t {
        Target::Book(BF::ScanDepth)
        | Target::Book(BF::TokenBudget)
        | Target::Item(EF::Depth)
        | Target::Item(EF::Probability)
        | Target::Item(EF::Sticky)
        | Target::Item(EF::Cooldown)
        | Target::Item(EF::Delay)
        | Target::Item(EF::GroupWeight)
        | Target::Item(EF::ScanDepth) => Some(false),
        Target::Item(EF::Order) => Some(true),
        _ => None,
    }
}

/// Drop everything but digits (and a leading `-` where allowed).
fn keep_number(text: &str, negative: bool) -> String {
    text.chars()
        .enumerate()
        .filter(|(i, c)| c.is_ascii_digit() || (negative && *i == 0 && *c == '-'))
        .map(|(_, c)| c)
        .collect()
}

/// The text of a number window, cleaned in place (cursor kept in range).
fn clean_number_window(m: &mut MultiEdit, negative: bool) {
    if m.input.mode == Mode::Command {
        return;
    }
    let clean = keep_number(&m.input.text, negative);
    if clean != m.input.text {
        m.input.text = clean;
        m.input.cursor = m.input.cursor.min(m.input.len_chars());
    }
}

/// Shown when "On for" is used while the book is on for every chat.
const CHARS_OFF: &str =
    "'On for every chat' is on, so this list is not needed: switch it off to choose characters";

fn char_stem(s: &str) -> String {
    let l = s.trim().to_lowercase();
    l.strip_suffix(".png").map(str::to_string).unwrap_or(l)
}

fn parse_number(text: &str, min: i64, what: &str) -> Result<i64, String> {
    match text.trim().parse::<i64>() {
        Ok(n) if n >= min => Ok(n),
        _ if min == 0 => Err(format!("{}: a whole number, 0 or more", what)),
        _ => Err(format!("{}: a whole number", what)),
    }
}

impl Tui {
    fn new(cfg: &Input, avatar: &str, char_name: &str) -> Tui {
        let mut t = Tui {
            cfg: Input::default(),
            screen: Screen::Books,
            books: Vec::new(),
            problems: Vec::new(),
            outdated: Vec::new(),
            sels: [0; 3],
            pending_g: false,
            scroll: 0,
            follow: true,
            cur: None,
            saved: None,
            disk: String::new(),
            undo: Vec::new(),
            eidx: 0,
            status: None,
            modal: Modal::None,
            quit: false,
            rows_rect: Rect::default(),
            avatar: avatar.to_string(),
            char_name: char_name.to_string(),
            spell: None,
            hover: None,
            embedding_badge: None,
        };
        t.cfg.copy_config(cfg);
        t.reload();
        t
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    /// Read the list of books again.
    fn reload(&mut self) {
        let (books, problems) = lorestore::list();
        // A copy of a card's book that no longer matches the card: said in
        // the list, since the copy stays in use (and the card's own book
        // stays out of the prompt) until it is replaced.
        self.outdated = books
            .iter()
            .filter(|b| !b.source.is_empty() && !b.source_hash.is_empty())
            .filter(|b| {
                crate::charstore::get(&b.source)
                    .map(|card| b.card_book_changed(&card))
                    .unwrap_or(false)
            })
            .map(|b| b.id.clone())
            .collect();
        self.books = books;
        self.problems = problems;
        let last = self.books.len().saturating_sub(1);
        if self.sels[0] > last {
            self.sels[0] = last;
        }
    }

    /// Select the book with this id in the list.
    fn select_book(&mut self, id: &str) {
        if let Some(i) = self.books.iter().position(|b| b.id == id) {
            self.sels[0] = i;
            self.follow = true;
        }
    }

    fn dirty(&self) -> bool {
        match (&self.cur, &self.saved) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        }
    }

    fn snapshot(&mut self) {
        if let Some(b) = &self.cur {
            if self.undo.len() >= 100 {
                self.undo.remove(0);
            }
            self.undo.push(b.clone());
        }
    }

    /// Change the open book; the change can be undone (`u`) when it did
    /// something.
    fn change(&mut self, f: impl FnOnce(&mut Book)) {
        let Some(b) = self.cur.as_ref() else {
            return;
        };
        let mut next = b.clone();
        f(&mut next);
        if &next != b {
            self.snapshot();
            self.cur = Some(next);
        }
    }

    /// Change the entry being edited.
    fn change_item(&mut self, f: impl FnOnce(&mut Item)) {
        let i = self.eidx;
        self.change(|b| {
            if let Some(e) = b.entries.get_mut(i) {
                f(e);
            }
        });
    }

    fn undo_last(&mut self) {
        match self.undo.pop() {
            Some(prev) => {
                self.cur = Some(prev);
                self.fix_selection();
                self.say("undone", false);
            }
            None => self.say("nothing to undo", true),
        }
    }

    /// Keep the selection (and the entry being edited) inside what exists.
    fn fix_selection(&mut self) {
        let n = self.cur.as_ref().map(|b| b.entries.len()).unwrap_or(0);
        if self.eidx >= n {
            self.eidx = n.saturating_sub(1);
            if self.screen == Screen::Entry && n == 0 {
                self.screen = Screen::Book;
            }
        }
        let rows = self.row_count();
        let i = self.si();
        if self.sels[i] >= rows {
            self.sels[i] = rows.saturating_sub(1);
        }
    }

    // ----------------------------------------------------------- rows

    fn si(&self) -> usize {
        match self.screen {
            Screen::Books => 0,
            Screen::Book => 1,
            Screen::Entry => 2,
        }
    }

    fn sel(&self) -> usize {
        self.sels[self.si()]
    }

    fn set_sel(&mut self, v: usize) {
        let i = self.si();
        self.sels[i] = v;
    }

    fn book_rows(&self) -> Vec<BRow> {
        let mut r = vec![
            BRow::Header("Settings"),
            BRow::Setting(BF::Name),
            BRow::Setting(BF::Description),
            BRow::Setting(BF::Global),
            BRow::Setting(BF::Characters),
            BRow::Setting(BF::ScanDepth),
            BRow::Setting(BF::TokenBudget),
            BRow::Header("Entries"),
        ];
        match &self.cur {
            Some(b) if !b.entries.is_empty() => {
                for i in 0..b.entries.len() {
                    r.push(BRow::Entry(i));
                }
            }
            _ => r.push(BRow::NoEntries),
        }
        r
    }

    fn entry_fields(&self) -> Vec<EF> {
        let place = self
            .cur
            .as_ref()
            .and_then(|b| b.entries.get(self.eidx))
            .map(|e| e.place)
            .unwrap_or(BEFORE);
        let mut v = vec![
            EF::Title,
            EF::Enabled,
            EF::Keys,
            EF::Secondary,
            EF::Logic,
            EF::Constant,
            EF::Case,
            EF::WholeWords,
            EF::Position,
        ];
        if place == DEPTH {
            v.push(EF::Depth);
            v.push(EF::Role);
        }
        v.extend([
            EF::Order,
            EF::ScanDepth,
            EF::Probability,
            EF::UseProbability,
            EF::Sticky,
            EF::Cooldown,
            EF::Delay,
            EF::Groups,
            EF::GroupOverride,
            EF::GroupWeight,
            EF::UseGroupScoring,
            EF::ExcludeRecursion,
            EF::PreventRecursion,
            EF::DelayUntilRecursion,
            EF::Triggers,
            EF::CharacterFilter,
            EF::IgnoreBudget,
            EF::Vectorized,
            EF::Content,
        ]);
        v
    }

    fn row_count(&self) -> usize {
        match self.screen {
            Screen::Books => self.books.len(),
            Screen::Book => self.book_rows().len(),
            Screen::Entry => self.entry_fields().len(),
        }
    }

    fn selectable(&self, i: usize) -> bool {
        match self.screen {
            Screen::Books => i < self.books.len(),
            Screen::Book => matches!(
                self.book_rows().get(i),
                Some(BRow::Setting(_)) | Some(BRow::Entry(_))
            ),
            Screen::Entry => i < self.entry_fields().len(),
        }
    }

    fn move_row(&mut self, dir: i64) {
        let n = self.row_count() as i64;
        let mut r = self.sel() as i64;
        loop {
            r += dir;
            if r < 0 || r >= n {
                return;
            }
            if self.selectable(r as usize) {
                self.set_sel(r as usize);
                self.follow = true;
                return;
            }
        }
    }

    fn first_row(&mut self) {
        let n = self.row_count();
        if let Some(i) = (0..n).find(|i| self.selectable(*i)) {
            self.set_sel(i);
            self.follow = true;
        }
    }

    fn last_row(&mut self) {
        let n = self.row_count();
        if let Some(i) = (0..n).rev().find(|i| self.selectable(*i)) {
            self.set_sel(i);
            self.follow = true;
        }
    }

    fn book_row(&self) -> Option<BRow> {
        self.book_rows().get(self.sels[1]).copied()
    }

    fn field(&self) -> Option<EF> {
        self.entry_fields().get(self.sels[2]).copied()
    }

    // ---------------------------------------------------- list screen

    fn open_book(&mut self, i: usize) {
        let Some(listed) = self.books.get(i).cloned() else {
            return;
        };
        // The file as it is now (the list may be older than a sync). When it
        // cannot be read, the list's copy is not edited instead: saving it
        // would write a book back that another device deleted.
        let (b, disk) = match lorestore::load(&listed.id) {
            Ok(x) => x,
            Err(e) => {
                let msg = self.unreadable(&listed, &e);
                self.reload();
                self.say(msg, true);
                return;
            }
        };
        self.disk = disk;
        self.saved = Some(b.clone());
        self.cur = Some(b);
        self.undo.clear();
        self.screen = Screen::Book;
        self.sels[1] = 1;
        self.scroll = 0;
        self.follow = true;
    }

    /// Back to the list (the open book is dropped, saved or not).
    fn leave_book(&mut self, quit_all: bool) {
        self.cur = None;
        self.saved = None;
        self.undo.clear();
        self.screen = Screen::Books;
        self.scroll = 0;
        self.follow = true;
        self.reload();
        if quit_all {
            self.quit = true;
        }
    }

    fn try_leave(&mut self) {
        if self.dirty() {
            self.modal = Modal::Confirm(Confirm::Leave(false));
        } else {
            self.leave_book(false);
        }
    }

    fn try_quit(&mut self) {
        if self.dirty() {
            self.modal = Modal::Confirm(Confirm::Leave(true));
        } else {
            self.quit = true;
        }
    }

    /// Write the open book. `true` when it is saved.
    fn save(&mut self) -> bool {
        let Some(b) = self.cur.as_mut() else {
            return false;
        };
        match lorestore::save_checked(b, &self.disk) {
            Ok(hash) => {
                self.disk = hash;
                self.saved = self.cur.clone();
                // An entry bigger than the whole token budget can never be
                // added: say so, since nothing else shows it.
                let cpt = crate::config::load()
                    .ok()
                    .and_then(|c| c.chars_per_token)
                    .unwrap_or(3.2);
                let big = self.cur.as_ref().map(|b| b.over_budget(cpt)).unwrap_or(0);
                if big > 0 {
                    self.say(
                        format!(
                            "saved, but {} {} bigger than the token budget and will never be used \
                             (raise the budget, or set it to 0 for the default share of the prompt)",
                            big,
                            if big == 1 { "entry is" } else { "entries are" }
                        ),
                        false,
                    );
                } else {
                    self.say("saved: chats use it from the next reply on", false);
                }
                true
            }
            Err(e) => {
                self.say(format!("could not save: {:#}", e), true);
                false
            }
        }
    }

    /// Space or Enter in the list: switch a book on or off as a whole (off, it
    /// is never used, whatever its own settings say).
    fn toggle_enabled(&mut self) {
        let Some(listed) = self.books.get(self.sels[0]).cloned() else {
            return;
        };
        // Change the file as it is now, not the list's older copy (and not at
        // all when it is gone: that would bring back a deleted book).
        let (mut b, seen) = match lorestore::load(&listed.id) {
            Ok(x) => x,
            Err(e) => {
                let msg = self.unreadable(&listed, &e);
                self.reload();
                self.say(msg, true);
                return;
            }
        };
        b.enabled = !b.enabled;
        match lorestore::save_checked(&mut b, &seen) {
            Ok(_) => {
                let msg = if b.enabled {
                    format!("'{}' is on: used as its settings say", b.name)
                } else {
                    format!("'{}' is off: not used at all", b.name)
                };
                self.reload();
                self.select_book(&b.id);
                self.say(msg, false);
            }
            Err(e) => self.say(format!("could not save: {:#}", e), true),
        }
    }

    fn toggle_entry(&mut self, i: usize) {
        self.change(|b| {
            if let Some(e) = b.entries.get_mut(i) {
                e.enabled = !e.enabled;
            }
        });
    }

    /// Why a book of the list cannot be opened: gone (another device deleted
    /// it) or not readable.
    fn unreadable(&self, listed: &Book, e: &anyhow::Error) -> String {
        if lorestore::disk_hash(&listed.id).is_none() {
            format!(
                "'{}' was deleted somewhere else (another device?): the list is updated",
                listed.name
            )
        } else {
            format!("could not read '{}': {:#}", listed.name, e)
        }
    }

    fn duplicate_book(&mut self) {
        let Some(listed) = self.books.get(self.sels[0]).cloned() else {
            return;
        };
        // The file as it is now, not the list's older copy.
        let mut b = match lorestore::load(&listed.id) {
            Ok((b, _)) => b,
            Err(e) => {
                let msg = self.unreadable(&listed, &e);
                self.reload();
                self.say(format!("could not copy: {}", msg), true);
                return;
            }
        };
        b.id = String::new();
        b.name = format!("{} copy", b.name);
        // A copy starts like any new book: on for nobody. It must not stay on
        // for the original's characters (they would get every entry twice),
        // and it is no copy of a card (`source`), or it would shut that
        // card's own book out of the prompt as well.
        b.enabled = true;
        b.active = false;
        b.characters.clear();
        b.source.clear();
        b.source_hash.clear();
        match lorestore::save(&mut b) {
            Ok(()) => {
                self.reload();
                self.select_book(&b.id);
                self.say(
                    format!(
                        "copied as '{}' (on for nobody yet: open it to choose)",
                        b.name
                    ),
                    false,
                );
            }
            Err(e) => self.say(format!("could not copy: {:#}", e), true),
        }
    }

    fn delete_book(&mut self) {
        let Some(b) = self.books.get(self.sels[0]).cloned() else {
            return;
        };
        match lorestore::delete(&b.id) {
            Ok(()) => {
                self.reload();
                self.say(format!("deleted '{}'", b.name), false);
            }
            Err(e) => self.say(format!("could not delete: {:#}", e), true),
        }
    }

    /// Was the lorebook of this card already copied? Books made here remember
    /// their character, and that is what counts: two characters whose books
    /// share a name are two books.
    fn already_imported(&self, card: &crate::character::Card) -> bool {
        let avatar = card.avatar().to_string();
        self.books.iter().any(|b| b.is_copy_of(&avatar))
    }

    /// `c`: pick a character whose card carries a lorebook that is not in
    /// your lorebooks yet, and copy it.
    fn open_chars(&mut self) {
        let mut found = Vec::new();
        let mut copied = 0;
        for v in crate::charstore::list() {
            let n = v
                .character_book()
                .and_then(|b| b.get("entries"))
                .and_then(|e| e.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if n == 0 {
                continue;
            }
            if self.already_imported(&v) {
                copied += 1;
            } else {
                found.push((v.avatar().to_string(), v.name().to_string(), n));
            }
        }
        if found.is_empty() && copied > 0 {
            self.say(
                "every lorebook in your characters' cards is already copied here",
                false,
            );
        } else if found.is_empty() {
            self.say("none of your characters has a lorebook in its card", true);
        } else {
            self.modal = Modal::Chars(found, 0);
        }
    }

    /// Enter on "On for": every character, each with a switch.
    fn open_toggle(&mut self) {
        let Some(b) = &self.cur else {
            return;
        };
        let mut list: Vec<(String, String)> = crate::charstore::list()
            .iter()
            .map(|v| (v.avatar().to_string(), v.name().to_string()))
            .filter(|(a, _)| !a.is_empty())
            .collect();
        // Names in the book that no card has any more stay in the list, so
        // they can be taken out.
        for c in &b.characters {
            if !list.iter().any(|(a, _)| char_stem(a) == char_stem(c)) {
                list.push((c.clone(), format!("{} (no such card)", c)));
            }
        }
        if list.is_empty() {
            self.say("there are no characters yet", true);
            return;
        }
        let at = list
            .iter()
            .position(|(a, _)| {
                !self.avatar.trim().is_empty() && char_stem(a) == char_stem(&self.avatar)
            })
            .unwrap_or(0);
        self.modal = Modal::Toggle(list, at);
    }

    fn import_character(&mut self, avatar: &str) {
        let result = crate::charstore::get(avatar)
            .and_then(|card| lorestore::from_card(&card, avatar, avatar))
            .and_then(lorestore::add);
        match result {
            Ok(b) => {
                self.reload();
                self.select_book(&b.id);
                self.say(
                    format!(
                        "copied the lorebook of {} as '{}' ({} entries, off: press a to switch it on)",
                        avatar.trim_end_matches(".png"),
                        b.name,
                        b.entries.len()
                    ),
                    false,
                );
            }
            Err(e) => self.say(format!("{:#}", e), true),
        }
    }

    // --------------------------------------------------- text windows

    fn start_edit(&mut self, target: Target, text: String, single: bool, hint: &'static str) {
        let mut m = MultiEdit::open(&self.cfg, text, single);
        // Number windows (scan depth, token budget, entry depth/order)
        // take digits only — a leading `-` only where the number may be
        // negative (entry order). `numeric_target` is the same ruling the
        // paste/accept cleaning below already used.
        m.set_numeric(match numeric_target(target) {
            Some(true) => Some(NumericKind::SignedInt),
            Some(false) => Some(NumericKind::UnsignedInt),
            None => None,
        });
        m.hint = Some(hint);
        // A window that starts empty (a name, a path) is for typing.
        if matches!(target, Target::NewBook | Target::ExportPath(_)) {
            m.input.enter_insert();
        }
        if spell_target(target) {
            self.spell_names();
        }
        if let Some(sp) = self.spell.as_mut() {
            sp.menu = None;
        }
        self.modal = Modal::Edit(Box::new(m), target);
    }

    /// Words the spell checker must accept: the character and the personas,
    /// and what the book itself is about (its name, the titles and the keys
    /// of its entries).
    fn spell_names(&mut self) {
        if self.spell.is_none() {
            return;
        }
        let mut names: Vec<String> = vec![
            self.char_name.clone(),
            self.avatar.trim_end_matches(".png").to_string(),
        ];
        for p in crate::persona::list() {
            names.push(p.name);
            names.push(p.title);
        }
        if let Some(b) = &self.cur {
            names.push(b.name.clone());
            for e in &b.entries {
                names.push(e.name.clone());
                names.extend(e.keys.iter().cloned());
                names.extend(e.secondary.iter().cloned());
            }
        }
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        if let Some(sp) = self.spell.as_mut() {
            sp.checker.set_names(&refs);
        }
    }

    fn begin_export(&mut self, st: bool) {
        let book = match self.screen {
            Screen::Books => self.books.get(self.sels[0]).cloned(),
            _ => self.cur.clone(),
        };
        let Some(b) = book else {
            return;
        };
        let id = crate::store::slug(&b.name, "lorebook", 40);
        let name = if st {
            format!("{}-st.json", id)
        } else {
            format!("{}.json", id)
        };
        let dir = std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| ".".to_string());
        self.start_edit(
            Target::ExportPath(st),
            format!("{}/{}", dir.trim_end_matches('/'), name),
            true,
            "Enter write the file  Esc cancel  (a folder or a new file)",
        );
    }

    fn target_title(&self, t: Target) -> &'static str {
        match t {
            Target::NewBook => "New lorebook: name",
            Target::ExportPath(true) => "Export as SillyTavern World Info",
            Target::ExportPath(false) => "Export as a V2 lorebook",
            Target::Book(BF::Name) => "Name",
            Target::Book(BF::Description) => "Description",
            Target::Book(BF::Characters) => "Characters (comma-separated)",
            Target::Book(BF::ScanDepth) => "Scan depth (messages)",
            Target::Book(BF::TokenBudget) => "Token budget (0 = a quarter of the prompt)",
            Target::Book(BF::Global) => "Lorebook",
            Target::Item(f) => ef_label(f),
        }
    }

    fn begin_book_edit(&mut self, f: BF) {
        let Some(b) = &self.cur else {
            return;
        };
        if f == BF::Characters && b.active {
            self.say(CHARS_OFF, true);
            return;
        }
        let (text, single) = match f {
            BF::Name => (b.name.clone(), true),
            BF::Description => (b.description.clone(), false),
            BF::Characters => {
                self.open_toggle();
                return;
            }
            BF::ScanDepth => (b.scan_depth.to_string(), true),
            BF::TokenBudget => (b.token_budget.to_string(), true),
            BF::Global => {
                self.adjust_book(1);
                return;
            }
        };
        let hint = if single {
            "Enter accept  Esc cancel"
        } else {
            "Ctrl+S accept  :w accept  Esc leaves INSERT, then cancels"
        };
        self.start_edit(Target::Book(f), text, single, hint);
    }

    fn begin_item_edit(&mut self, f: EF) {
        let Some(e) = self.cur.as_ref().and_then(|b| b.entries.get(self.eidx)) else {
            return;
        };
        let (text, single) = match f {
            EF::Title => (e.name.clone(), true),
            EF::Keys => (join_list(&e.keys), true),
            EF::Secondary => (join_list(&e.secondary), true),
            EF::Order => (e.order.to_string(), true),
            EF::Depth => (e.depth.to_string(), true),
            EF::ScanDepth => (
                e.scan_depth.map(|n| n.to_string()).unwrap_or_default(),
                true,
            ),
            EF::Probability => (e.probability.to_string(), true),
            EF::Sticky => (e.sticky.to_string(), true),
            EF::Cooldown => (e.cooldown.to_string(), true),
            EF::Delay => (e.delay.to_string(), true),
            EF::Groups => (join_list(&e.groups), true),
            EF::GroupWeight => (e.group_weight.to_string(), true),
            EF::Triggers => (join_list(&e.triggers), true),
            EF::CharacterFilter => (
                e.character_filter
                    .as_ref()
                    .map(|v| serde_json::to_string(v).unwrap_or_default())
                    .unwrap_or_default(),
                true,
            ),
            EF::Content => (e.content.replace("\r\n", "\n").replace('\r', "\n"), false),
            _ => {
                self.adjust_item(1);
                return;
            }
        };
        let hint = if matches!(f, EF::Keys | EF::Secondary | EF::Groups | EF::Triggers) {
            "Enter accept  Esc cancel  (lists are comma-separated; quote items with commas)"
        } else if f == EF::CharacterFilter {
            "Enter accept  Esc cancel  (JSON object, or empty/off to clear)"
        } else if single {
            "Enter accept  Esc cancel"
        } else {
            "Ctrl+S accept  :w accept  Esc leaves INSERT, then cancels"
        };
        self.start_edit(Target::Item(f), text, single, hint);
    }

    /// A window was accepted. `Err`: the window stays open and says why.
    fn apply_edit(&mut self, target: Target, text: &str) -> Result<(), String> {
        match target {
            Target::Book(f) => self.apply_book(f, text),
            Target::Item(f) => self.apply_item(f, text),
            Target::NewBook => {
                let name = text.trim();
                if name.is_empty() {
                    return Err("a lorebook needs a name".to_string());
                }
                let mut b = Book::new(name);
                lorestore::save(&mut b).map_err(|e| format!("{:#}", e))?;
                self.reload();
                self.select_book(&b.id);
                let i = self.sels[0];
                self.open_book(i);
                self.say("new lorebook: n adds an entry, s saves", false);
                Ok(())
            }
            Target::ExportPath(st) => {
                let book = match self.screen {
                    Screen::Books => self.books.get(self.sels[0]).cloned(),
                    _ => self.cur.clone(),
                };
                let Some(b) = book else {
                    return Ok(());
                };
                let p = lorestore::export_to(&b, text, st).map_err(|e| format!("{:#}", e))?;
                self.say(format!("wrote {}", p.display()), false);
                Ok(())
            }
        }
    }

    fn apply_book(&mut self, f: BF, text: &str) -> Result<(), String> {
        match f {
            BF::Name => {
                let t = text.trim().to_string();
                if t.is_empty() {
                    return Err("a lorebook needs a name".to_string());
                }
                self.change(|b| b.name = t);
            }
            BF::Description => {
                let t = text.trim_end().to_string();
                self.change(|b| b.description = t);
            }
            BF::Characters => {
                let list = split_list(text);
                self.change(|b| b.characters = list);
            }
            BF::ScanDepth => {
                let n = parse_number(text, 0, "scan depth")?;
                self.change(|b| b.scan_depth = n);
            }
            BF::TokenBudget => {
                let n = parse_number(text, 0, "token budget")?;
                self.change(|b| b.token_budget = n);
            }
            BF::Global => {}
        }
        Ok(())
    }

    fn apply_item(&mut self, f: EF, text: &str) -> Result<(), String> {
        match f {
            EF::Title => {
                let t = text.trim().to_string();
                self.change_item(|e| e.name = t);
            }
            EF::Keys => {
                let l = split_list(text);
                self.change_item(|e| e.keys = l);
            }
            EF::Secondary => {
                let l = split_list(text);
                self.change_item(|e| e.secondary = l);
            }
            EF::Order => {
                let n = text
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| "order: a whole number".to_string())?;
                self.change_item(|e| e.order = n);
            }
            EF::Depth => {
                let n = parse_number(text, 0, "depth")?;
                self.change_item(|e| e.depth = n);
            }
            EF::ScanDepth => {
                let t = text.trim();
                let depth = if t.is_empty()
                    || t.eq_ignore_ascii_case("book")
                    || t.eq_ignore_ascii_case("default")
                    || t == "-"
                {
                    None
                } else {
                    Some(parse_number(t, 0, "scan depth")?)
                };
                self.change_item(|e| e.scan_depth = depth);
            }
            EF::Probability => {
                let n = parse_number(text, 0, "probability")?.min(100);
                self.change_item(|e| e.probability = n);
            }
            EF::Sticky => {
                let n = parse_number(text, 0, "sticky")?;
                self.change_item(|e| e.sticky = n);
            }
            EF::Cooldown => {
                let n = parse_number(text, 0, "cooldown")?;
                self.change_item(|e| e.cooldown = n);
            }
            EF::Delay => {
                let n = parse_number(text, 0, "delay")?;
                self.change_item(|e| e.delay = n);
            }
            EF::Groups => {
                let l = split_list(text);
                self.change_item(|e| e.groups = l);
            }
            EF::GroupWeight => {
                let n = parse_number(text, 1, "group weight")?.clamp(1, 1_000_000);
                self.change_item(|e| e.group_weight = n);
            }
            EF::Triggers => {
                let mut list: Vec<String> = Vec::new();
                for item in split_list(text) {
                    let t = item.trim().to_ascii_lowercase();
                    if t.is_empty() || crate::preset::triggers_known(std::slice::from_ref(&t)) {
                        if !t.is_empty() && !list.contains(&t) {
                            list.push(t);
                        }
                    } else {
                        return Err(format!(
                            "unknown trigger '{t}' (expected normal, continue, impersonate, swipe, regenerate, quiet)"
                        ));
                    }
                }
                self.change_item(|e| e.triggers = list);
            }
            EF::CharacterFilter => {
                let t = text.trim();
                let filter = if t.is_empty()
                    || t.eq_ignore_ascii_case("off")
                    || t.eq_ignore_ascii_case("none")
                {
                    None
                } else {
                    let v: serde_json::Value = serde_json::from_str(t)
                        .map_err(|e| format!("character filter: invalid JSON ({e})"))?;
                    if !v.is_object() && !v.is_null() {
                        return Err("character filter: expected a JSON object".to_string());
                    }
                    if v.is_null() {
                        None
                    } else {
                        Some(v)
                    }
                };
                self.change_item(|e| e.character_filter = filter);
            }
            EF::Content => {
                let t = text.to_string();
                self.change_item(|e| e.content = t);
            }
            _ => {}
        }
        Ok(())
    }

    // ------------------------------------------------------ changes

    /// Left / Right on a setting of the book.
    fn adjust_book(&mut self, dir: i64) {
        let Some(BRow::Setting(f)) = self.book_row() else {
            return;
        };
        match f {
            BF::Global => self.change(|b| b.active = !b.active),
            BF::Characters => {
                if self.cur.as_ref().map(|b| b.active).unwrap_or(false) {
                    self.say(CHARS_OFF, true);
                    return;
                }
                if self.avatar.trim().is_empty() {
                    self.say("no character in this chat", true);
                    return;
                }
                let avatar = self.avatar.clone();
                let name = self.char_name.clone();
                let had = self
                    .cur
                    .as_ref()
                    .map(|b| b.has_character(&avatar))
                    .unwrap_or(false);
                self.change(|b| b.toggle_character(&avatar));
                let msg = if had {
                    format!("{} taken out of the list", name)
                } else {
                    format!("{} added: the book is on for this character", name)
                };
                self.say(msg, false);
            }
            BF::ScanDepth => self.change(|b| b.scan_depth = (b.scan_depth + dir).max(0)),
            BF::TokenBudget => {
                self.change(|b| b.token_budget = (b.token_budget + dir * 100).max(0))
            }
            BF::Name | BF::Description => {}
        }
    }

    /// Left / Right on a setting of the entry.
    fn adjust_item(&mut self, dir: i64) {
        let Some(f) = self.field() else {
            return;
        };
        match f {
            EF::Enabled => self.change_item(|e| e.enabled = !e.enabled),
            EF::Logic => self.change_item(|e| step_logic(e, dir)),
            EF::Constant => self.change_item(|e| e.constant = !e.constant),
            EF::Case => self.change_item(|e| e.case_sensitive = !e.case_sensitive),
            EF::Position => self.change_item(|e| {
                e.place = (e.place as i64 + dir).rem_euclid(3) as u8;
            }),
            EF::Role => self.change_item(|e| {
                e.role = (e.role as i64 + dir).rem_euclid(3) as u8;
            }),
            EF::Depth => self.change_item(|e| e.depth = (e.depth + dir).max(0)),
            EF::Order => self.change_item(|e| e.order += dir * 10),
            EF::WholeWords => self.change_item(|e| e.whole_words = !e.whole_words),
            EF::ScanDepth => self.change_item(|e| {
                e.scan_depth = match (e.scan_depth, dir.signum()) {
                    (None, d) if d > 0 => Some(0),
                    (None, _) => None,
                    (Some(0), d) if d < 0 => None,
                    (Some(n), d) => Some((n + d).max(0)),
                }
            }),
            EF::Probability => {
                self.change_item(|e| e.probability = (e.probability + dir).clamp(0, 100))
            }
            EF::UseProbability => self.change_item(|e| e.use_probability = !e.use_probability),
            EF::Sticky => self.change_item(|e| e.sticky = (e.sticky + dir).max(0)),
            EF::Cooldown => self.change_item(|e| e.cooldown = (e.cooldown + dir).max(0)),
            EF::Delay => self.change_item(|e| e.delay = (e.delay + dir).max(0)),
            EF::GroupOverride => self.change_item(|e| e.group_override = !e.group_override),
            EF::GroupWeight => {
                self.change_item(|e| e.group_weight = (e.group_weight + dir).clamp(1, 1_000_000))
            }
            EF::UseGroupScoring => self.change_item(|e| e.use_group_scoring = !e.use_group_scoring),
            EF::ExcludeRecursion => {
                self.change_item(|e| e.exclude_recursion = !e.exclude_recursion)
            }
            EF::PreventRecursion => {
                self.change_item(|e| e.prevent_recursion = !e.prevent_recursion)
            }
            EF::DelayUntilRecursion => {
                self.change_item(|e| e.delay_until_recursion = !e.delay_until_recursion)
            }
            EF::IgnoreBudget => self.change_item(|e| e.ignore_budget = !e.ignore_budget),
            EF::Vectorized => self.change_item(|e| e.vectorized = !e.vectorized),
            EF::Title
            | EF::Keys
            | EF::Secondary
            | EF::Groups
            | EF::Triggers
            | EF::CharacterFilter
            | EF::Content => {}
        }
        // Depth and Role only exist at a depth: the list may have changed.
        self.fix_selection();
    }

    fn new_entry(&mut self) {
        let Some(b) = &self.cur else {
            return;
        };
        let at = match self.book_row() {
            Some(BRow::Entry(i)) => i + 1,
            _ => b.entries.len(),
        };
        self.change(|b| {
            let at = at.min(b.entries.len());
            b.entries.insert(at, Item::new());
        });
        self.open_entry(at);
        self.say("new entry: Enter on a row edits it (Keys, Text ...)", false);
    }

    fn open_entry(&mut self, i: usize) {
        if self
            .cur
            .as_ref()
            .map(|b| i < b.entries.len())
            .unwrap_or(false)
        {
            self.eidx = i;
            self.screen = Screen::Entry;
            self.sels[2] = 0;
            self.scroll = 0;
            self.follow = true;
        }
    }

    fn back_to_book(&mut self) {
        self.screen = Screen::Book;
        // Land on the entry that was open.
        let target = self.eidx;
        if let Some(r) = self
            .book_rows()
            .iter()
            .position(|r| *r == BRow::Entry(target))
        {
            self.sels[1] = r;
        }
        self.scroll = 0;
        self.follow = true;
    }

    fn duplicate_entry(&mut self, i: usize) {
        self.change(|b| {
            if let Some(e) = b.entries.get(i).cloned() {
                b.entries.insert(i + 1, e);
            }
        });
        self.move_row(1);
        self.say("entry copied", false);
    }

    fn delete_entry(&mut self, i: usize) {
        self.change(|b| {
            if i < b.entries.len() {
                b.entries.remove(i);
            }
        });
        self.fix_selection();
        self.say("entry deleted (u undoes)", false);
    }

    // ------------------------------------------------------- events

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c')) {
            self.pending_g = false;
            self.try_quit();
            return;
        }
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::Edit(m, target) => {
                if let Some(m) = self.edit_key(*m, target, k) {
                    self.modal = Modal::Edit(Box::new(m), target);
                }
            }
            Modal::Confirm(what) => self.confirm_key(what, k),
            Modal::Chars(list, i) => self.chars_key(list, i, k),
            Modal::Toggle(list, i) => self.toggle_key(list, i, k),
            Modal::None => self.on_key_plain(k),
        }
    }

    fn edit_key(&mut self, mut m: MultiEdit, target: Target, k: KeyEvent) -> Option<MultiEdit> {
        self.status = None;
        // Tab opens the spelling menu on a misspelled word; with it open the
        // arrows, Tab, Enter and Esc are the menu's.
        if spell_target(target) {
            if let Some(sp) = self.spell.as_mut() {
                if sp.key(&mut m.input, &k) {
                    return Some(m);
                }
            }
        }
        let number = numeric_target(target);
        match multi_edit_key(&mut m, k) {
            EditEnd::Keep => {
                if let Some(neg) = number {
                    clean_number_window(&mut m, neg);
                }
                Some(m)
            }
            EditEnd::Cancel => None,
            EditEnd::Accept(text) => {
                let text = match number {
                    Some(neg) => keep_number(&text, neg),
                    None => text,
                };
                match self.apply_edit(target, &text) {
                    Ok(()) => None,
                    Err(e) => {
                        m.note = Some((e, true));
                        Some(m)
                    }
                }
            }
        }
    }

    fn confirm_key(&mut self, what: Confirm, k: KeyEvent) {
        let choice = confirm_choice(&k);
        match what {
            Confirm::Leave(quit_all) => match choice {
                ConfirmChoice::Yes => {
                    if self.save() {
                        self.leave_book(quit_all);
                    }
                }
                ConfirmChoice::No => self.leave_book(quit_all),
                ConfirmChoice::Cancel if k.code == KeyCode::Char('s') => {
                    if self.save() {
                        self.leave_book(quit_all);
                    }
                }
                ConfirmChoice::Cancel => {}
            },
            Confirm::DeleteBook => {
                if choice == ConfirmChoice::Yes {
                    self.delete_book();
                }
            }
            Confirm::DeleteEntry(i) => {
                if choice == ConfirmChoice::Yes {
                    self.delete_entry(i);
                }
            }
        }
    }

    fn chars_key(&mut self, list: Vec<(String, String, usize)>, mut i: usize, k: KeyEvent) {
        match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
            ListJump::Pending => {
                self.modal = Modal::Chars(list, i);
                return;
            }
            ListJump::First => {
                i = 0;
                self.modal = Modal::Chars(list, i);
                return;
            }
            ListJump::Last => {
                i = list.len().saturating_sub(1);
                self.modal = Modal::Chars(list, i);
                return;
            }
            ListJump::None => {}
        }
        let mut keep = true;
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
            keep = false;
        } else if k.code == KeyCode::Enter {
            if let Some((avatar, _, _)) = list.get(i) {
                let avatar = avatar.clone();
                self.import_character(&avatar);
            }
            keep = false;
        } else {
            nav_selection(&k, &mut i, list.len(), 8, true);
        }
        if keep {
            self.modal = Modal::Chars(list, i);
        }
    }

    fn toggle_key(&mut self, list: Vec<(String, String)>, mut i: usize, k: KeyEvent) {
        match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
            ListJump::Pending => {
                self.modal = Modal::Toggle(list, i);
                return;
            }
            ListJump::First => {
                i = 0;
                self.modal = Modal::Toggle(list, i);
                return;
            }
            ListJump::Last => {
                i = list.len().saturating_sub(1);
                self.modal = Modal::Toggle(list, i);
                return;
            }
            ListJump::None => {}
        }
        let mut keep = true;
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
            keep = false;
        } else if matches!(
            k.code,
            KeyCode::Enter
                | KeyCode::Char(' ')
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Char('h')
                | KeyCode::Char('l')
        ) {
            if let Some((avatar, _)) = list.get(i) {
                let avatar = avatar.clone();
                self.change(|b| b.toggle_character(&avatar));
            }
        } else {
            nav_selection(&k, &mut i, list.len(), 8, true);
        }
        if keep {
            self.modal = Modal::Toggle(list, i);
        }
    }

    /// The keys that move through the rows, on every screen.
    fn nav(&mut self, k: KeyEvent) -> bool {
        match list_jump(&mut self.pending_g, &k, self.cfg.vim_enabled()) {
            ListJump::Pending => return true,
            ListJump::First => {
                self.first_row();
                return true;
            }
            ListJump::Last => {
                self.last_row();
                return true;
            }
            ListJump::None => {}
        }
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::PageUp => (0..8).for_each(|_| self.move_row(-1)),
            KeyCode::PageDown => (0..8).for_each(|_| self.move_row(1)),
            KeyCode::Home => self.first_row(),
            KeyCode::End => self.last_row(),
            _ => return false,
        }
        true
    }

    fn on_key_plain(&mut self, k: KeyEvent) {
        self.status = None;
        if self.nav(k) {
            return;
        }
        match self.screen {
            Screen::Books => self.key_books(k),
            Screen::Book => self.key_book(k),
            Screen::Entry => self.key_entry(k),
        }
    }

    fn key_books(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Right | KeyCode::Char('l') => {
                let i = self.sels[0];
                self.open_book(i);
            }
            KeyCode::Char('n') => self.start_edit(
                Target::NewBook,
                String::new(),
                true,
                "Enter create  Esc cancel",
            ),
            KeyCode::Char('c') => self.open_chars(),
            KeyCode::Enter | KeyCode::Char(' ') => self.toggle_enabled(),
            KeyCode::Char('x') => self.begin_export(false),
            KeyCode::Char('X') => self.begin_export(true),
            KeyCode::Char('D') => self.duplicate_book(),
            KeyCode::Char('d') | KeyCode::Delete if !self.books.is_empty() => {
                self.modal = Modal::Confirm(Confirm::DeleteBook);
            }
            _ => {}
        }
    }

    fn key_book(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.try_leave(),
            KeyCode::Char('s') => {
                self.save();
            }
            KeyCode::Char('u') => self.undo_last(),
            KeyCode::Char('n') => self.new_entry(),
            KeyCode::Char('x') => self.begin_export(false),
            KeyCode::Char('X') => self.begin_export(true),
            KeyCode::Enter => match self.book_row() {
                Some(BRow::Setting(f)) => self.begin_book_edit(f),
                Some(BRow::Entry(i)) => self.toggle_entry(i),
                _ => {}
            },
            KeyCode::Left | KeyCode::Char('h') => self.adjust_book(-1),
            KeyCode::Right | KeyCode::Char('l') => match self.book_row() {
                Some(BRow::Entry(i)) => self.open_entry(i),
                _ => self.adjust_book(1),
            },
            KeyCode::Char(' ') => match self.book_row() {
                Some(BRow::Entry(i)) => self.toggle_entry(i),
                // Space or Enter switches "On for every chat"; on "On for"
                // it opens the list.
                Some(BRow::Setting(BF::Global)) => self.adjust_book(1),
                Some(BRow::Setting(BF::Characters)) => self.begin_book_edit(BF::Characters),
                _ => {}
            },
            KeyCode::Char('D') => {
                if let Some(BRow::Entry(i)) = self.book_row() {
                    self.duplicate_entry(i);
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(BRow::Entry(i)) = self.book_row() {
                    self.modal = Modal::Confirm(Confirm::DeleteEntry(i));
                }
            }
            _ => {}
        }
    }

    fn key_entry(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.back_to_book(),
            KeyCode::Char('s') => {
                self.save();
            }
            KeyCode::Char('u') => self.undo_last(),
            KeyCode::Enter => {
                if let Some(f) = self.field() {
                    self.begin_item_edit(f);
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.adjust_item(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => self.adjust_item(1),
            KeyCode::Tab | KeyCode::BackTab => {
                let n = self.cur.as_ref().map(|b| b.entries.len()).unwrap_or(0);
                if n > 1 {
                    let step = if k.code == KeyCode::Tab { 1 } else { n - 1 };
                    self.eidx = (self.eidx + step) % n;
                    self.fix_selection();
                }
            }
            _ => {}
        }
    }

    fn on_paste(&mut self, s: &str) {
        if let Modal::Edit(m, target) = &mut self.modal {
            if m.input.mode == Mode::Command {
                return;
            }
            if let Some(neg) = numeric_target(*target) {
                let digits = keep_number(s.trim(), neg && m.input.cursor == 0);
                m.input.paste_text(&digits);
                clean_number_window(m, neg);
                return;
            }
            let text = s.replace("\r\n", "\n").replace('\r', "\n");
            if m.single {
                // One line: a pasted line break is a space.
                let one: String = text
                    .chars()
                    .map(|c| if c == '\n' { ' ' } else { c })
                    .filter(|c| !c.is_control())
                    .collect();
                m.input.paste_text(&one);
            } else {
                m.input.paste_text(&text);
            }
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        self.hover = Some(Position::new(m.column, m.row));
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        // A click on a suggestion of the spelling menu picks it.
        if let (Modal::Edit(w, _), Some(sp)) = (&mut self.modal, self.spell.as_mut()) {
            if sp.menu.is_some() {
                if let MouseEventKind::Down(MouseButton::Left) = m.kind {
                    let hit = if sp.area.contains(Position::new(m.column, m.row)) {
                        sp.rows.iter().find(|(y, _)| *y == m.row).map(|&(_, i)| i)
                    } else {
                        None
                    };
                    match hit {
                        Some(i) => sp.accept(&mut w.input, i),
                        None if !sp.area.contains(Position::new(m.column, m.row)) => sp.menu = None,
                        None => {}
                    }
                }
            }
        }
        if let Modal::Edit(edit, _) = &mut self.modal {
            multi_edit_mouse(edit, m);
            return;
        }
        if !matches!(self.modal, Modal::None) {
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll += 3;
            }
            MouseEventKind::Down(MouseButton::Left)
                if self.rows_rect.contains(Position::new(m.column, m.row)) =>
            {
                let r = self.scroll + (m.row - self.rows_rect.y) as usize;
                if r < self.row_count() && self.selectable(r) {
                    // A click selects; a click on the selected row acts on it.
                    let was = self.sel() == r;
                    self.set_sel(r);
                    self.follow = true;
                    self.status = None;
                    if was {
                        self.on_key_plain(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                    }
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------- labels

fn ef_label(f: EF) -> &'static str {
    match f {
        EF::Title => "Title",
        EF::Enabled => "Enabled",
        EF::Keys => "Keys",
        EF::Secondary => "Secondary keys",
        EF::Logic => "Secondary logic",
        EF::Constant => "Always on",
        EF::Case => "Case sensitive",
        EF::WholeWords => "Whole words",
        EF::Position => "Position",
        EF::Depth => "Depth",
        EF::Role => "Role",
        EF::Order => "Order",
        EF::ScanDepth => "Entry scan depth",
        EF::Probability => "Probability %",
        EF::UseProbability => "Use probability",
        EF::Sticky => "Sticky",
        EF::Cooldown => "Cooldown",
        EF::Delay => "Delay",
        EF::Groups => "Inclusion groups",
        EF::GroupOverride => "Group override",
        EF::GroupWeight => "Group weight",
        EF::UseGroupScoring => "Group scoring",
        EF::ExcludeRecursion => "Exclude recursion",
        EF::PreventRecursion => "Prevent recursion",
        EF::DelayUntilRecursion => "Delay until recursion",
        EF::Triggers => "Triggers",
        EF::CharacterFilter => "Character filter",
        EF::IgnoreBudget => "Ignore budget",
        EF::Vectorized => "Vectorized",
        EF::Content => "Text",
    }
}

fn ef_help(f: EF) -> &'static str {
    match f {
        EF::Title => "Just a name so you can tell entries apart in the list. The model never sees it.",
        EF::Enabled => "Off: the entry stays in the book but is never used. Handy to pause one without deleting it.",
        EF::Keys => "Trigger words, separated by commas. If any of them appears in the latest messages, this entry's text is added to the prompt. Plain words only.",
        EF::Secondary => "Extra words, separated by commas. 'Secondary logic' decides how they count; they are ignored while it is off.",
        EF::Logic => "How Secondary keys count once a Key matched. Off: ignored. Needs any one / every one: they must appear. Blocked if any / all appear: they stop the entry.",
        EF::Constant => "On: the entry is sent every time, whatever is said. Keys are ignored.",
        EF::Case => "Off (default): 'Dragon' and 'dragon' both match. On: capital letters must match exactly. Applies to Keys and Secondary keys.",
        EF::WholeWords => "On: a one-word key only matches as a whole word (SillyTavern matchWholeWords).",
        EF::Position => "Where the text goes: before or after the character's description, or inside the chat history among the messages.",
        EF::Depth => "Only for 'in the chat'. How many messages from the end the text is placed. 0 = after the last message, 1 = just before it.",
        EF::Role => "Only for 'in the chat'. Who the text appears to be said by: system (a note), user, or assistant (the character).",
        EF::Order => "Decides the sequence in the prompt: the lowest number comes first. If the token budget runs out, the highest numbers are kept.",
        EF::ScanDepth => "Per-entry scan depth; empty uses the book's scan depth. Enter a whole number or empty for the book.",
        EF::Probability => "Percent chance (0-100) when Use probability is on, after matching keys and any inclusion group.",
        EF::UseProbability => "On: roll Probability before the entry activates.",
        EF::Sticky => "Once triggered, stays active for this many further messages without its key.",
        EF::Cooldown => "Blocked for this many messages after the sticky window ends.",
        EF::Delay => "Only eligible once the chat has at least this many messages.",
        EF::Groups => "Inclusion group names, comma-separated: only one entry per shared group activates.",
        EF::GroupOverride => "On: the highest Order in the group wins instead of a weighted random pick.",
        EF::GroupWeight => "Weight (1+) for the weighted random pick when several group members match.",
        EF::UseGroupScoring => "On: first keep only members with the most matched keys, then pick.",
        EF::ExcludeRecursion => "On: this entry is not activated by text another lore entry added.",
        EF::PreventRecursion => "On: this entry's text does not trigger further entries.",
        EF::DelayUntilRecursion => "On: only activates during a recursive pass, not on the direct match.",
        EF::Triggers => "Generation modes this entry is limited to (normal, continue, impersonate, swipe, regenerate, quiet); empty = all.",
        EF::CharacterFilter => "SillyTavern character/tag/persona filter JSON; empty or off clears it.",
        EF::IgnoreBudget => "On: always kept even when it pushes the book's token budget over.",
        EF::Vectorized => "On: eligible for embedding/semantic matching (SillyTavern vectorized).",
        EF::Content => "The text that is added to the prompt when the entry is used. {{char}} and {{user}} become the names. Enter to edit.",
    }
}

fn bf_label(f: BF) -> &'static str {
    match f {
        BF::Name => "Name",
        BF::Description => "Description",
        BF::Global => "On for every chat",
        BF::Characters => "On for",
        BF::ScanDepth => "Scan depth",
        BF::TokenBudget => "Token budget",
    }
}

fn bf_help(f: BF, char_name: &str, active: bool) -> String {
    match f {
        BF::Name => "The name shown in the list of lorebooks.".to_string(),
        BF::Description => "A note for yourself about this book. The model never sees it.".to_string(),
        BF::Global => "On: the book is used in every chat with every character. Off: only for the characters chosen below. Left / Right switches it.".to_string(),
        BF::Characters if active => {
            "Disabled: the book is already on for every chat. Switch 'On for every chat' off to choose characters.".to_string()
        }
        BF::Characters => format!(
            "Characters this book is also used for, even when it is not on for everyone. Enter: pick from a list. Left / Right: add or remove {}.",
            if char_name.is_empty() { "this chat's character" } else { char_name }
        ),
        BF::ScanDepth => "How many of the latest messages are searched for trigger words. Higher finds older mentions. Left / Right: 1, Enter: type a number.".to_string(),
        BF::TokenBudget => "The most text (in tokens) the book may add to one prompt. 0 = a quarter of the prompt. Left / Right: 100, Enter: type a number.".to_string(),
    }
}

fn place_text(e: &Item) -> String {
    match e.place {
        AFTER => "after the character".to_string(),
        DEPTH => "in the chat".to_string(),
        _ => "before the character".to_string(),
    }
}

fn role_text(role: u8) -> &'static str {
    match role {
        1 => "user",
        2 => "assistant",
        _ => "system",
    }
}

/// The choices of the "Secondary logic" row, in the order Left / Right goes
/// through them: (secondary keys used, SillyTavern's `selectiveLogic`).
const LOGIC_STEPS: [(bool, u8); 5] = [(false, 0), (true, 0), (true, 3), (true, 2), (true, 1)];

fn logic_index(e: &Item) -> usize {
    LOGIC_STEPS
        .iter()
        .position(|(on, l)| *on == e.selective && (!e.selective || *l == e.logic))
        .unwrap_or(0)
}

fn step_logic(e: &mut Item, dir: i64) {
    let n = LOGIC_STEPS.len() as i64;
    let (on, l) = LOGIC_STEPS[(logic_index(e) as i64 + dir.signum()).rem_euclid(n) as usize];
    e.selective = on;
    e.logic = l;
}

fn logic_text(e: &Item) -> &'static str {
    match LOGIC_STEPS[logic_index(e)] {
        (false, _) => "off (secondary keys ignored)",
        (true, 3) => "needs every one of them",
        (true, 2) => "blocked if any of them appears",
        (true, 1) => "blocked if all of them appear",
        _ => "needs any one of them",
    }
}

fn on_off(b: bool) -> &'static str {
    if b {
        "[x] on"
    } else {
        "[ ] off"
    }
}

/// A single line of what a text holds (a line break shows as `↵`).
fn one_line(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', " \u{21b5} ")
}

// ----------------------------------------------------------------- drawing

/// A row: `label` and `value`, the label in a column; the selected row is
/// drawn as a bar.
fn pair_line(
    label: &str,
    label_w: usize,
    value: &str,
    empty: bool,
    selected: bool,
    width: usize,
) -> Line<'static> {
    // The selected row gets the shared highlighted-row background.
    let label_txt = format!("{:<w$}", clip(label, label_w), w = label_w);
    let v = clip(value, width.saturating_sub(label_w + 4));
    let label_style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    let vs = if empty {
        Style::default().fg(theme::muted())
    } else {
        Style::default()
    };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(label_txt, label_style),
        Span::styled(" ", Style::default()),
        Span::styled(v, vs),
    ])
}

/// Like [`pair_line`], but the value is prose text: macros and prose colours
/// are drawn while editing or previewing a lorebook entry's text.
fn pair_line_prose(
    label: &str,
    label_w: usize,
    value: &str,
    empty: bool,
    selected: bool,
    width: usize,
) -> Line<'static> {
    let label_txt = format!("{:<w$}", clip(label, label_w), w = label_w);
    let v = clip(value, width.saturating_sub(label_w + 4));
    let label_style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    let base = if empty {
        Style::default().fg(theme::muted())
    } else {
        Style::default()
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(label_txt, label_style),
        Span::styled(" ", Style::default()),
    ];
    let chars: Vec<char> = v.chars().collect();
    let styles = crate::ui::text_styles(&chars);
    let mut buf = String::new();
    let mut cur = base;
    for (c, st) in chars.into_iter().zip(styles) {
        let st = base.patch(st);
        if !buf.is_empty() && st != cur {
            spans.push(Span::styled(std::mem::take(&mut buf), cur));
        }
        cur = st;
        buf.push(c);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur));
    }
    Line::from(spans)
}

impl Tui {
    fn books_line(&self, i: usize, width: usize) -> Line<'static> {
        let b = &self.books[i];
        let selected = i == self.sels[0];
        let mark = if b.enabled { "[x]" } else { "[ ]" };
        // Columns: indent, enabled, name, entry count, scope.
        let name_w = (width / 2).clamp(8, 32);
        let mark_style = if b.enabled {
            Style::default().fg(theme::success())
        } else {
            Style::default().fg(theme::muted())
        };
        let name_style = if selected {
            Style::default().add_modifier(Modifier::BOLD)
        } else if b.enabled {
            Style::default()
        } else {
            Style::default().fg(theme::muted())
        };
        let mut scope = b.scope();
        if self.outdated.contains(&b.id) {
            scope.push_str("  (card changed)");
        }
        let rest = format!(
            "{:>4} {}  {}",
            b.entries.len(),
            if b.entries.len() == 1 {
                "entry"
            } else {
                "entries"
            },
            scope
        );
        let _ = width;
        Line::from(vec![
            Span::raw("  "),
            Span::styled(mark, mark_style),
            Span::raw(" "),
            Span::styled(
                format!("{:<nw$}", clip(&b.name, name_w), nw = name_w),
                name_style,
            ),
            Span::styled(format!(" {rest}"), Style::default().fg(theme::muted())),
        ])
    }

    fn book_setting_value(&self, f: BF, b: &Book) -> (String, bool) {
        match f {
            BF::Name => (b.name.clone(), false),
            BF::Description => {
                let s = one_line(&b.description);
                if s.trim().is_empty() {
                    ("(empty)".to_string(), true)
                } else {
                    (s, false)
                }
            }
            BF::Global => (on_off(b.active).to_string(), false),
            BF::Characters => {
                if b.active {
                    ("(not needed: on for every chat)".to_string(), true)
                } else if b.characters.is_empty() {
                    ("(none)".to_string(), true)
                } else {
                    (join_list(&b.characters), false)
                }
            }
            BF::ScanDepth => (arrows(&format!("{} latest messages", b.scan_depth)), false),
            BF::TokenBudget => {
                if b.token_budget == 0 {
                    (arrows("0 (default share)"), false)
                } else {
                    (arrows(&format!("{} tokens", b.token_budget)), false)
                }
            }
        }
    }

    fn book_line(&self, r: BRow, idx: usize, width: usize) -> Line<'static> {
        let Some(b) = &self.cur else {
            return Line::from("");
        };
        let selected = idx == self.sels[1];
        match r {
            BRow::Header(h) => Line::from(Span::styled(
                h.to_string(),
                Style::default()
                    .fg(theme::muted())
                    .add_modifier(Modifier::BOLD),
            )),
            BRow::Setting(f) => {
                let (v, empty) = self.book_setting_value(f, b);
                if f == BF::Description {
                    pair_line_prose(bf_label(f), 18, &v, empty, selected, width)
                } else {
                    pair_line(bf_label(f), 18, &v, empty, selected, width)
                }
            }
            BRow::NoEntries => Line::from(Span::styled(
                "(no entries: n adds one)".to_string(),
                Style::default().fg(theme::muted()),
            )),
            BRow::Entry(i) => {
                let Some(e) = b.entries.get(i) else {
                    return Line::from("");
                };
                let mark = if e.enabled { "[x]" } else { "[ ]" };
                let tag = if e.constant {
                    "always".to_string()
                } else {
                    match e.place {
                        AFTER => "after".to_string(),
                        DEPTH => format!("depth {}", e.depth),
                        _ => "before".to_string(),
                    }
                };
                let label_w = (width / 3).clamp(10, 28);
                let keys_w = width.saturating_sub(label_w + tag.chars().count() + 12);
                let mark_style = if e.enabled {
                    Style::default().fg(theme::success())
                } else {
                    Style::default().fg(theme::muted())
                };
                let label_style = if selected {
                    Style::default().add_modifier(Modifier::BOLD)
                } else if e.enabled {
                    Style::default()
                } else {
                    Style::default().fg(theme::muted())
                };
                let rest_style = Style::default().fg(theme::muted());
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(mark, mark_style),
                    Span::raw(" "),
                    Span::styled(
                        format!("{:<lw$}", clip(&e.label(), label_w), lw = label_w),
                        label_style,
                    ),
                    Span::styled("  ", rest_style),
                    Span::styled(
                        format!("{:<kw$}", clip(&e.keys.join(", "), keys_w), kw = keys_w),
                        rest_style,
                    ),
                    Span::styled(format!("  {tag}"), rest_style),
                ])
            }
        }
    }

    fn field_line(&self, f: EF, idx: usize, width: usize) -> Line<'static> {
        let Some(e) = self.cur.as_ref().and_then(|b| b.entries.get(self.eidx)) else {
            return Line::from("");
        };
        let (v, empty) = match f {
            EF::Title => (e.name.clone(), e.name.trim().is_empty()),
            EF::Enabled => (on_off(e.enabled).to_string(), false),
            EF::Keys => (join_list(&e.keys), e.keys.is_empty()),
            EF::Secondary => (join_list(&e.secondary), e.secondary.is_empty()),
            EF::Logic => (arrows(logic_text(e)), false),
            EF::Constant => (on_off(e.constant).to_string(), false),
            EF::Case => (on_off(e.case_sensitive).to_string(), false),
            EF::WholeWords => (on_off(e.whole_words).to_string(), false),
            EF::Position => (arrows(&place_text(e)), false),
            EF::Depth => (arrows(&format!("{} messages from the end", e.depth)), false),
            EF::Role => (arrows(role_text(e.role)), false),
            EF::Order => (arrows(&e.order.to_string()), false),
            EF::ScanDepth => (
                arrows(
                    &e.scan_depth
                        .map(|n| format!("{n} messages"))
                        .unwrap_or_else(|| "book default".to_string()),
                ),
                false,
            ),
            EF::Probability => (arrows(&e.probability.to_string()), false),
            EF::UseProbability => (on_off(e.use_probability).to_string(), false),
            EF::Sticky => (arrows(&e.sticky.to_string()), false),
            EF::Cooldown => (arrows(&e.cooldown.to_string()), false),
            EF::Delay => (arrows(&e.delay.to_string()), false),
            EF::Groups => (join_list(&e.groups), e.groups.is_empty()),
            EF::GroupOverride => (on_off(e.group_override).to_string(), false),
            EF::GroupWeight => (arrows(&e.group_weight.to_string()), false),
            EF::UseGroupScoring => (on_off(e.use_group_scoring).to_string(), false),
            EF::ExcludeRecursion => (on_off(e.exclude_recursion).to_string(), false),
            EF::PreventRecursion => (on_off(e.prevent_recursion).to_string(), false),
            EF::DelayUntilRecursion => (on_off(e.delay_until_recursion).to_string(), false),
            EF::Triggers => (
                if e.triggers.is_empty() {
                    "all modes".to_string()
                } else {
                    join_list(&e.triggers)
                },
                false,
            ),
            EF::CharacterFilter => (
                e.character_filter
                    .as_ref()
                    .map(|v| one_line(&serde_json::to_string(v).unwrap_or_default()))
                    .unwrap_or_else(|| "off".to_string()),
                false,
            ),
            EF::IgnoreBudget => (on_off(e.ignore_budget).to_string(), false),
            EF::Vectorized => (on_off(e.vectorized).to_string(), false),
            EF::Content => (one_line(&e.content), e.content.trim().is_empty()),
        };
        let v = if empty && v.is_empty() {
            "(empty)".to_string()
        } else {
            v
        };
        let selected = idx == self.sels[2];
        if f == EF::Content {
            pair_line_prose(ef_label(f), 22, &v, empty, selected, width)
        } else {
            pair_line(ef_label(f), 22, &v, empty, selected, width)
        }
    }

    /// The text under the list: the description of the selected book, or the
    /// text of the selected entry.
    fn detail(&self) -> String {
        match self.screen {
            Screen::Books => self
                .books
                .get(self.sels[0])
                .map(|b| {
                    let mut t = if b.description.trim().is_empty() {
                        String::new()
                    } else {
                        b.description.clone()
                    };
                    if self.outdated.contains(&b.id) {
                        let note = format!(
                            "The lorebook in {}'s card has changed since this copy was made. \
                             The copy is still what is used. To take over the card's version: \
                             d deletes this copy, then c copies the card's book again.",
                            b.source
                        );
                        t = if t.is_empty() {
                            note
                        } else {
                            format!("{}\n\n{}", note, t)
                        };
                    }
                    t
                })
                .unwrap_or_default(),
            Screen::Book => match (self.book_row(), &self.cur) {
                (Some(BRow::Entry(i)), Some(b)) => b
                    .entries
                    .get(i)
                    .map(|e| e.content.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            },
            Screen::Entry => self
                .cur
                .as_ref()
                .and_then(|b| b.entries.get(self.eidx))
                .map(|e| e.content.clone())
                .unwrap_or_default(),
        }
    }

    fn help(&self) -> String {
        match self.screen {
            Screen::Books => match self.books.get(self.sels[0]) {
                Some(b) => format!(
                    "[x] used as its settings say, [ ] never used.  {}: {} of {} entries can fire.",
                    b.name,
                    b.usable_count(),
                    b.entries.len()
                ),
                None => "A lorebook adds text to the prompt when its keys show up in the chat."
                    .to_string(),
            },
            Screen::Book => match self.book_row() {
                Some(BRow::Setting(f)) => bf_help(
                    f,
                    &self.char_name,
                    self.cur.as_ref().map(|b| b.active).unwrap_or(false),
                ),
                Some(BRow::Entry(_)) => {
                    "Enter or Space switches the entry on / off, \u{2192} opens it, D copies it, d deletes it."
                        .to_string()
                }
                _ => String::new(),
            },
            Screen::Entry => self
                .field()
                .map(|f| ef_help(f).to_string())
                .unwrap_or_default(),
        }
    }
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    let detail_h: u16 = if area.height >= 22 { 3 } else { 0 };
    let help_h: u16 = if area.height >= 14 { 2 } else { 1 };
    let chunks = Layout::vertical([
        Constraint::Length(1),        // header
        Constraint::Length(1),        // breathing room under the header
        Constraint::Min(3),           // body
        Constraint::Length(detail_h), // selected entry/book preview
        Constraint::Length(help_h),   // help line
        Constraint::Length(1),        // breathing room above the footer
        Constraint::Length(1),        // footer
    ])
    .split(area);

    // ---- quiet header: breadcrumb left, count/status right
    let bold = Style::default()
        .fg(theme::fg())
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(theme::muted());
    let mut title: Vec<Span<'static>> = vec![Span::styled(" Lorebooks", bold)];
    if let Some(badge) = t.embedding_badge {
        title.push(Span::styled(
            format!("  \u{b7} {badge}"),
            Style::default().fg(theme::accent()),
        ));
    }
    let right_text = match (t.screen, &t.cur) {
        (Screen::Book, Some(b)) => {
            title.push(Span::styled(" / ", dim));
            title.push(Span::styled(
                clip(&b.name, area.width.saturating_sub(24) as usize),
                bold,
            ));
            format!(
                "{} {} ",
                b.entries.len(),
                if b.entries.len() == 1 {
                    "entry"
                } else {
                    "entries"
                }
            )
        }
        (Screen::Entry, Some(b)) => {
            let label = b.entries.get(t.eidx).map(|e| e.label()).unwrap_or_default();
            title.push(Span::styled(" / ", dim));
            title.push(Span::styled(clip(&b.name, 20), bold));
            title.push(Span::styled(" / ", dim));
            title.push(Span::styled(clip(&label, 24), bold));
            format!("{} / {} ", t.eidx + 1, b.entries.len())
        }
        _ => format!(
            "{} {} ",
            t.books.len(),
            if t.books.len() == 1 { "book" } else { "books" }
        ),
    };
    if t.dirty() {
        title.push(Span::styled(
            "  \u{b7} unsaved",
            Style::default().fg(theme::warning()),
        ));
    }
    let right = (!right_text.trim().is_empty())
        .then(|| Span::styled(right_text, Style::default().fg(theme::muted())));
    render_status_line(f, chunks[0], title, right);

    // ---- rows: plain list, no frame, one column inset
    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    t.rows_rect = inner;

    let h = inner.height as usize;
    let w = inner.width as usize;
    let count = t.row_count();
    let selected = t.sel();
    let mut first = selected;
    // Keep the heading of the group in view too.
    if t.screen == Screen::Book && first > 0 {
        if let Some(BRow::Header(_)) = t.book_rows().get(first - 1) {
            first -= 1;
        }
    }
    keep_row_visible(t.follow, &mut t.scroll, selected, first, count, h);
    let end = (t.scroll + h).min(count);
    let modal_open = matches!(t.modal, Modal::None);
    let mut draw_rows: Vec<(usize, Line<'static>)> = Vec::new();
    match t.screen {
        Screen::Books => {
            if t.books.is_empty() {
                let lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "No lorebooks yet.".to_string(),
                        Style::default().fg(theme::muted()),
                    )),
                    Line::from(Span::styled(
                        "n  write a new one".to_string(),
                        Style::default().fg(theme::muted()),
                    )),
                    Line::from(Span::styled(
                        "  c  copy the lorebook that is inside a character's card".to_string(),
                        Style::default().fg(theme::muted()),
                    )),
                ];
                f.render_widget(Paragraph::new(lines), inner);
            } else {
                for i in t.scroll..end {
                    draw_rows.push((i, t.books_line(i, w)));
                }
            }
        }
        Screen::Book => {
            let rows = t.book_rows();
            for i in t.scroll..end {
                if let Some(r) = rows.get(i) {
                    draw_rows.push((i, t.book_line(*r, i, w)));
                }
            }
        }
        Screen::Entry => {
            let fields = t.entry_fields();
            for i in t.scroll..end {
                if let Some(fl) = fields.get(i) {
                    draw_rows.push((i, t.field_line(*fl, i, w)));
                }
            }
        }
    }
    for (i, line) in draw_rows {
        let y = inner.y + (i - t.scroll) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let clickable = modal_open && t.selectable(i);
        let mut button = Button::row(line)
            .selected(clickable && i == selected)
            .hovered(clickable && is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }

    // ---- the text of the selected entry / the book's description
    if detail_h > 0 {
        let text = t.detail();
        if !text.trim().is_empty() {
            let area = Rect::new(
                chunks[3].x + 1,
                chunks[3].y,
                chunks[3].width.saturating_sub(2),
                chunks[3].height,
            );
            let lines = crate::ui::text_preview_rows(
                &text,
                area.width as usize,
                Style::default().fg(theme::soft()),
                &[],
            );
            f.render_widget(Paragraph::new(lines), area);
        }
    }

    // ---- help line
    f.render_widget(
        Paragraph::new(format!(" {}", t.help()))
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(theme::muted())),
        chunks[4],
    );

    // ---- footer: question, message or key hints
    let footer = chunks[6];
    let question = match &t.modal {
        Modal::Confirm(Confirm::Leave(_)) => {
            Some(" Save changes? [y] save and leave  [n] discard  [any] cancel".to_string())
        }
        Modal::Confirm(Confirm::DeleteBook) => t
            .books
            .get(t.sels[0])
            .map(|b| format!(" Delete '{}' for good? [y/N]", b.name)),
        Modal::Confirm(Confirm::DeleteEntry(_)) => Some(" Delete this entry? [y/N]".to_string()),
        _ => None,
    };
    if let Some(q) = question {
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(&q, area.width as usize),
                Style::default().fg(theme::warning()),
            )),
            footer,
        );
    } else if let Some((msg, err)) = &t.status {
        let color = if *err {
            theme::error()
        } else {
            theme::success()
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", clip(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            footer,
        );
    } else if !t.problems.is_empty() && t.screen == Screen::Books {
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(
                    " could not read: {}",
                    clip(
                        &t.problems.join("; "),
                        area.width.saturating_sub(18) as usize
                    )
                ),
                Style::default().fg(theme::error()),
            )),
            footer,
        );
    } else {
        let hints = match t.screen {
            Screen::Books => " \u{2191}\u{2193} select  Enter/Space on/off  \u{2192} open  n new  c from card  D copy  x/X export  d delete  q quit",
            Screen::Book => " \u{2191}\u{2193} select  Enter edit/on-off  Space on/off  \u{2192} open  n new  d delete  u undo  s save  q back",
            Screen::Entry => " \u{2191}\u{2193} select  Enter edit  \u{2190}\u{2192} change  Tab next entry  u undo  s save  q back",
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                clip(hints, area.width as usize),
                Style::default().fg(theme::muted()),
            )),
            footer,
        );
    }

    // ---- text window
    let target = if let Modal::Edit(_, tg) = &t.modal {
        Some(*tg)
    } else {
        None
    };
    if let Some(tg) = target {
        let title = t.target_title(tg);
        if let Modal::Edit(m, _) = &mut t.modal {
            match t.spell.as_mut() {
                Some(sp) if spell_target(tg) => {
                    sp.area = Rect::default();
                    sp.rows.clear();
                    let marks = sp.marks(&m.input);
                    // Multi-line fields (description, content) edit
                    // full-screen; one-line fields keep the modal window.
                    let (cursor, _) = if m.single {
                        draw_multi_marked(f, area, title, m, &marks)
                    } else {
                        crate::fmttui::draw_multi_full_marked(f, area, title, m, &marks)
                    };
                    // The suggestions sit at the text cursor.
                    if let (Some(menu), Some((cx, cy))) = (sp.menu.as_ref(), cursor) {
                        if let Some((rect, hits)) =
                            place_spell_menu(f, menu, SpellPlace::At(cx, cy), t.hover)
                        {
                            sp.area = rect;
                            sp.rows = hits;
                        }
                    }
                }
                _ => {
                    if m.single {
                        draw_multi(f, area, title, m);
                    } else {
                        crate::fmttui::draw_multi_full(f, area, title, m);
                    }
                }
            }
        }
    }

    // ---- "On for": every character with a switch
    if let Modal::Toggle(list, sel) = &t.modal {
        let book = t.cur.as_ref();
        let rect = centered(area, 60, (list.len() as u16 + 4).min(area.height));
        modal_backdrop(f, area);
        let inner = screen_panel(f, rect, "On for", true);
        let inner_w = inner.width as usize;
        // One row of the window is the hint under the list.
        let vis = (inner.height as usize).saturating_sub(1).max(1);
        let start = if *sel >= vis { *sel + 1 - vis } else { 0 };
        let mut shown = 0usize;
        for (k, (i, (avatar, name))) in list.iter().enumerate().skip(start).take(vis).enumerate() {
            let on = book.map(|b| b.has_character(avatar)).unwrap_or(false);
            let style = if i == *sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else if on {
                Style::default()
            } else {
                Style::default().fg(theme::muted())
            };
            let line = Line::from(Span::styled(
                clip(
                    &format!("  {} {}", if on { "[x]" } else { "[ ]" }, name),
                    inner_w,
                ),
                style,
            ));
            let mut button = Button::row(line).selected(i == *sel);
            button.render(f, Rect::new(inner.x, inner.y + k as u16, inner.width, 1));
            shown = k + 1;
        }
        let hint_y = inner.y + shown as u16;
        if hint_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    clip(
                        " Enter / Space switch  \u{2191}\u{2193} select  Esc done",
                        inner_w,
                    ),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
    }

    // ---- characters with a lorebook
    if let Modal::Chars(list, sel) = &t.modal {
        let rect = centered(area, 70, list.len() as u16 + 4);
        modal_backdrop(f, area);
        let inner = screen_panel(f, rect, "Lorebook of a character", true);
        let inner_w = inner.width as usize;
        let vis = (inner.height as usize).saturating_sub(1).max(1);
        let start = if *sel >= vis { *sel + 1 - vis } else { 0 };
        let mut shown = 0usize;
        for (k, (i, (_, name, n))) in list.iter().enumerate().skip(start).take(vis).enumerate() {
            let style = if i == *sel {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let line = Line::from(Span::styled(
                clip(&format!("  {:<30} {} entries", clip(name, 30), n), inner_w),
                style,
            ));
            let mut button = Button::row(line).selected(i == *sel);
            button.render(f, Rect::new(inner.x, inner.y + k as u16, inner.width, 1));
            shown = k + 1;
        }
        let hint_y = inner.y + shown as u16;
        if hint_y < inner.y + inner.height {
            f.render_widget(
                Paragraph::new(Span::styled(
                    clip(" Enter copy it as a lorebook  Esc cancel", inner_w),
                    Style::default().fg(theme::muted()),
                )),
                Rect::new(inner.x, hint_y, inner.width, 1),
            );
        }
    }
}

// ------------------------------------------------------------------- entry

/// Open the manager in the chat's own terminal and run it until it is quit.
/// `avatar` / `char_name`: the character of the chat it was opened from.
/// Whatever was saved is in `~/.config/tarpi/lorebooks/` when this returns.
/// The `/lore` manager as a screen state: owned by the
/// main loop, which draws it and routes events to it. The spell-check
/// underline refresh that used to wake this loop on a timer now happens
/// on the loop's tick (see `on_tick`).
pub(crate) struct LoreScreen {
    t: Tui,
    /// A mouse press landed in the open text window (phone keyboard handoff).
    tap_keyboard: bool,
}

impl LoreScreen {
    pub fn new(cfg: &Input, avatar: &str, char_name: &str, spellcheck: bool) -> LoreScreen {
        let mut t = Tui::new(cfg, avatar, char_name);
        t.embedding_badge = crate::embeddings::load_config().lorebook_indicator();
        t.spell = spellcheck.then(LoreSpell::new);
        if !t.problems.is_empty() {
            let msg = format!("could not read: {}", t.problems.join("; "));
            t.say(msg, true);
        } else if t.books.is_empty() {
            t.say(
                "no lorebooks yet: n writes one, c copies a card's (import one with /import)",
                false,
            );
        }
        LoreScreen {
            t,
            tap_keyboard: false,
        }
    }

    pub fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            if let Modal::Edit(edit, _) = &self.t.modal {
                if multi_edit_tap_text(edit, m) {
                    self.tap_keyboard = true;
                }
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.t.on_key(k),
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => self.t.on_paste(&s),
            _ => {}
        }
        // A yank in the text window (`<leader>y`, or a mouse selection
        // released there) goes to the system clipboard.
        if let Modal::Edit(edit, _) = &mut self.t.modal {
            return edit.clipboard.take();
        }
        None
    }

    /// The loop tick while this screen is open: draw refreshes the
    /// spell-check underline (the old modal loop timed out per-word).
    pub fn on_tick(&mut self) {}

    /// Whether a mouse press hit the open text window since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn draw(&mut self, f: &mut Frame) {
        draw(f, &mut self.t);
    }

    pub fn is_done(&self) -> bool {
        self.t.quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A manager with one open book (nothing is written to disk).
    fn open() -> Tui {
        let mut t = Tui::new(&Input::default(), "Tarpi.png", "Tarpi");
        let b = Book::new("Test");
        t.saved = Some(b.clone());
        t.cur = Some(b);
        t.screen = Screen::Book;
        t.sels[1] = 1;
        t
    }

    #[test]
    fn a_change_is_unsaved_until_it_is_undone() {
        let mut t = open();
        assert!(!t.dirty());
        t.apply_book(BF::Name, " Realm ").unwrap();
        assert_eq!(t.cur.as_ref().unwrap().name, "Realm");
        assert!(t.dirty());
        t.undo_last();
        assert!(!t.dirty());
        // The same value again is not a change.
        t.apply_book(BF::Name, "Test").unwrap();
        assert!(!t.dirty());
    }

    #[test]
    fn numbers_must_be_numbers() {
        let mut t = open();
        assert!(t.apply_book(BF::ScanDepth, "x").is_err());
        assert!(t.apply_book(BF::TokenBudget, "-3").is_err());
        t.apply_book(BF::ScanDepth, " 7 ").unwrap();
        assert_eq!(t.cur.as_ref().unwrap().scan_depth, 7);
        assert!(t.apply_book(BF::Name, "  ").is_err());
    }

    #[test]
    fn entries_are_added_edited_and_deleted() {
        let mut t = open();
        t.change(|b| b.entries.push(Item::new()));
        t.eidx = 0;
        t.apply_item(EF::Keys, "dragon, , wyrm").unwrap();
        t.apply_item(EF::Content, "Hoards.").unwrap();
        t.apply_item(EF::Order, "-5").unwrap();
        assert!(t.apply_item(EF::Order, "x").is_err());
        assert!(t.apply_item(EF::Depth, "-1").is_err());
        let e = &t.cur.as_ref().unwrap().entries[0];
        assert_eq!(e.keys, vec!["dragon", "wyrm"]);
        assert_eq!((e.content.as_str(), e.order), ("Hoards.", -5));
        t.delete_entry(0);
        assert!(t.cur.as_ref().unwrap().entries.is_empty());
        t.undo_last();
        assert_eq!(t.cur.as_ref().unwrap().entries.len(), 1);
    }

    #[test]
    fn advanced_entry_fields_are_editable_in_the_form() {
        let mut t = open();
        t.change(|b| b.entries.push(Item::new()));
        t.eidx = 0;
        t.screen = Screen::Entry;
        let labels = [
            EF::ScanDepth,
            EF::Probability,
            EF::UseProbability,
            EF::Sticky,
            EF::Cooldown,
            EF::Delay,
            EF::Groups,
            EF::GroupOverride,
            EF::GroupWeight,
            EF::UseGroupScoring,
            EF::ExcludeRecursion,
            EF::PreventRecursion,
            EF::DelayUntilRecursion,
            EF::Triggers,
            EF::CharacterFilter,
            EF::IgnoreBudget,
            EF::Vectorized,
        ];
        let fields = t.entry_fields();
        for f in labels {
            assert!(fields.contains(&f), "missing {f:?}");
        }
        t.sels[2] = fields.iter().position(|f| *f == EF::WholeWords).unwrap();
        t.adjust_item(1);
        t.apply_item(EF::ScanDepth, "7").unwrap();
        t.apply_item(EF::Probability, "35").unwrap();
        t.apply_item(EF::Sticky, "2").unwrap();
        t.apply_item(EF::Cooldown, "3").unwrap();
        t.apply_item(EF::Delay, "4").unwrap();
        t.apply_item(EF::Groups, "g1, g2").unwrap();
        t.apply_item(EF::GroupWeight, "250").unwrap();
        t.apply_item(EF::Triggers, "continue, swipe").unwrap();
        t.apply_item(EF::CharacterFilter, r#"{"names":["Anna"]}"#)
            .unwrap();
        assert!(t.apply_item(EF::Triggers, "bogus").is_err());
        assert!(t.apply_item(EF::CharacterFilter, "not json").is_err());
        let e = &t.cur.as_ref().unwrap().entries[0];
        assert!(e.whole_words);
        assert_eq!(e.scan_depth, Some(7));
        assert_eq!(e.probability, 35);
        assert_eq!((e.sticky, e.cooldown, e.delay), (2, 3, 4));
        assert_eq!(e.groups, vec!["g1", "g2"]);
        assert_eq!(e.group_weight, 250);
        assert_eq!(e.triggers, vec!["continue", "swipe"]);
        assert!(e.character_filter.is_some());
        t.apply_item(EF::ScanDepth, "").unwrap();
        assert_eq!(t.cur.as_ref().unwrap().entries[0].scan_depth, None);
        t.apply_item(EF::Triggers, "").unwrap();
        assert!(t.cur.as_ref().unwrap().entries[0].triggers.is_empty());
    }

    #[test]
    fn depth_and_role_only_show_for_a_depth_entry() {
        let mut t = open();
        t.change(|b| b.entries.push(Item::new()));
        t.eidx = 0;
        t.screen = Screen::Entry;
        assert!(!t.entry_fields().contains(&EF::Depth));
        t.sels[2] = t
            .entry_fields()
            .iter()
            .position(|f| *f == EF::Position)
            .unwrap();
        t.adjust_item(1); // before -> after
        t.adjust_item(1); // after -> depth
        assert_eq!(t.cur.as_ref().unwrap().entries[0].place, DEPTH);
        assert!(t.entry_fields().contains(&EF::Depth));
        assert!(t.entry_fields().contains(&EF::Role));
        t.adjust_item(1); // depth -> before again
        assert!(!t.entry_fields().contains(&EF::Role));
    }

    #[test]
    fn the_characters_row_toggles_the_chats_character() {
        let mut t = open();
        t.sels[1] = t
            .book_rows()
            .iter()
            .position(|r| *r == BRow::Setting(BF::Characters))
            .unwrap();
        t.adjust_book(1);
        assert_eq!(t.cur.as_ref().unwrap().characters, vec!["Tarpi"]);
        t.adjust_book(1);
        assert!(t.cur.as_ref().unwrap().characters.is_empty());
    }

    #[test]
    fn number_windows_drop_what_is_not_a_digit() {
        assert_eq!(keep_number("1a2-3 ", false), "123");
        assert_eq!(keep_number("-1x2", true), "-12");
        assert_eq!(keep_number("1-2", true), "12");
        assert_eq!(numeric_target(Target::Book(BF::ScanDepth)), Some(false));
        assert_eq!(numeric_target(Target::Item(EF::Order)), Some(true));
        assert_eq!(numeric_target(Target::Book(BF::Name)), None);
    }

    #[test]
    fn a_new_entry_opens_without_a_text_window() {
        let mut t = open();
        t.new_entry();
        assert_eq!(t.screen, Screen::Entry);
        assert!(matches!(t.modal, Modal::None));
        assert_eq!(t.cur.as_ref().unwrap().entries.len(), 1);
    }

    #[test]
    fn the_characters_menu_switches_a_character() {
        let mut t = open();
        t.modal = Modal::Toggle(
            vec![
                ("Ann.png".into(), "Ann".into()),
                ("Bo.png".into(), "Bo".into()),
            ],
            0,
        );
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        t.on_key(key(KeyCode::Enter));
        t.on_key(key(KeyCode::Down));
        t.on_key(key(KeyCode::Char(' ')));
        assert_eq!(t.cur.as_ref().unwrap().characters, vec!["Ann", "Bo"]);
        t.on_key(key(KeyCode::Enter));
        assert_eq!(t.cur.as_ref().unwrap().characters, vec!["Ann"]);
        t.on_key(key(KeyCode::Esc));
        assert!(matches!(t.modal, Modal::None));
    }

    #[test]
    fn on_for_is_disabled_while_the_book_is_on_for_every_chat() {
        let mut t = open();
        t.change(|b| b.active = true);
        t.sels[1] = t
            .book_rows()
            .iter()
            .position(|r| *r == BRow::Setting(BF::Characters))
            .unwrap();
        t.adjust_book(1);
        t.begin_book_edit(BF::Characters);
        assert!(t.cur.as_ref().unwrap().characters.is_empty());
        assert!(matches!(t.modal, Modal::None));
        assert!(t.status.as_ref().map(|s| s.1).unwrap_or(false));
        t.change(|b| b.active = false);
        t.begin_book_edit(BF::Characters);
        assert!(matches!(t.modal, Modal::Toggle(..)) || t.status.is_some());
    }

    #[test]
    fn secondary_logic_steps_through_its_choices() {
        let mut e = Item::new();
        assert_eq!(logic_text(&e), "off (secondary keys ignored)");
        let mut seen = Vec::new();
        for _ in 0..5 {
            step_logic(&mut e, 1);
            seen.push((e.selective, e.logic));
        }
        assert_eq!(
            seen,
            vec![(true, 0), (true, 3), (true, 2), (true, 1), (false, 0)]
        );
        step_logic(&mut e, -1);
        assert_eq!((e.selective, e.logic), (true, 1));
        assert_eq!(logic_text(&e), "blocked if all of them appear");
        assert!(!Item::new().case_sensitive);
    }

    #[test]
    fn space_switches_on_for_every_chat() {
        let mut t = open();
        t.sels[1] = t
            .book_rows()
            .iter()
            .position(|r| *r == BRow::Setting(BF::Global))
            .unwrap();
        let space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        t.on_key(space);
        assert!(t.cur.as_ref().unwrap().active);
        t.on_key(enter);
        assert!(!t.cur.as_ref().unwrap().active);
        t.on_key(enter);
        assert!(t.cur.as_ref().unwrap().active);
        t.on_key(space);
        assert!(!t.cur.as_ref().unwrap().active);
    }

    #[test]
    fn enter_and_space_toggle_book_entry_and_right_opens_it() {
        let mut t = open();
        t.change(|b| b.entries.push(Item::new()));
        t.screen = Screen::Book;
        t.sels[1] = t
            .book_rows()
            .iter()
            .position(|r| *r == BRow::Entry(0))
            .unwrap();
        let before = t.cur.as_ref().unwrap().entries[0].enabled;
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        t.on_key(enter);
        assert_eq!(t.cur.as_ref().unwrap().entries[0].enabled, !before);
        t.on_key(space);
        assert_eq!(t.cur.as_ref().unwrap().entries[0].enabled, before);
        t.on_key(enter);
        assert_eq!(t.cur.as_ref().unwrap().entries[0].enabled, !before);
        t.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(t.screen, Screen::Entry, "Right opens the entry");
    }

    #[test]
    fn headers_cannot_be_selected() {
        let mut t = open();
        t.change(|b| b.entries.push(Item::new()));
        t.sels[1] = 1;
        t.move_row(-1);
        assert_eq!(t.sels[1], 1); // the header above is skipped over
        t.last_row();
        assert_eq!(t.book_row(), Some(BRow::Entry(0)));
        assert!(!t.selectable(0));
        assert!(!t.selectable(7));
    }

    #[test]
    fn lists_are_split_on_commas() {
        assert_eq!(split_list("a, b ,, c"), vec!["a", "b", "c"]);
        assert!(split_list(" , ").is_empty());
        // Spaces inside an item are the item's own.
        assert_eq!(
            split_list("  red   dragon ,\tgold  "),
            vec!["red   dragon", "gold"]
        );
    }

    #[test]
    fn an_item_with_a_comma_is_written_and_read_in_quotes() {
        let keys: Vec<String> = ["Smith, John", "dragon", "say \"hi\"", "\"quoted\"", "a  b"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let text = join_list(&keys);
        assert_eq!(
            text,
            "\"Smith, John\", dragon, say \"hi\", \"\"\"quoted\"\"\", a  b"
        );
        // Opening the window and accepting it as it is changes nothing.
        assert_eq!(split_list(&text), keys);
        assert_eq!(split_list(&join_list(&[])), Vec::<String>::new());
        // Typed by hand.
        assert_eq!(split_list("\"Smith, John\" , x"), vec!["Smith, John", "x"]);
        assert_eq!(split_list("\"  keep  \", y"), vec!["  keep  ", "y"]);
        // A quote that is never closed takes the rest.
        assert_eq!(split_list("a, \"b, c"), vec!["a", "b, c"]);
        // A quote in the middle of an item is just a quote.
        assert_eq!(split_list("5\" nail, x"), vec!["5\" nail", "x"]);
    }

    /// A window's text with the cursor at its end, in INSERT mode.
    fn typed(text: &str) -> Input {
        let mut i = Input::default();
        i.text = text.to_string();
        i.cursor = text.chars().count();
        i.enter_insert();
        i
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn lorebook_text_colours_prose_and_macros() {
        let mut t = open();
        t.change(|b| {
            let mut e = Item::new();
            e.content = "*soft* \"talk\" {{char}}".to_string();
            b.entries.push(e);
        });
        t.eidx = 0;
        t.screen = Screen::Entry;
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut t)).unwrap();
        let buf = term.backend().buffer().clone();
        let row_text = |y: u16| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        };
        let th = theme::current();
        let mut seen_talk = false;
        let mut seen_macro = false;
        for y in 0..buf.area.height {
            let row = row_text(y);
            if let Some(i) = row.find("talk") {
                let x = row[..i].chars().count() as u16;
                assert_eq!(Some(buf[(x, y)].fg), th.prose_color(false, true, false));
                seen_talk = true;
            }
            if let Some(i) = row.find("{{char}}") {
                let x = row[..i].chars().count() as u16;
                assert_eq!(buf[(x, y)].fg, th.macro_style().fg.unwrap());
                seen_macro = true;
            }
            if let Some(i) = row.find("soft") {
                let x = row[..i].chars().count() as u16;
                assert_eq!(Some(buf[(x, y)].fg), th.prose_color(true, false, false));
            }
        }
        assert!(seen_talk && seen_macro, "lorebook text shown with colours");
    }

    #[test]
    fn only_the_prose_windows_are_spell_checked() {
        assert!(spell_target(Target::Item(EF::Content)));
        assert!(spell_target(Target::Book(BF::Description)));
        assert!(!spell_target(Target::Item(EF::Keys)));
        assert!(!spell_target(Target::Item(EF::Secondary)));
        assert!(!spell_target(Target::Item(EF::Title)));
        assert!(!spell_target(Target::Book(BF::Name)));
    }

    #[test]
    fn tab_on_a_misspelled_word_opens_the_menu_and_enter_fixes_it() {
        let mut sp = LoreSpell::new();
        let mut inp = typed("Say teh");
        assert!(sp.key(&mut inp, &key(KeyCode::Tab)));
        assert_eq!(sp.menu.as_ref().map(|m| m.word.as_str()), Some("teh"));
        assert!(sp.key(&mut inp, &key(KeyCode::Enter)));
        assert_eq!(inp.text, "Say the");
        assert!(sp.menu.is_none());
    }

    #[test]
    fn tab_on_a_correct_word_is_not_the_menus_and_other_keys_close_it() {
        let mut sp = LoreSpell::new();
        let mut inp = typed("Say the");
        assert!(!sp.key(&mut inp, &key(KeyCode::Tab)));
        assert!(sp.menu.is_none());
        let mut inp = typed("teh");
        assert!(sp.key(&mut inp, &key(KeyCode::Tab)));
        assert!(sp.menu.is_some());
        // Esc only closes the menu; any other key closes it and is not taken.
        assert!(sp.key(&mut inp, &key(KeyCode::Esc)));
        assert!(sp.menu.is_none());
        assert!(sp.key(&mut inp, &key(KeyCode::Tab)));
        assert!(!sp.key(&mut inp, &key(KeyCode::Char('x'))));
        assert!(sp.menu.is_none());
    }

    #[test]
    fn header_shows_embeddings_indicator_when_enabled() {
        let mut t = open();
        let text = |t: &mut Tui| {
            let backend = ratatui::backend::TestBackend::new(100, 30);
            let mut term = ratatui::Terminal::new(backend).unwrap();
            term.draw(|f| draw(f, t)).unwrap();
            (0..100)
                .map(|x| term.backend().buffer()[(x, 0)].symbol())
                .collect::<String>()
        };
        let row = text(&mut t);
        assert!(row.contains("Lorebooks"), "{row}");
        assert!(!row.contains("embeddings"), "{row}");
        t.embedding_badge = Some("embeddings on");
        let row = text(&mut t);
        assert!(row.contains("embeddings on"), "{row}");
        t.embedding_badge = Some("embeddings setup incomplete");
        let row = text(&mut t);
        assert!(row.contains("embeddings setup incomplete"), "{row}");
    }

    #[test]
    fn the_word_being_typed_is_marked_only_once_it_rests() {
        let mut sp = LoreSpell::new();
        let inp = typed("teh");
        assert!(sp.marks(&inp).is_empty());
        sp.since = sp
            .since
            .checked_sub(crate::app::SPELL_DELAY)
            .unwrap_or(sp.since);
        assert_eq!(sp.marks(&inp), vec![(0, 3)]);
    }
    #[test]
    fn vim_motions_jump_the_book_rows_only_when_enabled() {
        let mut t = open();
        let n = t.row_count();
        let first = (0..n).find(|i| t.selectable(*i)).unwrap();
        let last = (0..n).rev().find(|i| t.selectable(*i)).unwrap();
        assert!(last > first);
        t.on_key_plain(key(KeyCode::Char('g')));
        assert_eq!(t.sels[1], 1);
        t.on_key_plain(key(KeyCode::Char('g')));
        assert_eq!(t.sels[1], first);
        t.on_key_plain(key(KeyCode::Char('G')));
        assert_eq!(t.sels[1], last);

        let mut cfg = Input::default();
        cfg.configure(false, vec![]);
        let mut t = Tui::new(&cfg, "Tarpi.png", "Tarpi");
        let b = Book::new("Test");
        t.saved = Some(b.clone());
        t.cur = Some(b);
        t.screen = Screen::Book;
        t.sels[1] = 1;
        t.on_key_plain(key(KeyCode::Char('G')));
        assert_eq!(t.sels[1], 1);
        t.on_key_plain(key(KeyCode::Char('g')));
        t.on_key_plain(key(KeyCode::Char('g')));
        assert_eq!(t.sels[1], 1);
    }

}
