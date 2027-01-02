//! The plain data types of the chat screen: what a pending reply, an edit, a
//! window or the completion menu is. `App` itself is in `mod.rs`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Shown when a reply is asked for without an API connection.
pub(super) const NO_CONNECTION: &str =
    "no API connection: type /api, add one and press `a` to use it";

/// A generation whose prompt is being built on the Prompt lane
///: everything `start_generation_mode` decided before the
/// build, applied when the stamped `UiMsg::PromptReady` lands.
pub struct PendingGen {
    pub(super) stamp: crate::services::Stamp,
    pub(super) conn: crate::conn::Connection,
    pub(super) replace_last: bool,
    pub(super) reset: bool,
    pub(super) continue_from: Option<String>,
    pub(super) impersonate: bool,
    /// `/impersonate`: the input box as it was when asked for, restored
    /// if the impersonation fails or comes back empty.
    pub(super) box_before: String,
    /// Offer registered plugin tools on this request (off for impersonation,
    /// continuations, and the final answer after the tool-round cap).
    pub(super) allow_tools: bool,
}

/// A reply that is currently streaming in.
pub struct Pending {
    /// Everything received so far. This is what finishing saves, whole,
    /// whatever `shown` has reached.
    pub(super) text: String,
    /// Bytes of `text` revealed on screen so far (always on a char
    /// boundary): the display throttle (`streaming_speed` in
    /// `/formatting`) lets this lag behind `text.len()`. The generation
    /// itself is never slowed down.
    pub(super) shown: usize,
    /// Chunks received but not yet shown, oldest first: `(streamed tokens
    /// in the chunk, its length in bytes)`. `shown` plus these lengths is
    /// always `text.len()`.
    pub(super) queue: VecDeque<(usize, usize)>,
    /// Tokens earned towards showing the queued chunks but not yet spent,
    /// with the fraction kept, so a slow speed still advances a token (one
    /// streamed piece) at a time.
    pub(super) credit: f64,
    /// When `credit` was last topped up.
    pub(super) shown_at: Instant,
    /// True when this generation takes the place of the last assistant message
    /// (as a new swipe, or, with `reset`, instead of all its swipes).
    pub(super) replace_last: bool,
    /// Set by /regen and Ctrl+R: the new reply replaces the message and every
    /// swipe it had. Only an actual swipe (arrow key, tap, drag) adds one.
    pub(super) reset: bool,
    pub(super) started: String,
    /// Set when continuing the last message: the text it had when we started.
    /// The streamed text is appended to it.
    pub(super) continue_from: Option<String>,
    /// A pass of `/summarize`: the text is a summary, not a reply, and is
    /// handled by `finish_summary_pass`.
    pub(super) summary: bool,
    /// `/impersonate`: the text is the user's next message, written for
    /// them; it streams into the input box live and never into the chat.
    pub(super) impersonate: bool,
    /// `/impersonate`: the input box as it was when asked for, restored
    /// if the impersonation fails or comes back empty.
    pub(super) box_before: String,
    /// Reasoning received so far, kept apart from `text` (see
    /// `gen::GenEvent::Reason`); stored on the finished message when the
    /// preset shows thoughts.
    pub(super) reasoning: String,
    /// The stream has ended but the display throttle still has chunks to
    /// show: the finish is parked here and the reply is only completed
    /// once `queue` has drained at the streaming speed (Esc completes it
    /// at once, keeping everything received).
    pub(super) end: Option<Outcome>,
    /// Incremental leak-guard state for `/impersonate` (see
    /// `sync_impersonate_box`): only the newly revealed suffix is
    /// scrubbed per chunk instead of the whole text so far.
    pub(super) imp: ImpState,
    /// Complete tool calls the model requested in this turn (merged from
    /// stream deltas); executed in `finish_generation`.
    pub(super) tool_calls: Vec<crate::tools::ToolCall>,
}

/// Incremental scrub state for an impersonation streaming into the
/// input box: the guard, how much of the shown text it has eaten, the
/// cleaned text accumulated so far (with any `Name:` prefix stripped
/// once decided), and how much of it the box already shows.
pub(super) struct ImpState {
    pub(super) guard: crate::leakguard::LeakGuard,
    pub(super) fed: usize,
    pub(super) text: String,
    pub(super) prefix_buf: String,
    pub(super) prefix_done: bool,
    pub(super) boxed: usize,
}

