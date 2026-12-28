//! Cohesive groups of `App` state that used to be loose fields.
//!
//! `App` grew a field for every subsystem, and the twenty sibling `impl App`
//! files behind `use super::*` could touch any of them. The groups here keep
//! each subsystem's fields private behind named transitions: the file
//! snapshots and their background check, the token/status metrics and their
//! prompt cache, spelling and its menu, display/render caches, the input
//! history walk, and the `/import` path menu.

use super::tokens;
use super::ChatStats;
use super::Duration;
use super::History;
use super::Instant;
use super::PromptView;
use super::Services;
use super::SpellMenu;
use super::Stamp;
use super::WheelAction;
use super::WheelBurst;
use super::SPELL_DELAY;
use crate::formatting::Formatting;
#[cfg(test)]
use crate::settings::Settings;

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

    pub fn set_formatting(&mut self, formatting: Formatting) {
        self.formatting = formatting;
    }

    pub fn preset_fingerprint(&self) -> Option<(u64, u128)> {
        self.preset_fingerprint
    }

    pub fn set_preset_fingerprint(&mut self, fp: Option<(u64, u128)>) {
        self.preset_fingerprint = fp;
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
        self.checking = false;
        self.persona = persona;
        self.sysprompt = sysprompt;
        self.formatting = formatting;
        self.preset_fingerprint = preset_fingerprint;
    }
}

/// The settings blob, the on-disk file snapshots and the persona identity
/// derived from them, together with the settings prompt-fingerprint version.
pub struct ConfigState {
    /// The prompt/runtime config assembled from domain types.
    runtime: crate::settings::PromptConfig,
    files: FileSnapshots,
    user_name: String,
    persona_title: String,
    persona: String,
    persona_position: i64,
    global_variables: Vec<(String, String)>,
    version: u64,
}

impl ConfigState {
    pub fn new(
        runtime: crate::settings::PromptConfig,
        files: FileSnapshots,
        user_name: String,
        persona_title: String,
        persona: String,
        persona_position: i64,
    ) -> ConfigState {
        ConfigState {
            runtime,
            files,
            user_name,
            persona_title,
            persona,
            persona_position,
            global_variables: Vec::new(),
            version: 0,
        }
    }

    pub fn set_global_variables(&mut self, vars: Vec<(String, String)>) {
        self.global_variables = vars;
    }

    pub fn global_variables(&self) -> &[(String, String)] {
        &self.global_variables
    }

    pub fn prompt(&self) -> &crate::settings::PromptConfig {
        &self.runtime
    }

    pub fn api(&self) -> &crate::settings::ApiSettings {
        &self.runtime.api
    }

    pub fn power_user(&self) -> &crate::settings::PowerUser {
        &self.runtime.power
    }

    pub fn replace_runtime(&mut self, runtime: crate::settings::PromptConfig) {
        self.runtime = runtime;
    }

    /// Legacy SillyTavern settings adapter (tests/import boundary only).
    #[cfg(test)]
    pub fn apply_legacy_settings(&mut self, settings: &Settings) {
        self.runtime = settings.prompt();
    }

    /// Test-only direct edit of the typed display/power slice.
    #[cfg(test)]
    pub fn edit_power_user(&mut self, f: impl FnOnce(&mut crate::settings::PowerUser)) {
        f(&mut self.runtime.power);
    }

    pub fn files(&self) -> &FileSnapshots {
        &self.files
    }

    pub fn files_mut(&mut self) -> &mut FileSnapshots {
        &mut self.files
    }

    pub fn user_name(&self) -> &str {
        &self.user_name
    }

    pub fn persona_title(&self) -> &str {
        &self.persona_title
    }

    pub fn persona_text(&self) -> &str {
        &self.persona
    }

    pub fn persona_position(&self) -> i64 {
        self.persona_position
    }

