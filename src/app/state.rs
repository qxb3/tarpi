//! Cohesive groups of `App` state that used to be loose fields.
//!
//! `App` grew a field for every subsystem, and the twenty sibling `impl App`
//! files behind `use super::*` could touch any of them. The groups here keep
//! each subsystem's fields private behind named transitions: the file
//! snapshots and their background check, the token/status metrics and their
//! prompt cache, spelling and its menu, display/render caches, the input
//! history walk, and the `/import` path menu.

use super::*;
use crate::formatting::Formatting;

/// In-memory snapshots of the persona / system prompt / formatting files and
/// the active preset fingerprint, refreshed by the background file check.
pub struct FileSnapshots {
    persona: crate::persona::Persona,
    sysprompt: Option<crate::sysprompt::SysPrompt>,
    formatting: Formatting,
    preset_fingerprint: Option<(u64, u128)>,
    checking: bool,
}

impl FileSnapshots {
    pub fn new(
        persona: crate::persona::Persona,
        sysprompt: Option<crate::sysprompt::SysPrompt>,
        formatting: Formatting,
    ) -> FileSnapshots {
        FileSnapshots {
            persona,
            sysprompt,
            formatting,
            preset_fingerprint: None,
            checking: false,
        }
    }

    pub fn persona(&self) -> &crate::persona::Persona {
        &self.persona
    }

    pub fn sysprompt(&self) -> Option<&crate::sysprompt::SysPrompt> {
        self.sysprompt.as_ref()
    }

    pub fn formatting(&self) -> &Formatting {
        &self.formatting
    }

    pub fn preset_fingerprint(&self) -> Option<(u64, u128)> {
        self.preset_fingerprint
    }

    pub fn set_preset_fingerprint(&mut self, fp: Option<(u64, u128)>) {
        self.preset_fingerprint = fp;
    }

    /// Write the snapshots over a fresh base settings value.
    pub fn apply_to(&self, settings: &mut Value) {
        crate::persona::write_fields(settings, &self.persona);
        crate::sysprompt::write_fields(settings, &self.sysprompt);
        self.formatting.apply(settings);
    }

    /// Whether a background file check is already in flight.
    #[cfg(test)]
    pub fn checking(&self) -> bool {
        self.checking
    }

    /// Start a background check unless one is already in flight. Returns
    /// whether the caller should spawn it.
    pub fn begin_check(&mut self) -> bool {
        if self.checking {
            return false;
        }
        self.checking = true;
        true
    }

    /// A background check finished (whether or not it found changes).
    pub fn finish_check(&mut self) {
        self.checking = false;
    }

    /// Install the snapshots a finished background check produced.
    pub fn install(
        &mut self,
        persona: crate::persona::Persona,
        sysprompt: Option<crate::sysprompt::SysPrompt>,
        formatting: Formatting,
        preset_fingerprint: Option<(u64, u128)>,
    ) {
        self.persona = persona;
        self.sysprompt = sysprompt;
        self.formatting = formatting;
        self.preset_fingerprint = preset_fingerprint;
    }
}

/// The token counter, prompt text cache and status-row totals.
pub struct StatsState {
    tokens: tokens::Counter,
    prompt_text: String,
    prompt_fp: Option<u64>,
    stats: ChatStats,
    stats_at: Option<Instant>,
}

impl StatsState {
    pub fn new(services: std::sync::Arc<Services>) -> StatsState {
        StatsState {
            tokens: tokens::Counter::new(services),
            prompt_text: String::new(),
            prompt_fp: None,
            stats: ChatStats::default(),
            stats_at: None,
        }
    }

    pub fn attach_inbox(&self, tx: tokio::sync::mpsc::Sender<crate::services::UiMsg>) {
        self.tokens.attach_inbox(tx);
    }

    pub fn stats(&self) -> ChatStats {
        self.stats
    }

