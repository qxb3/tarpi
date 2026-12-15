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
//! so the fields of `App` stay private to the `app` module. Methods that
//! another module here calls are `pub(super)`.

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
mod lifecycle;
mod mouse;
mod note_config;
mod persona_ui;
mod pickers;
mod preset_ui;
mod prompt_view;
mod render;
mod spellcheck;
mod status;
mod summarize;
mod sysprompt_ui;
mod types;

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
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use tokio::{sync::mpsc::Sender, task::AbortHandle};

// What the rest of the program uses from `app`.
pub use self::greetings::{make_greeting, sync_greetings};
pub use self::types::{
    ChatStats, Exit, PickKind, Pending, PresetScreen, PresetScreenKind, PromptView, SpellMenu,
};
pub(crate) use self::types::SPELL_DELAY;
// For the child modules, which pick these up with `use super::*`.
use self::connection::backend_info;
use self::types::*;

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
    /// Where the status row's "↓ n lines below" indicator was drawn, for
    /// clicks. Empty when scrolled to the bottom.
    pub scroll_below_area: Rect,
    /// Number of chat lines at the last draw, to keep the view in place
    /// while text is added below it.
    pub last_total: usize,
    pub viewport_h: usize,
    status: Option<(String, bool, Instant)>,
    pub(crate) pending: Option<Pending>,
    gen_id: u64,
    /// `/regen <nudge>`: direction for the next generation only (taken by
    /// `start_generation_mode`).
    next_nudge: Option<String>,
    /// `/impersonate`: the next generation writes the user's message
    /// (taken by `start_generation_mode`).
    next_impersonate: bool,
    /// Edit mode (`Ctrl+E`, `/edit`): clicking a message edits it. Off by
    /// default, and turned off again when an edit is saved or cancelled.
    pub(crate) edit_mode: bool,
    /// Messages whose thinking block the user flipped from the formatting
    /// default (expanded/collapsed) by clicking it.
    pub(crate) thinking_toggled: std::collections::HashSet<usize>,
    /// `(message index, first line, end line)` of each drawn thinking
    /// block, for click-to-collapse.
    pub(crate) reasoning_ranges: Vec<(usize, usize, usize)>,
    /// The streaming reply's thinking block was flipped by a click
    /// (from the formatting default); transferred to `thinking_toggled`
    /// for the finished message.
    pub(crate) pending_thinking_flipped: bool,
    /// `(first line, end line)` of the streaming reply's thinking block
    /// in the last drawn frame, for click-to-collapse while streaming.
    pub(crate) pending_reasoning_range: Option<(usize, usize)>,
    /// The generation task's abort handle (session-owned; see `Session::spawn`).
    gen_handle: Option<AbortHandle>,
    /// Tokens the backend reported for the reply that just finished (prompt
    /// plus reply), until `update_stats` pins them to the chat as it is then.
    reported_pending: Option<usize>,
    /// `(prompt_fingerprint, tokens)`: the backend's own count, valid while
    /// the chat is exactly as it was when the reply finished.
    reported: Option<(u64, usize)>,
    /// A running `/summarize` (its passes are generated one after the other).
    summary_job: Option<summary::Job>,
    /// A running `/import` fetch (a download can take a while) and when
    /// it started; the fetch itself is a session job reporting over the
    /// inbox (`UiMsg::ImportPrepared`).
    import_running: Option<Instant>,
    /// The question `/import` asks when the card's name is taken: import it
    /// anyway (as `Name-1`), with its lorebook, or leave it out?
    pub import_ask: Option<ImportAsk>,
    /// Questions that came up while another window was open; asked one at a
    /// time, as soon as nothing else is in the way.
    import_pending: Vec<ImportAsk>,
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
    pub(crate) conn_rev: u64,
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
    /// A generation dispatched to the Prompt lane, awaiting its prompt.
    pending_prompt: Option<PendingGen>,
    /// A `/prompt` view dispatch awaiting its prompt.
    pending_prompt_view: Option<crate::services::Stamp>,
    /// Cancellation for the in-flight prompt build, if any.
    prompt_token: Option<tokio_util::sync::CancellationToken>,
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
    /// The `/characters` or `/chats` window, if open.
    pub picker: Option<(PickKind, Picker)>,
    /// Start-up without a character on the command line: the chat screen is
    /// only the setting for the `/chars` window. Nothing of it is saved, no
    /// character counts as the current one, choosing always leaves the screen
    /// (to chat with that character) and closing the window quits tarpi.
    pub startup_pick: bool,
    /// The position window of the `/persona` window's `p` key, if open.
    pub pos_edit: Option<PosEdit>,
    /// The question asked after `/import` when the new card has a lorebook:
    /// copy it into `/lore` and link it to the character?
    pub lore_ask: Option<LoreAsk>,
    /// The `/del-greeting` question: delete the greeting that is showing?
    pub greet_ask: Option<GreetAsk>,
    /// Writing a new greeting (`/new-greeting`): the modal with *Cancel* and
    /// *Save card*.
    pub greet_edit: Option<GreetEdit>,
    /// Questions that came up while another window was open; asked one at a
    /// time, as soon as nothing else is in the way.
    lore_pending: Vec<LoreAsk>,
    /// Set while `card_modal` is the persona form, not the character card.
    persona_edit: Option<PersonaEdit>,
    /// Set while `card_modal` is the system prompt form.
    sys_edit: Option<SysEdit>,
    /// The active RP preset (`/presets`), loaded at startup and on every
    /// activation; `None` keeps the classic story-string prompt.
    pub preset: Option<crate::preset::Preset>,
    /// The `/presets` blocks/variables/lint screen, if open.
    pub preset_screen: Option<PresetScreen>,
    /// Set while `card_modal` is the preset form: `Some(None)` = a new
    /// preset, `Some(Some(id))` = editing that preset.
    preset_form_edit: Option<Option<String>>,
    /// Set while `card_modal` edits one preset block (by identifier).
    preset_block_edit: Option<String>,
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
    /// Metadata fingerprint (size, mtime) of the active preset's file
    /// the last time `self.preset` was synced with disk. Only ever
    /// updated at sync points (startup, activation, save, background
    /// snapshot check) — `apply_settings` itself does no file I/O.
    pub(crate) preset_fingerprint: Option<(u64, u128)>,
    /// In-memory snapshots of the persona / system prompt files, taken
    /// at startup and refreshed by background store-worker checks
    /// (`kick_file_snapshot_check`). `apply_settings` writes these
    /// into the settings value without touching the disk.
    pub(crate) persona_snapshot: crate::persona::Persona,
    pub(crate) sysprompt_snapshot: Option<crate::sysprompt::SysPrompt>,
    pub(crate) formatting_snapshot: crate::formatting::Formatting,
    /// A background file-snapshot check is in flight.
    pub(crate) file_check_running: bool,
    /// Display-transform cache: `(message index, text hash)` to the
    /// rendered plain text and colour ranges.
    regex_cache: std::collections::HashMap<(usize, u64), (String, Vec<crate::regexscript::TextRange>)>,
    /// Set while `card_modal` is the Author's Note form (`/note`).
    note_edit: bool,
    /// Set while `card_modal` is the vector memory form (`/memory`).
    vector_edit: bool,
    /// Set while `card_modal` is the `/config` window (config.yaml).
    pub config_edit: bool,
    /// `/one-shot` was typed once and waits for the second time.
    one_shot_armed: bool,
    /// Set by `/api`: the main loop opens the API manager in this terminal and
    /// then continues with this same screen.
    pub open_api: bool,
    /// Set by `/formatting`: the main loop then opens the formatting editor.
    pub open_formatting: bool,
    /// Set by `/lore`: the main loop then opens the lorebook manager.
    pub open_lore: bool,
    pub show_help: bool,
    /// The `/prompt` window (the whole prompt of the next reply), if open.
    pub prompt_view: Option<PromptView>,
    /// The `/character` window (the whole card as an editable form), if open.
    pub card_modal: Option<CardModal>,
    /// The `/char-img` window (the card picture), if open.
    pub image_modal: Option<ImageModal>,
    /// First visible line of the help window (`ui::draw` keeps it in range).
    pub help_scroll: usize,
    /// Text rows the help window shows, for PgUp / PgDn (set by `ui::draw`).
    pub help_page: usize,
    editing: Option<Editing>,
    /// Background token counter for the status row.
    tokens: tokens::Counter,
    /// The whole prompt as last built for counting, and what it was built from.
    prompt_text: String,
    prompt_fp: Option<u64>,
    /// Bumped whenever the settings are re-read (they shape the prompt).
    settings_ver: u64,
    /// Message and token totals shown right of the status line (see `update_stats`).
    pub stats: ChatStats,
    stats_at: Option<Instant>,
    /// `(message index, closer)`: markers the TUI itself added to the end of
    /// a finished reply, so that Ctrl+K can take them off again.
    auto_closed: Option<(usize, String)>,
    /// Message to scroll into view on the next draw.
    pub reveal: Option<usize>,
    /// `(message index, first line, end line)` of every drawn message.
    pub line_map: Vec<(usize, usize, usize)>,
    /// Layout facts recorded by `ui::draw`, used to hit-test mouse clicks.
    pub msg_area: Rect,
    pub send_btn: Rect,
    /// The extra "Card save" button, shown while editing a card greeting.
    pub card_btn: Rect,
    /// The input box (with its border) and the first text row it shows.
    pub input_area: Rect,
    /// Where the text itself starts inside the input box (clicks and cursor).
    pub input_text_area: Rect,
    pub input_first_row: usize,
    comp: Comp,
    /// Everything sent or run so far, commands and messages in one list
    /// (Up walks through them).
    hist: History,
    /// Which history entry the box is showing (`None`: not browsing).
    hist_pos: Option<usize>,
    /// What the box held when browsing started, put back by Down past the
    /// newest entry.
    hist_draft: String,
    /// Config `command_menu`: the `/command` menu above the input box.
    pub command_menu: bool,
    /// Config `spellcheck`: the spell checker for the input box (`None` = off).
    pub spell: Option<crate::spell::Checker>,
    pub spell_menu: Option<SpellMenu>,
    /// Where the spelling menu was drawn and the screen row of each entry.
    pub spell_area: Rect,
    pub spell_rows: Vec<(u16, usize)>,
    /// Hash of (text, cursor, mode) and since when it has been the same.
    spell_key: u64,
    spell_since: Instant,

    /// Where the completion menu was drawn (with its border) and the screen
    /// row of each command in it, to hit-test clicks. Empty when it is shut.
    pub comp_area: Rect,
    pub comp_rows: Vec<(u16, &'static str)>,
    /// The same for the `/import` path menu: the screen row of each entry
    /// and its index in the list `path_completion` gives.
    pub path_rows: Vec<(u16, usize)>,
    /// The last folder listing of the path menu (see `pathcomp::Cache`).
    path_cache: crate::pathcomp::Cache,
    /// The path menu is open: Tab opened it after `/import ` (see
    /// `path_key`). It closes when the box stops being an `/import` path, on
    /// Esc / Ctrl+C and when a file is picked.
    path_open: bool,
    /// Manual scroll position of the input box (first text row shown), set
    /// by the mouse wheel over the box. `None`: the box follows the cursor.
    /// Cleared by any key press or paste.
    pub input_scroll: Option<usize>,
    /// Where the left button went down in the message area `(column, row)`.
    /// A click or swipe is decided when it comes up.
    press: Option<(u16, u16)>,
    /// Config `vim.enabled`: vim modes in the input box (false = plain editing).
    pub vim: bool,
    /// Config `mouse.tap_to_move_cursor`: clicking in the input box moves the cursor.
    pub tap_move_cursor: bool,
    /// Config `mouse.open_keyboard_on_tap` (phones): tapping the input box opens the keyboard.
    pub tap_open_keyboard: bool,
    /// The character of the line between messages (config `msg_seperator`);
    /// `None`: an empty row.
    pub msg_sep: Option<char>,
    wheel_burst: Option<WheelBurst>,
    /// Total text rows and visible text rows of the input box at the last draw.
    pub input_rows: (usize, usize),
    pub view_start: usize,
    pub input_w: usize,
    chars_per_token: f32,
    model: String,
    source: String,
    /// The API type the title bar shows, e.g. "llamacpp".
    label: String,
    /// `host:port` of the API connection.
    pub server: String,
    /// The standalone API connection (`/api`) replies are generated
    /// with. `None`: nothing is generated until one is set up.
    pub(crate) conn: Option<conn::Connection>,
    /// Whether that connection answers (the title bar shows it red when not).
    health: Health,
}