    pub fn set_persona(&mut self, name: &str, title: &str, description: &str, position: i64) {
        self.user_name = name.to_string();
        self.persona_title = title.to_string();
        self.persona = description.to_string();
        self.persona_position = position;
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn bump_version(&mut self) {
        self.version += 1;
    }
}

/// The token counter, prompt text cache and status-row totals.
pub struct StatsState {
    tokens: tokens::Counter,
    prompt_text: String,
    /// Structured chat messages for the same prompt (empty for text kinds).
    prompt_messages: Vec<crate::prompt::ChatMsg>,
    prompt_fp: Option<u64>,
    /// Last fully built `/prompt` preview for its input key (semantic matches
    /// included), so reopening it is instant.
    prompt_preview: Option<(u64, PromptView)>,
    stats: ChatStats,
    stats_at: Option<Instant>,
}

impl StatsState {
    pub fn new(services: std::sync::Arc<Services>) -> StatsState {
        StatsState {
            tokens: tokens::Counter::new(services),
            prompt_text: String::new(),
            prompt_messages: Vec::new(),
            prompt_fp: None,
            prompt_preview: None,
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

    pub fn store_prompt(&mut self, fp: u64, text: String, messages: Vec<crate::prompt::ChatMsg>) {
        self.prompt_fp = Some(fp);
        self.prompt_text = text;
        self.prompt_messages = messages;
    }

    /// The cached `/prompt` preview for `key`, when its inputs have not moved.
    pub fn preview_for(&self, key: u64) -> Option<PromptView> {
        self.prompt_preview
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, view)| view.clone())
    }

    pub fn store_preview(&mut self, key: u64, view: PromptView) {
        self.prompt_preview = Some((key, view));
    }

    /// A preset/formatting change invalidated the cached prompt.
    pub fn invalidate_prompt(&mut self) {
        self.prompt_fp = None;
    }

    /// Whether the recount interval elapsed (or no count ran yet).
    pub fn recount_due(&self, interval: Duration) -> bool {
        self.stats_at.is_none_or(|t| t.elapsed() >= interval)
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
        self.tokens
            .request(backend, &self.prompt_text, &self.prompt_messages, cpt)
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
    /// Key the checker's name list was last built under (persona
    /// generation + the identities it depends on): unchanged, the
    /// per-frame persona directory scan is skipped entirely.
    names_key: Option<u64>,
}

impl Default for SpellState {
    fn default() -> Self {
        SpellState {
            checker: None,
            menu: None,
            key: 0,
            since: Instant::now(),
            names_key: None,
        }
    }
}

impl SpellState {
    pub fn is_on(&self) -> bool {
        self.checker.is_some()
    }

    pub fn checker(&self) -> Option<&crate::spell::Checker> {
        self.checker.as_ref()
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
                self.names_key = None;
            }
        } else {
            self.checker = None;
            self.menu = None;
            self.names_key = None;
        }
    }

    /// Whether the name list was already built under `key`.
    pub fn names_fresh(&self, key: u64) -> bool {
        self.names_key == Some(key)
    }