    /// The cached prompt for `fp`, when the chat/settings have not moved.
    pub fn prompt_for(&self, fp: u64) -> Option<&str> {
        (self.prompt_fp == Some(fp)).then_some(self.prompt_text.as_str())
    }

    pub fn store_prompt(&mut self, fp: u64, text: String) {
        self.prompt_fp = Some(fp);
        self.prompt_text = text;
    }

    /// A preset/formatting change invalidated the cached prompt.
    pub fn invalidate_prompt(&mut self) {
        self.prompt_fp = None;
    }

    /// Whether the recount interval elapsed (or no count ran yet).
    pub fn recount_due(&self, interval: Duration) -> bool {
        self.stats_at.map_or(true, |t| t.elapsed() >= interval)
    }

    pub fn exact_recent(&self) -> bool {
        self.stats.exact && self.stats_at.is_some()
    }

    pub fn touch(&mut self) {
        self.stats_at = Some(Instant::now());
    }

    pub fn clear_timer(&mut self) {
        self.stats_at = None;
    }

    pub fn set_stats(&mut self, stats: ChatStats) {
        self.stats = stats;
        self.stats_at = Some(Instant::now());
    }

    pub fn request(&self, backend: Option<&tokens::Backend>, cpt: f32) -> tokens::Totals {
        self.tokens.request(backend, &self.prompt_text, cpt)
    }

    pub fn take_error(&self) -> Option<String> {
        self.tokens.take_error()
    }
}

/// The spell checker, its suggestion menu and the rest timer that decides
/// when the word at the cursor is checked.
pub struct SpellState {
    checker: Option<crate::spell::Checker>,
    menu: Option<SpellMenu>,
    key: u64,
    since: Instant,
}

impl Default for SpellState {
    fn default() -> Self {
        SpellState {
            checker: None,
            menu: None,
            key: 0,
            since: Instant::now(),
        }
    }
}

impl SpellState {
    pub fn is_on(&self) -> bool {
        self.checker.is_some()
    }

    pub fn checker_mut(&mut self) -> Option<&mut crate::spell::Checker> {
        self.checker.as_mut()
    }

    /// Switch spell checking on (creating the checker on first use) or off
    /// (dropping the menu with it).
    pub fn set_enabled(&mut self, on: bool) {
        if on {
            if self.checker.is_none() {
                self.checker = Some(crate::spell::Checker::new());
            }
        } else {
            self.checker = None;
            self.menu = None;
        }
    }

    pub fn menu(&self) -> Option<&SpellMenu> {
        self.menu.as_ref()
    }

    pub fn menu_mut(&mut self) -> Option<&mut SpellMenu> {
        self.menu.as_mut()
    }

    pub fn set_menu(&mut self, menu: SpellMenu) {
        self.menu = Some(menu);
    }

    pub fn take_menu(&mut self) -> Option<SpellMenu> {
        self.menu.take()
    }

    pub fn clear_menu(&mut self) {
        self.menu = None;
    }

    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    /// Notice a changed `(text, cursor, mode)` key: a different key closes the
    /// menu and restarts the rest timer.
    pub fn touch(&mut self, key: u64) {
        if key != self.key {
            self.key = key;
            self.since = Instant::now();
            self.menu = None;
        }
    }

    pub fn rested(&self) -> bool {
        self.since.elapsed() >= SPELL_DELAY
    }
}

/// Display-only render state: thinking-block flips, recorded line ranges and
/// the preset display-transform cache. Nothing here is saved or sent.
pub struct RenderState {
    thinking_toggled: std::collections::HashSet<usize>,
    reasoning_ranges: Vec<(usize, usize, usize)>,
    pending_thinking_flipped: bool,
    pending_reasoning_range: Option<(usize, usize)>,
    regex_cache: std::collections::HashMap<
        (usize, u64),
        (String, Vec<crate::regexscript::TextRange>),
    >,
}