impl ImpState {
    pub(super) fn new() -> ImpState {
        ImpState {
            guard: crate::leakguard::LeakGuard::new(&[], &[]),
            fed: 0,
            text: String::new(),
            prefix_buf: String::new(),
            prefix_done: false,
            boxed: 0,
        }
    }
}

impl Pending {
    /// A streaming reply with `text` already received and shown (tests in
    /// other modules cannot fill in every field themselves).
    #[cfg(test)]
    pub(crate) fn streamed(text: &str) -> Pending {
        Pending {
            text: text.to_string(),
            shown: text.len(),
            queue: VecDeque::new(),
            credit: 0.0,
            shown_at: Instant::now(),
            replace_last: false,
            reset: false,
            started: String::new(),
            continue_from: None,
            summary: false,
            impersonate: false,
            box_before: String::new(),
            reasoning: String::new(),
            end: None,
            imp: ImpState::new(),
            tool_calls: Vec::new(),
        }
    }

    /// Test helper: make the streaming reply an impersonation with this
    /// draft to restore on failure.
    #[cfg(test)]
    pub fn set_impersonation(&mut self, box_before: &str) {
        self.impersonate = true;
        self.box_before = box_before.to_string();
    }

    /// The part of the reply the screen may show right now.
    pub fn shown_text(&self) -> &str {
        let mut end = self.shown.min(self.text.len());
        while end > 0 && !self.text.is_char_boundary(end) {
            end -= 1;
        }
        &self.text[..end]
    }

    /// Add a received chunk and the streamed tokens it carries (0 = not
    /// counted, shown as soon as its turn comes).
    pub fn push_chunk(&mut self, text: &str, tokens: usize) {
        self.text.push_str(text);
        self.queue.push_back((tokens, text.len()));
    }

    /// Append streamed reasoning (a summary pass discards reasoning).
    pub fn push_reasoning(&mut self, text: &str) {
        if !self.summary {
            self.reasoning.push_str(text);
        }
    }

    /// Park the stream outcome while the display throttle drains.
    pub(super) fn park_end(&mut self, outcome: Outcome) {
        self.end = Some(outcome);
    }

    /// Take a parked outcome once the throttle queue is empty.
    pub(super) fn take_parked_end(&mut self) -> Option<Outcome> {
        if self.end.is_some() && self.queue.is_empty() {
            self.end.take()
        } else {
            None
        }
    }

    /// Whether the stream ended and the display queue is drained.
    pub fn drain_ready(&self) -> bool {
        self.end.is_some() && self.queue.is_empty()
    }

    /// Reveal more of the received text, at `tokens_per_sec` streamed
    /// tokens per second (0 = everything, as it arrives): a chunk is shown
    /// whole once the tokens it carries have been earned. Time spent with
    /// nothing waiting to be shown earns no credit, so a long pause before
    /// the first token does not flood the screen when it lands.
    pub fn reveal(&mut self, tokens_per_sec: usize, now: Instant) {
        if tokens_per_sec == 0 {
            self.shown = self.text.len();
            self.queue.clear();
            self.credit = 0.0;
            self.shown_at = now;
            return;
        }
        if self.queue.is_empty() {
            self.credit = 0.0;
            self.shown_at = now;
            return;
        }
        let dt = now.duration_since(self.shown_at).as_secs_f64();
        self.shown_at = now;
        self.credit += dt * tokens_per_sec as f64;
        while let Some(&(tokens, len)) = self.queue.front() {
            if tokens as f64 > self.credit {
                break;
            }
            self.queue.pop_front();
            self.shown += len;
            self.credit -= tokens as f64;
        }
        if self.queue.is_empty() {
            self.credit = 0.0;
        }
    }
}

/// Which greeting of the character card a chat's first message shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GreetingSlot {
    /// The card's `first_mes`.
    First,
    /// `alternate_greetings[n]`, counting only the non-empty ones (the chat
    /// is built from that list too, see `make_greeting`).
    Alt(usize),
    /// A greeting being written for the card by `/new-greeting`; not on the card yet.
    New,
}