    pub fn set_names_key(&mut self, key: u64) {
        self.names_key = Some(key);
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

/// Revision counters stamped onto off-thread jobs, plus the newest chat
/// revision waiting to be flushed. Moving them together keeps a mutation
/// point from bumping one counter but forgetting the other bookkeeping.
#[derive(Default)]
pub struct RevisionState {
    chat: u64,
    settings: u64,
    preset: u64,
    next_job_id: u64,
    dirty_chat: u64,
}

impl RevisionState {
    pub fn current(&self, session: u64, conn_rev: u64) -> Stamp {
        Stamp {
            session,
            chat_rev: self.chat,
            settings_rev: self.settings,
            preset_rev: self.preset,
            conn_rev,
            job_id: self.next_job_id,
        }
    }

    /// A fresh stamp for a job dispatched now.
    pub fn next(&mut self, session: u64, conn_rev: u64) -> Stamp {
        self.next_job_id += 1;
        self.current(session, conn_rev)
    }

    pub fn bump_chat(&mut self) -> u64 {
        self.chat += 1;
        self.dirty_chat = self.chat;
        self.chat
    }

    pub fn bump_settings(&mut self) {
        self.settings += 1;
    }

    pub fn bump_preset(&mut self) {
        self.preset += 1;
    }

    pub fn preset_rev(&self) -> u64 {
        self.preset
    }

    pub fn dirty_chat(&self) -> u64 {
        self.dirty_chat
    }

    pub fn clear_dirty_chat(&mut self) {
        self.dirty_chat = 0;
    }
}

/// Terminal capabilities and the phone keyboard/mouse handoff.
pub struct TerminalState {
    mouse: bool,
    touch: bool,
    max_rows: u16,
    kbd_up: bool,
    mouse_back_at: Option<Instant>,
}

impl Default for TerminalState {
    fn default() -> Self {
        TerminalState {
            mouse: true,
            touch: false,
            max_rows: 0,
            kbd_up: false,
            mouse_back_at: None,
        }
    }
}

impl TerminalState {
    pub fn mouse(&self) -> bool {
        self.mouse
    }

    pub fn set_mouse(&mut self, on: bool) {
        self.mouse = on;
    }

    pub fn touch(&self) -> bool {
        self.touch
    }

    pub fn set_touch(&mut self, touch: bool) {
        self.touch = touch;
    }

    pub fn set_max_rows(&mut self, rows: u16) {
        self.max_rows = rows;
    }

    pub fn keyboard_up(&self) -> bool {
        self.kbd_up
    }

    /// The terminal changed size: remember the tallest height and whether the
    /// new height looks like an on-screen keyboard opening.
    pub fn on_resize(&mut self, rows: u16) {
        self.max_rows = self.max_rows.max(rows);
        self.kbd_up = self.max_rows > 0 && (rows as u32) * 10 < (self.max_rows as u32) * 8;
    }

    pub fn mouse_back_at(&self) -> Option<Instant> {
        self.mouse_back_at
    }

    pub fn set_mouse_back_at(&mut self, at: Option<Instant>) {
        self.mouse_back_at = at;
    }

    pub fn take_mouse_back_at(&mut self) -> Option<Instant> {
        self.mouse_back_at.take()
    }
}

/// One saved message's rendered lines, kept so redrawing the chat (typing,
/// scrolling, hovering, a streaming reply) does not parse its Markup again.
/// Shared behind `Arc`: a cache hit or store never deep-clones the lines.
#[derive(Clone)]
pub struct CachedMessage {
    pub lines: std::sync::Arc<[ratatui::text::Line<'static>]>,
    pub header_len: usize,
    /// Number of thinking-block lines placed between the header and the body.
    pub reasoning_len: usize,
    pub slots: std::sync::Arc<[crate::inlineimg::ImageSlot]>,
}

/// One frame's transcript as shared per-message segments, so building
/// a frame never clones the cached lines: hits push an `Arc` clone.
/// Only `visible` (the on-screen window) materializes `Line`s.
#[derive(Default)]
pub struct FrameLines {
    /// `(lines, effective length)`: the length is the arc's, except
    /// possibly the last segment after `pop_trailing` dropped the
    /// end-of-transcript separator row.
    segments: Vec<(std::sync::Arc<[ratatui::text::Line<'static>]>, usize)>,
    total: usize,
}

impl FrameLines {
    pub fn len(&self) -> usize {
        self.total
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn push(&mut self, lines: std::sync::Arc<[ratatui::text::Line<'static>]>) {
        let len = lines.len();
        self.total += len;
        self.segments.push((lines, len));
    }

    /// Drop the last line (the end-of-transcript separator row).
    /// Returns whether there was a line to drop.
    pub fn pop_trailing(&mut self) -> bool {
        if self.total == 0 {
            return false;
        }
        self.total -= 1;
        for seg in self.segments.iter_mut().rev() {
            if seg.1 > 0 {
                seg.1 -= 1;
                break;
            }
        }
        true
    }

    /// Cloned `lines[start..end]`: the only materialization this type
    /// does, sized by the caller's window (the viewport), not the chat.
    pub fn visible(&self, start: usize, end: usize) -> Vec<ratatui::text::Line<'static>> {
        let end = end.min(self.total);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(end - start);
        let mut base = 0usize;
        for (arc, len) in &self.segments {
            let seg_end = base + *len;
            if seg_end > start && base < end {
                let lo = start.max(base) - base;
                let hi = end.min(seg_end) - base;
                out.extend(arc[lo..hi].iter().cloned());
            }
            base = seg_end;
            if base >= end {
                break;
            }
        }
        out
    }

    /// Every line, cloned (the test wrapper's whole-transcript view).
    #[cfg(test)]
    pub fn flatten(&self) -> Vec<ratatui::text::Line<'static>> {
        self.visible(0, self.total)
    }
}
pub(super) struct PendingCache {
    pub(super) job_id: u64,
    pub(super) width: usize,
    pub(super) mode: crate::markup::MarkupMode,
    pub(super) image_mode: crate::markup::ImageRenderMode,
    pub(super) flipped: bool,
    /// The shown text at parse time; a later frame may reuse the parse
    /// while its shown text still starts with this (same reply, grown).
    pub(super) shown_prefix: String,
    pub(super) at: Instant,
    pub(super) header_len: usize,
    pub(super) mid_len: usize,
    pub(super) lines: std::sync::Arc<[ratatui::text::Line<'static>]>,
    pub(super) slots: std::sync::Arc<[crate::inlineimg::ImageSlot]>,
}

/// Long streaming replies re-parse at most this often (see `PendingCache`).
pub(super) const PENDING_PARSE_THROTTLE: Duration = Duration::from_millis(100);

/// Cache bound: past this, the least-recently-used entry is evicted —
/// never the whole cache (a resize or a long chat used to rebuild
/// every message on the next frames).
const CACHE_MAX: usize = 512;

/// Display-only render state: thinking-block flips, recorded line ranges and
/// the preset display-transform cache. Nothing here is saved or sent.
#[derive(Default)]
pub struct RenderState {
    thinking_toggled: std::collections::HashSet<usize>,
    reasoning_ranges: Vec<(usize, usize, usize)>,
    pending_thinking_flipped: bool,
    pending_reasoning_range: Option<(usize, usize)>,
    regex_cache: std::collections::HashMap<(usize, u64), (String, u64)>,
    inline_slots: Vec<crate::inlineimg::ImageSlot>,
    /// Rendered saved messages and reasoning blocks. Values carry the
    /// tick they were last used at, for bounded LRU eviction; keys hash
    /// the chat revision and every other input that affects the lines.
    message_cache: std::collections::HashMap<u64, (std::sync::Arc<CachedMessage>, u64)>,
    reasoning_cache:
        std::collections::HashMap<u64, (std::sync::Arc<[ratatui::text::Line<'static>]>, u64)>,
    cache_tick: u64,
    pending_cache: Option<PendingCache>,
    /// When a throttled stream parse was reused for newer text, the time
    /// that text is due a fresh parse; the event loop wakes to draw it even
    /// if the model pauses and sends nothing else.
    pending_refresh: Option<Instant>,
    /// The theme the caches were built under; a change clears them.
    cache_theme: Option<crate::theme::Theme>,
}

/// Remove the least-recently-used entry (smallest tick) from `map`.
fn evict_oldest<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut std::collections::HashMap<K, (V, u64)>,
) {
    let oldest = map
        .iter()
        .min_by_key(|(_, (_, tick))| *tick)
        .map(|(k, _)| k.clone());
    if let Some(k) = oldest {
        map.remove(&k);
    }
}

impl RenderState {
    /// Clear the render caches if the theme changed since they were built.
    pub fn sync_render_theme(&mut self, theme: crate::theme::Theme) {
        if self.cache_theme != Some(theme) {
            self.cache_theme = Some(theme);
            self.message_cache.clear();
            self.reasoning_cache.clear();
            self.pending_cache = None;
        }
    }

    fn tick(&mut self) -> u64 {
        self.cache_tick += 1;
        self.cache_tick
    }

    pub fn cached_message(&mut self, key: u64) -> Option<std::sync::Arc<CachedMessage>> {
        let tick = self.tick();
        let hit = self.message_cache.get_mut(&key)?;
        hit.1 = tick;
        Some(hit.0.clone())
    }

    #[cfg(test)]
    pub fn cached_message_count(&self) -> usize {
        self.message_cache.len()
    }

    pub fn cache_message(&mut self, key: u64, value: std::sync::Arc<CachedMessage>) {
        let tick = self.tick();
        if !self.message_cache.contains_key(&key) && self.message_cache.len() >= CACHE_MAX {
            evict_oldest(&mut self.message_cache);
        }
        self.message_cache.insert(key, (value, tick));
    }

    pub fn cached_reasoning(
        &mut self,
        key: u64,
    ) -> Option<std::sync::Arc<[ratatui::text::Line<'static>]>> {
        let tick = self.tick();
        let hit = self.reasoning_cache.get_mut(&key)?;
        hit.1 = tick;
        Some(hit.0.clone())
    }

    pub fn cache_reasoning(
        &mut self,
        key: u64,
        value: std::sync::Arc<[ratatui::text::Line<'static>]>,
    ) {
        let tick = self.tick();
        if !self.reasoning_cache.contains_key(&key) && self.reasoning_cache.len() >= CACHE_MAX {
            evict_oldest(&mut self.reasoning_cache);
        }
        self.reasoning_cache.insert(key, (value, tick));
    }

    /// The streaming reply's last parse (see `PendingCache`).
    pub(super) fn pending_cache(&self) -> Option<&PendingCache> {
        self.pending_cache.as_ref()
    }

    pub(super) fn store_pending_cache(&mut self, cache: PendingCache) {
        self.pending_cache = Some(cache);
    }

    /// A frame reused a throttled streaming parse for newer text: make sure
    /// another frame is drawn once its re-parse is due, even if no further
    /// chunks or input arrive.
    pub(super) fn schedule_pending_refresh(&mut self, at: Instant) {
        self.pending_refresh = Some(self.pending_refresh.map_or(at, |old| old.min(at)));
    }

    /// When the next scheduled streaming re-parse frame is due, if any.
    pub fn next_redraw_at(&self) -> Option<Instant> {
        self.pending_refresh
    }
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

    /// The chat was replaced (e.g. `/new`): display state keyed by message
    /// index or the previous reply belongs to the old conversation.
    pub fn reset_chat(&mut self) {
        self.thinking_toggled.clear();
        self.pending_thinking_flipped = false;
        self.pending_reasoning_range = None;
        self.pending_cache = None;
        self.regex_cache.clear();
    }

    /// Start a frame: the previous frame's measured thinking ranges are stale.
    pub fn begin_frame(&mut self) {
        self.reasoning_ranges.clear();
        self.pending_reasoning_range = None;
        self.inline_slots.clear();
        self.pending_refresh = None;
    }

    pub fn push_image_slot(&mut self, slot: crate::inlineimg::ImageSlot) {
        self.inline_slots.push(slot);
    }

    pub fn image_slots(&self) -> &[crate::inlineimg::ImageSlot] {
        &self.inline_slots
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

    pub fn regex_cached(&mut self, key: (usize, u64)) -> Option<String> {
        let tick = self.tick();
        let hit = self.regex_cache.get_mut(&key)?;
        hit.1 = tick;
        Some(hit.0.clone())
    }

    pub fn cache_regex(&mut self, key: (usize, u64), value: String) {
        let tick = self.tick();
        if !self.regex_cache.contains_key(&key) && self.regex_cache.len() >= CACHE_MAX {
            evict_oldest(&mut self.regex_cache);
        }
        self.regex_cache.insert(key, (value, tick));
    }
}

/// Transient pointer state: manual input-box scrolling, the pending left
/// button press that may turn into a swipe or a tap, and the phone wheel
/// burst detector.
#[derive(Default)]
pub struct PointerState {
    input_scroll: Option<usize>,
    press: Option<(u16, u16)>,
    wheel_burst: Option<WheelBurst>,
    hover: Option<(u16, u16)>,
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

    /// The pointer position from the last mouse event, for button hover.
    pub fn hover(&self) -> Option<(u16, u16)> {
        self.hover
    }

    pub fn set_hover(&mut self, at: Option<(u16, u16)>) {
        self.hover = at;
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
            return (
                WheelAction::Swipe(if dx < 0 { 1 } else { -1 }),
                Some(b.scroll0),
            );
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
#[derive(Default)]
pub struct PathState {
    cache: crate::pathcomp::Cache,
    open: bool,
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
    use crate::settings::Settings;

    fn services() -> std::sync::Arc<Services> {
        std::sync::Arc::new(Services::new().expect("client"))
    }

    #[test]
    fn revisions_bump_independently_and_carry_dirty_chat() {
        let mut r = RevisionState::default();
        let s0 = r.current(1, 7);
        assert_eq!(
            (s0.chat_rev, s0.settings_rev, s0.preset_rev, s0.conn_rev),
            (0, 0, 0, 7)
        );
        let s1 = r.next(1, 7);
        assert_eq!(s1.job_id, 1);
        assert_eq!(r.bump_chat(), 1);
        assert_eq!(r.dirty_chat(), 1);
        r.bump_settings();
        r.bump_preset();
        let s2 = r.current(1, 7);
        assert_eq!((s2.chat_rev, s2.settings_rev, s2.preset_rev), (1, 1, 1));
        assert_eq!(r.preset_rev(), 1);
        r.clear_dirty_chat();
        assert_eq!(r.dirty_chat(), 0);

        // merged: config_state_keeps_identity_and_snapshots_together

        let legacy = Settings::new(serde_json::json!({"main_api": "openai"}));
        let mut c = ConfigState::new(
            legacy.prompt(),
            FileSnapshots::new(
                crate::persona::Persona::default(),
                None,
                Formatting::default(),
            ),
            "Me".into(),
            "Title".into(),
            "description".into(),
            4,
        );
        assert_eq!(c.api().main_api, "openai");
        assert_eq!(c.user_name(), "Me");
        assert_eq!(c.persona_title(), "Title");
        assert_eq!(c.persona_text(), "description");
        assert_eq!(c.persona_position(), 4);
        let before = c.version();
        c.bump_version();
        assert_eq!(c.version(), before + 1);
        c.set_persona("You", "", "new", 0);
        assert_eq!(c.user_name(), "You");
        assert_eq!(c.persona_text(), "new");
        c.files_mut().set_preset_fingerprint(Some((1, 2)));
        assert_eq!(c.files().preset_fingerprint(), Some((1, 2)));

        // merged: history_state_keeps_entries_and_draft_together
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

    #[test]
    fn frame_lines_slice_across_segments_and_pop_trailing() {
        use ratatui::text::Line;
        let seg = |words: &[&str]| {
            std::sync::Arc::from(
                words
                    .iter()
                    .map(|w| Line::from(w.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        let text = |lines: &[Line<'static>]| {
            lines
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let mut f = FrameLines::default();
        assert!(f.is_empty());
        assert!(!f.pop_trailing());
        f.push(seg(&["a", "b"]));
        f.push(seg(&[]));
        f.push(seg(&["c", "d", "e"]));
        assert_eq!(f.len(), 5);
        assert_eq!(text(&f.visible(0, 5)), ["a", "b", "c", "d", "e"]);
        assert_eq!(text(&f.visible(1, 4)), ["b", "c", "d"]);
        assert_eq!(text(&f.visible(4, 99)), ["e"]);
        assert!(f.visible(5, 5).is_empty());
        // Popping the trailing separator row shortens the last segment
        // without touching the shared arc's other lines.
        assert!(f.pop_trailing());
        assert_eq!(f.len(), 4);
        assert_eq!(text(&f.visible(0, 99)), ["a", "b", "c", "d"]);
        assert!(f.visible(4, 2).is_empty(), "an inverted range is empty");
        assert!(f.visible(99, 100).is_empty());
        assert_eq!(text(&f.visible(0, usize::MAX)).len(), 4);
        assert!(f.pop_trailing());
        assert_eq!(text(&f.flatten()), ["a", "b", "c"]);
    }

    #[test]
    fn terminal_state_remembers_keyboard_resize() {
        let mut t = TerminalState::default();
        assert!(t.mouse());
        assert!(!t.touch());
        t.set_touch(true);
        assert!(t.touch());
        t.on_resize(40);
        assert!(!t.keyboard_up());
        t.on_resize(25);
        assert!(
            t.keyboard_up(),
            "a much shorter terminal looks like a keyboard"
        );
        t.set_mouse_back_at(Some(Instant::now()));
        assert!(t.take_mouse_back_at().is_some());
        assert!(t.take_mouse_back_at().is_none());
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
        s.install(
            crate::persona::Persona::default(),
            None,
            Formatting::default(),
            None,
        );
        assert!(
            !s.checking(),
            "installing a finished snapshot ends the check"
        );
    }

    #[test]
    fn stats_cache_follows_the_fingerprint() {
        let mut s = StatsState::new(services());
        assert!(s.recount_due(Duration::from_millis(400)));
        assert_eq!(s.prompt_for(7), None);
        s.store_prompt(7, "the prompt".into(), Vec::new());
        assert_eq!(s.prompt_for(7), Some("the prompt"));
        assert_eq!(s.prompt_for(8), None);
        s.invalidate_prompt();
        assert_eq!(s.prompt_for(7), None);
        s.set_stats(ChatStats {
            messages: 2,
            tokens: 10,
            exact: true,
        });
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
        s.set_menu(SpellMenu {
            range: (0, 1),
            word: "x".into(),
            sugg: vec![],
            sel: 0,
        });
        assert!(s.has_menu());
        s.touch(10);
        assert!(!s.has_menu());
        s.set_menu(SpellMenu {
            range: (0, 1),
            word: "x".into(),
            sugg: vec![],
            sel: 0,
        });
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
        r.cache_regex((0, 1), "x".into());
        assert!(r.regex_cached((0, 1)).is_some());
        r.clear_regex_cache();
        assert!(r.regex_cached((0, 1)).is_none());
        r.set_toggled(2);
        r.set_pending_flipped(true);
        r.set_pending_range((0, 3));
        r.reset_chat();
        assert!(!r.is_toggled(2));
        assert!(!r.pending_flipped());
        assert_eq!(r.pending_range(), None);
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
}
