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
//! * [`state::ConfigState`] — the typed settings wrapper, file snapshots and
//!   the active persona identity derived from them.
//! * [`state::FileSnapshots`] — persona/sysprompt/formatting snapshots and
//!   their background file check.
//! * [`state::StatsState`] — token counter, cached prompt and status totals.
//! * [`state::SpellState`], [`state::RenderState`], [`state::HistoryState`],
//!   [`state::PathState`], [`state::PointerState`], [`state::RevisionState`],
//!   [`state::TerminalState`] — spell check/menu, display caches, history
//!   walk, `/import` path menu, pointer bursts, job revision stamps and
//!   terminal/phone-keyboard state.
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
mod editor_keys;
mod events;
mod generation;
mod greetings;
mod import_flow;
mod jobs;
#[cfg(test)]
mod keybind_tests;
mod layout;
mod lifecycle;
mod modal_keys;
mod mouse;
mod note_config;
mod partition;
mod persona_ui;
mod pickers;
mod preset_manage;
mod preset_regex;
mod preset_ui;
mod prompt_view;
mod render;
mod search;
mod seed;
mod spellcheck;
mod state;
mod status;
mod summarize;
mod sysprompt_ui;
mod toolask;
mod types;
mod windows;

use crate::cardedit::CardModal;
use crate::character::Character;
use crate::charimg::ImageModal;
use crate::charstore;
use crate::chat::{self, ChatState};
use crate::chatstore;
use crate::cmds;
use crate::config;
use crate::conn;
use crate::formatting;
use crate::gen::{GenEvent, GenMsg};
use crate::greetask::{Action as GreetAskAction, GreetAsk};
use crate::greetedit::{Action as GreetEditAction, GreetEdit};
use crate::health::Health;
use crate::history::History;
use crate::importask::{Action as ImportAskAction, ImportAsk};
use crate::input::{Input, Mode};
use crate::loreask::{Action as LoreAskAction, LoreAsk};
use crate::note::{self, Note};
use crate::persona;
use crate::picker::{Action as PickAction, Item as PickItem, Picker};
use crate::posedit::{Action as PosAction, PosEdit};
use crate::prompt;
use crate::prose;
use crate::services::{Effect, Services, Session, SnapshotData, Stamp, WriterHandle};
#[cfg(test)]
use crate::settings::Settings;
use crate::summary;
use crate::sysprompt;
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
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;

// What the rest of the program uses from `app`.
pub use self::greetings::{make_greeting, sync_greetings};
pub(crate) use self::types::SPELL_DELAY;
pub use self::types::{
    ChatStats, Exit, Pending, PickKind, PresetScreen, PresetScreenKind, PromptView, SpellMenu,
};
// For the child modules, which pick these up with `use super::*`.
use self::backend::Backend;
use self::connection::backend_info;
use self::jobs::Jobs;
use self::partition::{ChatSession, Runtime, UiState};

pub use self::layout::Layout;
use self::seed::Seed;
pub use self::state::{
    ConfigState, FileSnapshots, FrameLines, HistoryState, PathState, PointerState, RenderState,
    RevisionState, SpellState, StatsState, TerminalState,
};
use self::types::*;
pub use self::windows::{ActiveModal, PasteRoute, Windows};

pub struct App {
    /// The open conversation (character, chat, draft, preset, editing).
    pub chat_session: ChatSession,
    /// Screen state (windows, layout, render caches, transient UI state).
    pub ui: UiState,
    /// Services, configuration and background work.
    pub runtime: Runtime,
}
impl App {
    /// The current revision tuple, without consuming a job id.
    pub(crate) fn current_stamp(&self) -> Stamp {
        self.runtime
            .revisions
            .current(self.runtime.session.id, self.runtime.backend.rev())
    }

    /// A fresh stamp for a job dispatched now.
    pub(crate) fn stamp(&mut self) -> Stamp {
        self.runtime
            .revisions
            .next(self.runtime.session.id, self.runtime.backend.rev())
    }

    /// Does `k` match the configured shortcut for `action`?
    pub(super) fn is_key(&self, action: crate::keybinds::Action, k: &KeyEvent) -> bool {
        self.chat_session.keybinds.matches(action, k)
    }

    /// The current keybind set (for the help overlay and status hints).
    pub fn keybinds(&self) -> &crate::keybinds::Keybinds {
        &self.chat_session.keybinds
    }

    /// Whether a job dispatched with `s` may still apply its result.
    pub(crate) fn stamp_current(&self, s: &Stamp) -> bool {
        let cur = self.current_stamp();
        let ok = s.is_current(&cur);
        if !ok {
            self.runtime.services.stats.inc_stamp_drop();
        }
        ok
    }

    pub fn new(
        character: Character,
        chat: ChatState,
        gen_tx: Sender<GenMsg>,
        services: std::sync::Arc<Services>,
        chars_per_token: f32,
    ) -> App {
        let seed = Seed::read(&chat, &services);
        App::assemble(character, chat, gen_tx, services, chars_per_token, seed)
    }

    /// A screen built without a world behind it: the settings it is handed are
    /// normalized in memory, and the active persona, preset, system prompt and
    /// history are the same defaults a fresh install would produce. Nothing is
    /// read from or written to the config directory (see `seed.rs`).
    #[cfg(test)]
    pub fn for_test(settings: serde_json::Value, character: Character, chat: ChatState) -> App {
        let mut settings = Settings::new(settings);
        let p = crate::persona::initial();
        crate::persona::write_fields(settings.raw_mut(), &p);
        crate::sysprompt::write_fields(settings.raw_mut(), &None);
        crate::formatting::Formatting::default().apply(settings.raw_mut());
        let services = std::sync::Arc::new(Services::new().expect("an HTTP client"));
        let seed = Seed::in_memory(&settings, &services);
        let (gen_tx, _gen_rx) = tokio::sync::mpsc::channel(16);
        App::assemble(character, chat, gen_tx, services, 4.0, seed)
    }
}