/// A message being edited in the input box.
pub struct Editing {
    /// Index into `chat.messages`.
    pub(super) idx: usize,
    /// What was in the input box before the edit started (text, cursor).
    pub(super) draft: (String, usize),
    /// Which card greeting this message is (decided when the edit starts,
    /// from the text it had then), or `None` when it is not one.
    pub(super) slot: Option<GreetingSlot>,
}

/// Where to go after the chat screen closes (`None`: leave the program).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Exit {
    /// Open this chat (file name) of the character with this avatar.
    Chat { avatar: String, file: String },
    /// Start a new chat with the same character.
    NewChat,
    /// Chat with another character (its card file name).
    Character(String),
    /// The `choose a character` window, as at start-up (the character's last
    /// chat was deleted, or the character of this chat was).
    Pick,
}

/// What the choose-one window (`App::picker`) is choosing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickKind {
    Characters,
    Chats,
    Personas,
    SysPrompts,
}

/// Which page of the `/presets` edit session is showing: the preset form
/// itself, then blocks, variables and lint — pages in one tabbed window,
/// like `/prompt`'s two pages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PresetScreenKind {
    Form,
    Blocks,
    Vars,
    Lint,
}

impl PresetScreenKind {
    /// Title labels of the edit session's pages, in tab order.
    pub const TABS: [&'static str; 4] = ["1 preset", "2 blocks", "3 preset vars", "4 lint"];

    pub fn tab_index(self) -> usize {
        match self {
            PresetScreenKind::Form => 0,
            PresetScreenKind::Blocks => 1,
            PresetScreenKind::Vars => 2,
            PresetScreenKind::Lint => 3,
        }
    }

    pub fn at_tab(index: usize) -> PresetScreenKind {
        match index % 4 {
            0 => PresetScreenKind::Form,
            1 => PresetScreenKind::Blocks,
            2 => PresetScreenKind::Vars,
            _ => PresetScreenKind::Lint,
        }
    }
}

/// The `/presets` tabbed edit session: the preset form, blocks, variables
/// and lint pages for one preset, edited full-screen like `/lore`.
pub struct PresetScreen {
    pub(crate) kind: PresetScreenKind,
    /// The preset being edited (`preset::NONE_ID` for the built-in).
    pub(crate) preset_id: Option<String>,
    /// Working copy of the preset being edited, for every page: viewing a
    /// preset never activates it (no sampler apply, no `api.yaml` write, no
    /// active-preset switch) — edits save to this preset's own file via
    /// `save_screen_preset`.
    pub(crate) preset: Option<crate::preset::Preset>,
    /// Selected row within the kind's visible rows.
    pub(crate) sel: usize,
    pub(crate) scroll: usize,
    /// Text rows the screen shows (set by the draw).
    pub(crate) page: usize,
    /// The block filter line at the last draw (empty when not filtering).
    pub(crate) filter_rect: ratatui::layout::Rect,
    /// Block-name filter text (empty = no filter).
    pub(crate) filter: String,
    /// Typing into the filter right now (`/` toggles).
    pub(crate) filtering: bool,
    /// Block identifier waiting for a delete confirmation (`d` then `y`).
    pub(crate) confirm_delete: Option<String>,
    /// Message shown at the bottom of the screen.
    pub(crate) note: Option<(String, bool)>,
    /// Index of the `prompt_order` group shown/edited on the blocks page
    /// (character-specific orders can be selected with `[` / `]`).
    pub(crate) order_group: usize,
    /// Numeric id and name of the chat character, for per-character order
    /// creation and character-aware dry-run/lint.
    pub(crate) character_id: Option<i64>,
    pub(crate) character_name: Option<String>,
}

impl PresetScreen {
    /// The built-in non-deletable `none` preset is being edited.
    pub(crate) fn is_builtin_none(&self) -> bool {
        self.preset_id.as_deref() == Some(crate::preset::NONE_ID)
            || self
                .preset
                .as_ref()
                .is_some_and(|p| p.id == crate::preset::NONE_ID)
    }

