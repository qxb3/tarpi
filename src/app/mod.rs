//! Application state and input handling.
//!
//! `App` is the state of the chat screen; everything it can do is spread over
//! the modules below, each one an `impl App` block for one topic (the struct
//! and its constructor are here, the small data types in `types`).
//!
//! | module | what it handles |
//! | --- | --- |
//! | `status` | labels and token statistics for the title and status rows |
//! | `lifecycle` | tick, resize, mouse reporting, leaving, quitting, saving |
//! | `events`, `mouse` | keyboard, and mouse / touch input |
//! | `render` | the chat as lines for the UI |
//! | `cmdline`, `commands` | the input box: completion and history, then sending |
//! | `editing`, `greetings` | editing messages; the card's greetings |
//! | `chat_ops` | one-shot, undo, new / delete chat, regenerate, branches, swipes |
//! | `pickers`, `persona_ui`, `sysprompt_ui`, `prompt_view` | the choose-one windows |
//! | `card_modal`, `note_config` | the `/char`, `/char-img`, `/note`, `/memory` and `/config` windows |
//! | `import_flow` | `/import`, the duplicate question, and the lorebook question after it |
//! | `spellcheck` | spell checking of the input box |
//! | `connection`, `generation` | the API connection, and writing replies |
//! | `summarize` | `/summarize` |
//!
//! The child modules see everything private in this file (`use super::*`),
//! so a field left directly on `App` is visible to all twenty sibling impls.
//! Only genuine chat-screen state stays there. Everything with an invariant
//! or a topic of its own lives in a type with private fields and named
//! transitions:
//!
//! * [`jobs::Jobs`] — the reply being written and its abort handle, prompt
//!   builds, the summarize and import jobs.
//! * [`layout::Layout`] — what the last draw measured.
//! * [`backend::Backend`] — the API connection, its health, revision stamp
//!   and the labels derived from it.
//! * [`state::FileSnapshots`] — persona/sysprompt/formatting snapshots and
//!   their background file check.
//! * [`state::StatsState`] — token counter, cached prompt and status totals.
//! * [`state::SpellState`], [`state::RenderState`], [`state::HistoryState`],
//!   [`state::PathState`], [`state::PointerState`] — spell check/menu,
//!   display caches, history walk, `/import` path menu, pointer bursts.
//! * [`windows::Windows`] — every modal window, picker and pending ask.
//!
//! Each is a plain field of `App` so a handler still reaches it without a
//! borrow dance, but the modules outside the `app` tree only see its public
//! methods.

mod backend;
mod card_modal;
mod chat_ops;
mod cmdline;
mod commands;
mod connection;
mod editing;
mod events;
mod generation;
mod greetings;
mod import_flow;
mod jobs;
mod layout;
mod lifecycle;
mod mouse;
mod note_config;
mod persona_ui;
mod pickers;
mod preset_ui;
mod prompt_view;
mod render;
mod seed;
mod spellcheck;
mod state;
mod status;
mod summarize;
mod sysprompt_ui;
mod types;
mod windows;

use crate::cardedit::CardModal;
use crate::charimg::ImageModal;
use crate::character::Character;
use crate::chat::{self, ChatState};
use crate::cmds;
use crate::config;
use crate::conn;
use crate::formatting;
use crate::gen::{GenEvent, GenMsg};
use crate::health::Health;
use crate::history::History;
use crate::importask::{Action as ImportAskAction, ImportAsk};
use crate::input::{Input, Mode};
use crate::loreask::{Action as LoreAskAction, LoreAsk};
use crate::greetask::{Action as GreetAskAction, GreetAsk};
use crate::greetedit::{Action as GreetEditAction, GreetEdit};
use crate::picker::{Action as PickAction, Item as PickItem, Picker};
use crate::posedit::{Action as PosAction, PosEdit};
use crate::jv::*;
use crate::chatstore;
use crate::charstore;
use crate::note::{self, Note};
use crate::persona;
use crate::prompt;
use crate::prose;
use crate::summary;
use crate::sysprompt;
use crate::services::{Effect, Services, Session, SnapshotData, Stamp, WriterHandle};
use crate::textgen;
use crate::tokens;
use crate::ui;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;
use ratatui::text::Line;
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;

// What the rest of the program uses from `app`.
pub use self::greetings::{make_greeting, sync_greetings};
pub use self::types::{
    ChatStats, Exit, PickKind, Pending, PresetScreen, PresetScreenKind, PromptView, SpellMenu,
};
pub(crate) use self::types::SPELL_DELAY;
// For the child modules, which pick these up with `use super::*`.
use self::backend::Backend;
use self::connection::backend_info;
use self::jobs::Jobs;
use self::layout::Layout;
use self::seed::Seed;
use self::state::{
    FileSnapshots, HistoryState, PathState, PointerState, RenderState, SpellState, StatsState,
};
use self::types::*;
pub use self::windows::Windows;