impl Default for RenderState {
    fn default() -> Self {
        RenderState {
            thinking_toggled: std::collections::HashSet::new(),
            reasoning_ranges: Vec::new(),
            pending_thinking_flipped: false,
            pending_reasoning_range: None,
            regex_cache: std::collections::HashMap::new(),
        }
    }
}

impl RenderState {
    pub fn is_toggled(&self, idx: usize) -> bool {
        self.thinking_toggled.contains(&idx)
    }

    pub fn set_toggled(&mut self, idx: usize) {
        self.thinking_toggled.insert(idx);
    }

    /// Flip a saved message's thinking block.
    pub fn toggle(&mut self, idx: usize) {
        if !self.thinking_toggled.insert(idx) {
            self.thinking_toggled.remove(&idx);
        }
    }

    #[cfg(test)]
    pub fn clear_toggles(&mut self) {
        self.thinking_toggled.clear();
    }

    pub fn pending_flipped(&self) -> bool {
        self.pending_thinking_flipped
    }

    pub fn set_pending_flipped(&mut self, flipped: bool) {
        self.pending_thinking_flipped = flipped;
    }

    pub fn flip_pending(&mut self) {
        self.pending_thinking_flipped = !self.pending_thinking_flipped;
    }

    pub fn take_pending_flip(&mut self) -> bool {
        std::mem::take(&mut self.pending_thinking_flipped)
    }

    /// Start a frame: the previous frame's measured thinking ranges are stale.
    pub fn begin_frame(&mut self) {
        self.reasoning_ranges.clear();
        self.pending_reasoning_range = None;
    }

    pub fn push_reasoning_range(&mut self, range: (usize, usize, usize)) {
        self.reasoning_ranges.push(range);
    }

    #[cfg(test)]
    pub fn reasoning_ranges(&self) -> &[(usize, usize, usize)] {
        &self.reasoning_ranges
    }

    /// Does `line` fall inside message `idx`'s thinking block?
    pub fn is_reasoning_line(&self, idx: usize, line: usize) -> bool {
        self.reasoning_ranges
            .iter()
            .any(|(i, s, e)| *i == idx && line >= *s && line < *e)
    }

    /// The first line of each measured thinking block (test helper).
    #[cfg(test)]
    pub fn reasoning_at(&self, i: usize) -> Option<(usize, usize, usize)> {
        self.reasoning_ranges.get(i).copied()
    }

    pub fn set_pending_range(&mut self, range: (usize, usize)) {
        self.pending_reasoning_range = Some(range);
    }

    pub fn pending_range(&self) -> Option<(usize, usize)> {
        self.pending_reasoning_range
    }

    /// Clear the display-transform cache (the preset's regex engine moved).
    pub fn clear_regex_cache(&mut self) {
        self.regex_cache.clear();
    }

    pub fn regex_cached(&self, key: (usize, u64)) -> Option<(String, Vec<crate::regexscript::TextRange>)> {
        self.regex_cache.get(&key).cloned()
    }

    pub fn cache_regex(
        &mut self,
        key: (usize, u64),
        value: (String, Vec<crate::regexscript::TextRange>),
    ) {
        if self.regex_cache.len() > 512 {
            self.regex_cache.clear();
        }
        self.regex_cache.insert(key, value);
    }
}


/// Transient pointer state: manual input-box scrolling, the pending left
/// button press that may turn into a swipe or a tap, and the phone wheel
/// burst detector.
pub struct PointerState {
    input_scroll: Option<usize>,
    press: Option<(u16, u16)>,
    wheel_burst: Option<WheelBurst>,
}

impl Default for PointerState {
    fn default() -> Self {
        PointerState {
            input_scroll: None,
            press: None,
            wheel_burst: None,
        }
    }
}

impl PointerState {
    pub fn input_scroll(&self) -> Option<usize> {
        self.input_scroll
    }

    pub fn set_input_scroll(&mut self, row: Option<usize>) {
        self.input_scroll = row;
    }

    pub fn clear_input_scroll(&mut self) {
        self.input_scroll = None;
    }