    pub(crate) fn new(kind: PresetScreenKind) -> PresetScreen {
        PresetScreen {
            kind,
            preset_id: None,
            preset: None,
            sel: 0,
            scroll: 0,
            page: 10,
            filter_rect: ratatui::layout::Rect::default(),
            filter: String::new(),
            filtering: false,
            confirm_delete: None,
            note: None,
            order_group: 0,
            character_id: None,
            character_name: None,
        }
    }
}

/// Key of the "new chat" row of the `/chats` window.
pub(super) const NEW_CHAT: &str = "\u{0}new";

/// Key of the "new persona" row of the `/persona` window.
pub(super) const NEW_PERSONA: &str = "\u{0}new";

/// Key of the "new system prompt" row of the `/system` window.
pub(super) const NEW_SYSPROMPT: &str = "\u{0}new";

/// The persona form (`App::card_modal`) is open for this persona.
pub(super) struct PersonaEdit {
    /// `None`: a new persona is being made.
    pub(super) avatar: Option<String>,
}

/// The `/prompt` window: the prompt of the next reply, as text, on two
/// pages: the pre-prompt (everything before the messages) and the
/// post-prompt (the last `textgen::POST_MESSAGES` messages and the cue).
#[derive(Clone)]
pub struct PromptView {
    /// The two pages, tidied for the screen (no tabs or control characters).
    pub texts: [String; 2],
    /// The page showing (0 pre-prompt, 1 post-prompt).
    pub tab: usize,
    /// Window title: size of the whole prompt.
    pub title: String,
    /// First visible row (`ui::draw_prompt_modal` keeps it in range).
    pub scroll: usize,
    /// Text rows the window shows, for PgUp / PgDn (set when drawing).
    pub page: usize,
    /// A first `g` was typed in the prompt window, waiting for `gg`.
    pub pending_g: bool,
    /// `text` cut into screen rows for the width in `wrapped_w`.
    pub wrapped: Vec<String>,
    pub wrapped_w: usize,
}

impl PromptView {
    /// Show page `tab` (from its top); the same page again changes nothing.
    pub fn set_tab(&mut self, tab: usize) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = 0;
            self.wrapped.clear();
        }
    }
}

/// The system prompt form (`App::card_modal`) is open for this prompt.
pub(super) struct SysEdit {
    /// `None`: a new system prompt is being made.
    pub(super) id: Option<String>,
}

pub(super) enum Outcome {
    Done,
    Stopped,
    Failed(String),
}

/// Totals of the chat for the status row.
#[derive(Default, Clone, Copy)]
pub struct ChatStats {
    pub messages: usize,
    pub tokens: usize,
    /// Counted by the server; `false` while (some of) it is an estimate.
    pub exact: bool,
}

/// The `/command` completion menu (see `App::completion`).
#[derive(Default)]
pub struct Comp {
    /// What was typed before Tab / the arrows started filling commands in
    /// (without the slash). `None`: nothing has been picked from the menu.
    pub(super) base: Option<String>,
    /// Which entry of the menu for `base` is filled in.
    pub(super) sel: usize,
    /// A command was just chosen with the mouse: the menu stays shut until
    /// the next key.
    pub(super) done: bool,
}

/// The spelling menu (opened with Tab on a misspelled word).
pub struct SpellMenu {
    /// The misspelled word the cursor is in (char range in the box).
    pub range: (usize, usize),
    pub word: String,
    pub sugg: Vec<String>,
    pub sel: usize,
}

/// How long the cursor rests in a misspelled word before it is underlined.
pub(crate) const SPELL_DELAY: Duration = Duration::from_millis(1000);

/// A run of mouse-wheel events from one finger drag (see `App::wheel_gesture`).
pub(super) struct WheelBurst {
    pub(super) last: Instant,
    pub(super) x0: u16,
    pub(super) y0: u16,
    /// Chat scroll position before the drag started.
    pub(super) scroll0: usize,
    pub(super) fired: bool,
}

/// What to do with one wheel event.
pub enum WheelAction {
    Scroll,
    Ignore,
    Swipe(i32),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(at: Instant) -> Pending {
        Pending {
            text: String::new(),
            shown: 0,
            queue: VecDeque::new(),
            credit: 0.0,
            shown_at: at,
            replace_last: false,
            reset: false,
            started: String::new(),
            continue_from: None,
            summary: false,
            impersonate: false,
            box_before: String::new(),
            reasoning: String::new(),
            end: None,
            imp: ImpState::new(),
            tool_calls: Vec::new(),
        }
    }