pub struct App {
    /// The user's full settings.json.
    settings: Value,
    pub character: Character,
    user_name: String,
    /// Title of the active persona (may be empty).
    persona_title: String,
    persona: String,
    persona_position: i64,
    pub chat: ChatState,
    pub input: Input,
    /// Lines scrolled up from the bottom (0 = following the newest message).
    pub scroll: usize,
    /// In-flight work: the reply being written and its handle, prompt builds,
    /// the summarize and import jobs (see `jobs`).
    pub(crate) jobs: Jobs,
    /// What the last draw measured: the areas, line map and view offsets the
    /// mouse and key handlers hit-test against (see `layout`).
    pub layout: Layout,
    status: Option<(String, bool, Instant)>,
    /// `/regen <nudge>`: direction for the next generation only (taken by
    /// `start_generation_mode`).
    next_nudge: Option<String>,
    /// `/impersonate`: the next generation writes the user's message
    /// (taken by `start_generation_mode`).
    next_impersonate: bool,
    /// Edit mode (`Ctrl+E`, `/edit`): clicking a message edits it. Off by
    /// default, and turned off again when an edit is saved or cancelled.
    pub(crate) edit_mode: bool,
    /// Display-only thinking-block flips, measured ranges and preset
    /// display-transform cache.
    pub(crate) render: RenderState,
    /// Said on the terminal once the chat screen has closed (see `main`).
    pub exit_note: Option<String>,
    gen_tx: Sender<GenMsg>,
    /// Process-wide services (shared HTTP client, lanes, model cache,
    /// stats), cloned in per round.
    pub(crate) services: std::sync::Arc<Services>,
    /// This round's task ownership: cancellation token + JoinSet.
    pub(crate) session: Session,
    /// Revision counters stamped onto off-thread jobs: bumped at
    /// the mutation points (save, apply_config, preset activation,
    /// set_connection); a job result applies only if its stamp is current.
    pub(crate) chat_rev: u64,
    pub(crate) settings_rev: u64,
    pub(crate) preset_rev: u64,
    next_job_id: u64,
    /// This chat file's writer actor: saves publish snapshots to
    /// its mailbox and flush by ack, never writing on the UI task.
    chat_writer: WriterHandle,
    /// Pending terminal side effects, drained by the loop's
    /// terminal owner after each handler; handlers never touch stdout.
    pub(crate) effects: Vec<Effect>,
    /// The UI inbox sender, attached by `main` per round: background
    /// jobs (prompt builds, regex compiles, image decodes) report here.
    pub(crate) inbox_tx: Option<tokio::sync::mpsc::Sender<crate::services::UiMsg>>,
    /// Newest published chat revision not yet known-acked.
    dirty_rev: u64,
    pub should_quit: bool,
    /// Whether the terminal reports mouse events to us (off briefly on a
    /// phone while the keyboard opens, see `touch`).
    pub mouse: bool,
    /// Running on a phone: tapping the input box briefly turns mouse
    /// reporting off so that the terminal opens the keyboard.
    pub touch: bool,
    /// Tallest the terminal has been (rows). The keyboard shrinks it.
    pub max_rows: u16,
    /// The keyboard looks open (the terminal got a lot shorter).
    kbd_up: bool,
    /// When to turn mouse reporting back on if no resize says the keyboard opened.
    mouse_back_at: Option<Instant>,
    /// Set together with `should_quit` when a choice in the `/chats` or
    /// `/characters` window sends us to another chat.
    pub exit_to: Option<Exit>,
    /// Start-up without a character on the command line: the chat screen is
    /// only the setting for the `/chars` window. Nothing of it is saved, no
    /// character counts as the current one, choosing always leaves the screen
    /// (to chat with that character) and closing the window quits tarpi.
    pub startup_pick: bool,
    // (the pickers, asks and modal windows live in `windows`)
    /// The active RP preset (`/presets`), loaded at startup and on every
    /// activation; `None` keeps the classic story-string prompt.
    pub preset: Option<crate::preset::Preset>,
    /// The active preset's compiled regex scripts (display + prompt),
    /// rebuilt whenever the preset changes.
    pub(crate) regex_engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    /// (preset_rev, engine) readiness watch: prompt jobs wait
    /// for the engine built for their revision before building, so the
    /// startup/activation compile never has to block the first frame.
    pub(crate) engine_watch: tokio::sync::watch::Sender<(
        u64,
        std::sync::Arc<crate::regexscript::RegexEngine>,
    )>,
    /// The active preset's engine has not been built yet (deferred from
    /// `App::new`; built by `refresh_regex_engine` in the background).
    pub(crate) engine_deferred: bool,
    /// In-memory snapshots of the persona / system prompt / formatting
    /// files and the active preset fingerprint, refreshed in the background.
    pub(crate) files: FileSnapshots,
    /// `/one-shot` was typed once and waits for the second time.
    one_shot_armed: bool,
    /// Set by `/api`: the main loop opens the API manager in this terminal and
    /// then continues with this same screen.
    pub open_api: bool,
    /// Set by `/formatting`: the main loop then opens the formatting editor.
    pub open_formatting: bool,
    /// Set by `/lore`: the main loop then opens the lorebook manager.
    pub open_lore: bool,
    /// Every modal window, picker and pending ask on the chat screen.
    pub windows: Windows,
    editing: Option<Editing>,
    /// Bumped whenever the settings are re-read (they shape the prompt).
    settings_ver: u64,
    /// Token counter, cached prompt text and the status-row totals.
    metrics: StatsState,
    /// Message to scroll into view on the next draw.
    pub reveal: Option<usize>,
    comp: Comp,
    /// Everything sent or run so far, commands and messages in one list
    /// (Up walks through them), plus the walk position and saved draft.
    hist: HistoryState,
    /// Config `command_menu`: the `/command` menu above the input box.
    pub command_menu: bool,
    /// Spell checker, its suggestion menu and the rest timer.
    pub spell: SpellState,
    /// The `/import` path menu: folder-listing cache and open flag.
    path: PathState,
    /// Pointer/scroll state: manual input scroll, pending click and wheel burst.
    pointer: PointerState,
    /// Config `vim.enabled`: vim modes in the input box (false = plain editing).
    pub vim: bool,
    /// Config `mouse.tap_to_move_cursor`: clicking in the input box moves the cursor.
    pub tap_move_cursor: bool,
    /// Config `mouse.open_keyboard_on_tap` (phones): tapping the input box opens the keyboard.
    pub tap_open_keyboard: bool,
    /// The character of the line between messages (config `msg_seperator`);
    /// `None`: an empty row.
    pub msg_sep: Option<char>,
    chars_per_token: f32,
    /// The API connection, its health and the labels derived from it.
    backend: Backend,
}