impl App {
    /// The current revision tuple, without consuming a job id.
    pub(crate) fn current_stamp(&self) -> Stamp {
        Stamp {
            session: self.session.id,
            chat_rev: self.chat_rev,
            settings_rev: self.settings_rev,
            preset_rev: self.preset_rev,
            conn_rev: self.conn_rev,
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
        let (user_name, persona_title) = {
            let p = persona::current();
            (p.name, p.title)
        };
        let (persona, persona_position) = match settings.get("power_user") {
            Some(pu) => (
                jstr(pu, "persona_description"),
                ji64(pu, "persona_description_position", 0),
            ),
            None => (String::new(), 0),
        };
        let (source, model, label) = backend_info(&settings);
        let tokens = tokens::Counter::new(services.clone());
        let health = Health::new_with_http(services.http.clone());
        let chat_writer = services.writer_for(
            &crate::chatstore::path_for(&chat.avatar, &chat.file)
                .unwrap_or_else(|_| std::path::PathBuf::from(&chat.file)),
        );
        let mut app = App {
            settings,
            character,
            user_name,
            persona_title,
            persona,
            persona_position,
            chat,
            input: Input::default(),
            scroll: 0,
            scroll_below_area: Rect::default(),
            last_total: 0,
            viewport_h: 20,
            status: None,
            pending: None,
            gen_id: 0,
            next_nudge: None,
            next_impersonate: false,
            edit_mode: false,
            thinking_toggled: std::collections::HashSet::new(),
            reasoning_ranges: Vec::new(),
            pending_thinking_flipped: false,
            pending_reasoning_range: None,
            gen_handle: None,
            summary_job: None,
            import_running: None,
            import_ask: None,
            import_pending: Vec::new(),
            exit_note: None,
            gen_tx,
            services,
            session: Session::new(),
            chat_rev: 0,
            settings_rev: 0,
            preset_rev: 0,
            conn_rev: 0,
            next_job_id: 0,
            chat_writer,
            effects: Vec::new(),
            inbox_tx: None,
            pending_prompt: None,
            pending_prompt_view: None,
            prompt_token: None,
            dirty_rev: 0,
            should_quit: false,
            mouse: true,
            touch: false,
            max_rows: 0,
            kbd_up: false,
            mouse_back_at: None,
            exit_to: None,
            open_api: false,
            open_formatting: false,
            open_lore: false,
            show_help: false,
            prompt_view: None,
            card_modal: None,
            image_modal: None,
            picker: None,
            startup_pick: false,
            pos_edit: None,
            lore_ask: None,
            greet_ask: None,
            greet_edit: None,
            lore_pending: Vec::new(),
            persona_edit: None,
            sys_edit: None,
            preset: crate::preset::current(),
            regex_engine: std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
            engine_watch: tokio::sync::watch::channel((
                0,
                std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
            ))
            .0,
            engine_deferred: false,
            preset_fingerprint: None,
            persona_snapshot: crate::persona::current(),
            sysprompt_snapshot: crate::sysprompt::current(),
            formatting_snapshot: crate::formatting::Formatting::load()
                .ok()
                .flatten()
                .unwrap_or_default(),
            file_check_running: false,
            regex_cache: std::collections::HashMap::new(),
            preset_screen: None,
            preset_form_edit: None,
            preset_block_edit: None,
            note_edit: false,
            vector_edit: false,
            config_edit: false,
            one_shot_armed: false,
            help_scroll: 0,
            help_page: 10,
            editing: None,
            tokens,
            reported_pending: None,
            reported: None,
            prompt_text: String::new(),
            prompt_fp: None,
            settings_ver: 0,
            conn: None,
            stats: ChatStats::default(),
            stats_at: None,
            auto_closed: None,
            reveal: None,
            line_map: Vec::new(),
            msg_area: Rect::default(),
            send_btn: Rect::default(),
            card_btn: Rect::default(),
            input_area: Rect::default(),
            input_text_area: Rect::default(),
            comp: Comp::default(),
            hist: History::load(),
            hist_pos: None,
            hist_draft: String::new(),
            command_menu: true,
            spell: None,
            spell_menu: None,
            spell_area: Rect::default(),
            spell_rows: Vec::new(),
            spell_key: 0,
            spell_since: Instant::now(),
            comp_area: Rect::default(),
            comp_rows: Vec::new(),
            path_rows: Vec::new(),
            path_cache: crate::pathcomp::Cache::default(),
            path_open: false,
            input_first_row: 0,
            input_scroll: None,
            press: None,
            vim: true,
            tap_move_cursor: true,
            tap_open_keyboard: true,
            msg_sep: Some('\u{254C}'),
            wheel_burst: None,
            input_rows: (0, 0),
            view_start: 0,
            input_w: 60,
            chars_per_token,
            model,
            source,
            label,
            server: String::new(),
            health,
        };
        // Defer the regex-engine compile (26-script presets take ~600 ms):
        // the first frame must not wait for it. `main` kicks the
        // background build right after attaching the inbox; prompt jobs
        // wait on `engine_watch` for their revision (see generation.rs).
        app.engine_deferred = app.preset.is_some();
        app.preset_fingerprint = app
            .preset
            .as_ref()
            .and_then(|p| crate::preset::disk_fingerprint(&p.id));
        app.update_stats();
        app
    }
}