    #[test]
    fn reveal_is_instant_at_zero_and_paced_by_tokens_otherwise() {
        let t0 = Instant::now();
        // 0 tokens per second: everything, as it arrives (the default).
        let mut p = pending(t0);
        p.push_chunk("hello ", 1);
        p.push_chunk("world", 1);
        p.reveal(0, t0);
        assert_eq!(p.shown_text(), "hello world");
        // 10 tokens per second: 100ms earns one token's chunk, whole.
        let mut p = pending(t0);
        p.push_chunk("hello ", 1);
        p.push_chunk("world", 1);
        p.reveal(10, t0 + Duration::from_millis(50));
        assert_eq!(p.shown_text(), ""); // half a token earns nothing yet
        p.reveal(10, t0 + Duration::from_millis(100));
        assert_eq!(p.shown_text(), "hello ");
        // Enough time shows the rest, and the received text is untouched.
        p.reveal(10, t0 + Duration::from_secs(5));
        assert_eq!(p.shown_text(), "hello world");
        assert_eq!(p.text, "hello world");
        // A chunk the guard merged (several tokens) waits until they are earned.
        let mut p = pending(t0);
        p.push_chunk("hello world", 3);
        p.reveal(10, t0 + Duration::from_millis(200));
        assert_eq!(p.shown_text(), "");
        p.reveal(10, t0 + Duration::from_millis(300));
        assert_eq!(p.shown_text(), "hello world");

        // merged: reveal_does_not_bank_time_spent_with_nothing_to_show

        let t0 = Instant::now();
        let mut p = pending(t0);
        // A long wait for the first token earns nothing.
        p.reveal(10, t0 + Duration::from_secs(60));
        p.push_chunk("hello ", 1);
        p.push_chunk("world", 1);
        p.reveal(
            10,
            t0 + Duration::from_secs(60) + Duration::from_millis(100),
        );
        assert_eq!(p.shown_text(), "hello ");

        // merged: reveal_shows_uncounted_chunks_and_stops_on_boundaries

        let t0 = Instant::now();
        // A multibyte token is shown whole: `shown` only ever lands on the
        // boundaries the chunks themselves ended at.
        let mut p = pending(t0);
        p.push_chunk("h\u{e9}", 1);
        p.push_chunk("llo", 1);
        p.reveal(10, t0 + Duration::from_millis(100));
        assert_eq!(p.shown_text(), "h\u{e9}");
        assert_eq!(p.shown, "h\u{e9}".len());
        // 0 tokens = not counted (a reply that was not streamed): shown at
        // once, in queue order, whatever the speed.
        let mut p = pending(t0);
        p.push_chunk("whole reply", 0);
        p.reveal(1, t0);
        assert_eq!(p.shown_text(), "whole reply");
    }

    #[test]
    fn shown_text_never_splits_a_multibyte_character() {
        let mut p = pending(Instant::now());
        p.text = "h\u{e9}llo".to_string();
        p.shown = 2; // inside the two-byte é
        assert_eq!(p.shown_text(), "h");
        p.shown = 3; // after the full é
        assert_eq!(p.shown_text(), "h\u{e9}");
        p.shown = usize::MAX;
        assert_eq!(p.shown_text(), "h\u{e9}llo");
    }

    #[test]
    fn pending_transitions_encapsulate_reasoning_and_parked_outcome() {
        let mut p = Pending::streamed("hello");
        p.summary = true;
        p.push_reasoning("ignored");
        assert!(p.reasoning.is_empty());
        p.summary = false;
        p.push_reasoning("kept");
        assert_eq!(p.reasoning, "kept");
        p.push_chunk(" more", 1);
        p.park_end(Outcome::Done);
        assert!(!p.drain_ready(), "queued chunk still draining");
        p.queue.clear();
        assert!(p.drain_ready());
        assert!(matches!(p.take_parked_end(), Some(Outcome::Done)));
        assert!(!p.drain_ready());
    }
}