    pub fn set_press(&mut self, at: Option<(u16, u16)>) {
        self.press = at;
    }

    pub fn take_press(&mut self) -> Option<(u16, u16)> {
        self.press.take()
    }

    pub fn clear_press(&mut self) {
        self.press = None;
    }

    /// Decide what one phone wheel event does (see `App::wheel_gesture`).
    pub fn wheel_gesture(
        &mut self,
        col: u16,
        row: u16,
        touch: bool,
        scroll: usize,
        swipeable: bool,
    ) -> (WheelAction, Option<usize>) {
        if !touch {
            return (WheelAction::Scroll, None);
        }
        let now = Instant::now();
        let gap = Duration::from_millis(350);
        let continues = self
            .wheel_burst
            .as_ref()
            .is_some_and(|b| now.duration_since(b.last) <= gap);
        if !continues {
            self.wheel_burst = Some(WheelBurst {
                last: now,
                x0: col,
                y0: row,
                scroll0: scroll,
                fired: false,
            });
            return (WheelAction::Scroll, None);
        }
        let Some(b) = self.wheel_burst.as_mut() else {
            return (WheelAction::Scroll, None);
        };
        b.last = now;
        if b.fired {
            return (WheelAction::Ignore, None);
        }
        if !swipeable {
            return (WheelAction::Scroll, None);
        }
        let dx = col as i32 - b.x0 as i32;
        let dy = (row as i32 - b.y0 as i32).abs();
        if dx.abs() >= 10 && dx.abs() >= 4 * dy.max(1) {
            b.fired = true;
            return (WheelAction::Swipe(if dx < 0 { 1 } else { -1 }), Some(b.scroll0));
        }
        (WheelAction::Scroll, None)
    }
}

/// The input box history walk: entries, cursor position in the walk and the
/// draft saved while browsing.
pub struct HistoryState {
    entries: History,
    pos: Option<usize>,
    draft: String,
}