impl App {
    /// The current revision tuple, without consuming a job id.
    pub(crate) fn current_stamp(&self) -> Stamp {
        Stamp {
            session: self.session.id,
            chat_rev: self.chat_rev,
            settings_rev: self.settings_rev,
            preset_rev: self.preset_rev,
            conn_rev: self.backend.rev(),
            job_id: self.next_job_id,
        }
    }

    /// A fresh stamp for a job dispatched now.
    pub(crate) fn stamp(&mut self) -> Stamp {
        self.next_job_id += 1;
        let mut s = self.current_stamp();
        s.job_id = self.next_job_id;
        s
    }

    /// Whether a job dispatched with `s` may still apply its result.
    pub(crate) fn stamp_current(&self, s: &Stamp) -> bool {
        let cur = self.current_stamp();
        let ok = s.is_current(&cur);
        if !ok {
            self.services.stats.inc_stamp_drop();
        }
        ok
    }

    pub fn new(
        mut settings: Value,
        character: Character,
        chat: ChatState,
        gen_tx: Sender<GenMsg>,
        services: std::sync::Arc<Services>,
        chars_per_token: f32,
    ) -> App {
        persona::normalize(&mut settings);
        sysprompt::normalize(&mut settings);
        formatting::normalize(&mut settings);
        let seed = Seed::read(&settings, &chat, &services);
        App::assemble(
            settings,
            character,
            chat,
            gen_tx,
            services,
            chars_per_token,
            seed,
        )
    }

    /// A screen built without a world behind it: the settings it is handed are
    /// normalized in memory, and the active persona, preset, system prompt and
    /// history are the same defaults a fresh install would produce. Nothing is
    /// read from or written to the config directory (see `seed.rs`).
    #[cfg(test)]
    pub fn for_test(settings: Value, character: Character, chat: ChatState) -> App {
        let mut settings = settings;
        let p = crate::persona::initial();
        crate::persona::write_fields(&mut settings, &p);
        crate::sysprompt::write_fields(&mut settings, &None);
        crate::formatting::Formatting::default().apply(&mut settings);
        let services = std::sync::Arc::new(Services::new().expect("an HTTP client"));
        let seed = Seed::in_memory(&settings, &services);
        let (gen_tx, _gen_rx) = tokio::sync::mpsc::channel(16);
        App::assemble(
            settings,
            character,
            chat,
            gen_tx,
            services,
            4.0,
            seed,
        )
    }
}