impl HistoryState {
    pub fn new(entries: History) -> HistoryState {
        HistoryState {
            entries,
            pos: None,
            draft: String::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, i: usize) -> Option<&String> {
        self.entries.get(i)
    }

    pub fn add(&mut self, text: &str) {
        self.entries.add(text);
    }

    #[cfg(test)]
    pub fn replace(&mut self, entries: History) {
        self.entries = entries;
        self.pos = None;
        self.draft.clear();
    }

    pub fn pos(&self) -> Option<usize> {
        self.pos
    }

    pub fn set_pos(&mut self, pos: Option<usize>) {
        self.pos = pos;
    }

    pub fn clear_pos(&mut self) {
        self.pos = None;
    }

    #[cfg(test)]
    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn set_draft(&mut self, draft: String) {
        self.draft = draft;
    }

    pub fn take_draft(&mut self) -> String {
        std::mem::take(&mut self.draft)
    }
}

/// The `/import` path-completion menu: its folder-listing cache and whether
/// Tab opened the menu.
pub struct PathState {
    cache: crate::pathcomp::Cache,
    open: bool,
}

impl Default for PathState {
    fn default() -> Self {
        PathState {
            cache: crate::pathcomp::Cache::default(),
            open: false,
        }
    }
}

impl PathState {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn entries(&self, arg: &str) -> Vec<crate::pathcomp::Entry> {
        self.cache.entries(arg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
use crate::formatting::Formatting;

    fn services() -> std::sync::Arc<Services> {
        std::sync::Arc::new(Services::new().expect("client"))
    }

    #[test]
    fn file_snapshot_check_is_one_at_a_time() {
        let mut s = FileSnapshots::new(
            crate::persona::Persona::default(),
            None,
            Formatting::default(),
        );
        assert!(!s.checking());
        assert!(s.begin_check());
        assert!(s.checking());
        assert!(!s.begin_check(), "a second check is not started");
        s.finish_check();
        assert!(!s.checking());
        assert!(s.begin_check());
    }

    #[test]
    fn stats_cache_follows_the_fingerprint() {
        let mut s = StatsState::new(services());
        assert!(s.recount_due(Duration::from_millis(400)));
        assert_eq!(s.prompt_for(7), None);
        s.store_prompt(7, "the prompt".into());
        assert_eq!(s.prompt_for(7), Some("the prompt"));
        assert_eq!(s.prompt_for(8), None);
        s.invalidate_prompt();
        assert_eq!(s.prompt_for(7), None);
        s.set_stats(ChatStats { messages: 2, tokens: 10, exact: true });
        assert_eq!(s.stats().tokens, 10);
        assert!(s.exact_recent());
        assert!(!s.recount_due(Duration::from_millis(400)));
    }

    #[test]
    fn spell_state_disabling_drops_the_menu() {
        let mut s = SpellState::default();
        assert!(!s.is_on());
        s.set_enabled(true);
        assert!(s.is_on());
        s.set_menu(SpellMenu { range: (0, 1), word: "x".into(), sugg: vec![], sel: 0 });
        assert!(s.has_menu());
        s.touch(10);
        assert!(!s.has_menu());
        s.set_menu(SpellMenu { range: (0, 1), word: "x".into(), sugg: vec![], sel: 0 });
        s.set_enabled(false);
        assert!(!s.is_on());
        assert!(!s.has_menu(), "switching spellcheck off closes its menu");
    }

    #[test]
    fn render_state_guards_thinking_flips_and_cache() {
        let mut r = RenderState::default();
        r.toggle(3);
        assert!(r.is_toggled(3));
        r.toggle(3);
        assert!(!r.is_toggled(3));
        r.set_toggled(3);
        assert!(r.is_toggled(3));
        r.flip_pending();
        assert!(r.take_pending_flip());
        assert!(!r.pending_flipped());
        r.push_reasoning_range((0, 1, 4));
        assert!(r.is_reasoning_line(0, 2));
        assert!(!r.is_reasoning_line(1, 2));
        assert!(!r.is_reasoning_line(0, 4));
        r.begin_frame();
        assert!(r.reasoning_ranges().is_empty());
        assert_eq!(r.pending_range(), None);
        r.cache_regex((0, 1), ("x".into(), Vec::new()));
        assert!(r.regex_cached((0, 1)).is_some());
        r.clear_regex_cache();
        assert!(r.regex_cached((0, 1)).is_none());
    }

    #[test]
    fn pointer_state_scrolls_and_detects_a_swipe_burst() {
        let mut p = PointerState::default();
        assert_eq!(p.input_scroll(), None);
        p.set_input_scroll(Some(3));
        assert_eq!(p.input_scroll(), Some(3));
        p.clear_input_scroll();
        assert_eq!(p.input_scroll(), None);
        p.set_press(Some((1, 2)));
        assert_eq!(p.take_press(), Some((1, 2)));
        assert_eq!(p.take_press(), None);
        assert!(matches!(
            p.wheel_gesture(10, 5, true, 7, true),
            (WheelAction::Scroll, None)
        ));
        // A sideways jump within the burst is a swipe in that direction.
        assert!(matches!(
            p.wheel_gesture(30, 5, true, 7, true),
            (WheelAction::Swipe(-1), Some(7))
        ));
        assert!(matches!(
            p.wheel_gesture(30, 5, true, 7, true),
            (WheelAction::Ignore, None)
        ));
    }

    #[test]
    fn history_state_keeps_entries_and_draft_together() {
        let mut h = HistoryState::new(History::at(None));
        assert_eq!(h.len(), 0);
        h.add("one");
        assert_eq!(h.get(0).map(String::as_str), Some("one"));
        h.set_pos(Some(0));
        h.set_draft("draft".into());
        assert_eq!(h.draft(), "draft");
        assert_eq!(h.take_draft(), "draft");
        assert_eq!(h.draft(), "");
        h.clear_pos();
        assert_eq!(h.pos(), None);
    }
}
