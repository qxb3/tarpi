//! The three layers of `App`: what the conversation is, how the screen is
//! shown, and how background work is wired.
//!
//! Keeping the fields in named groups makes the boundary explicit: renderers
//! and input handling read `ChatSession`, `UiState` holds the window stack and
//! measured layout, and `Runtime` owns services, jobs and configuration.

use super::Backend;
use super::Character;
use super::ChatState;
use super::Comp;
use super::ConfigState;
use super::Editing;
use super::Effect;
use super::Exit;
use super::GenMsg;
use super::HistoryState;
use super::Input;
use super::Instant;
use super::Jobs;
use super::Layout;
use super::PathState;
use super::PointerState;
use super::RenderState;
use super::RevisionState;
use super::Services;
use super::Session;
use super::SpellState;
use super::StatsState;
use super::TerminalState;
use super::Windows;
use super::WriterHandle;
use tokio::sync::mpsc::Sender;

/// The open conversation: character card, chat, draft and editing state.
pub struct ChatSession {
    pub character: Character,
    pub chat: ChatState,
    pub input: Input,
    /// Prepared images/text files waiting to be sent with the next message.
    pub attachments: crate::attachment::PendingAttachments,
    /// Lines scrolled up from the bottom (0 = following the newest message).
    pub scroll: usize,
    /// `/regen <nudge>`: direction for the next generation only.
    pub next_nudge: Option<String>,
    /// `/impersonate`: the next generation writes the user's message.
    pub next_impersonate: bool,
    /// This generation came from an empty send (`/next` counts) so a chat
    /// completion gets its send-if-empty continuation cue.
    pub next_empty_send: bool,
    /// A message being edited in the input box.
    pub editing: Option<Editing>,
    /// The active RP preset (`/presets`), loaded at startup and on every
    /// activation; `None` keeps the classic story-string prompt.
    pub preset: Option<crate::preset::Preset>,
    /// The active preset's compiled regex scripts (display + prompt).
    pub regex_engine: std::sync::Arc<crate::regexscript::RegexEngine>,
    /// `(preset_rev, engine)` readiness watch for prompt jobs.
    pub engine_watch:
        tokio::sync::watch::Sender<(u64, std::sync::Arc<crate::regexscript::RegexEngine>)>,
    /// The active preset's engine has not been built yet.
    pub engine_deferred: bool,
    /// Completion menu state and the input history walk.
    pub comp: Comp,
    pub hist: HistoryState,
    /// Config `editor.vim.enabled`: vim modes in the input box.
    pub vim: bool,
    /// Config `keybinds:`: resolved chat shortcuts.
    pub keybinds: crate::keybinds::Keybinds,
    /// Config `mouse.tap_to_move_cursor`.
    pub tap_move_cursor: bool,
    /// Config `mouse.open_keyboard_on_tap` (phones).
    pub tap_open_keyboard: bool,
    /// The character of the line between messages; `None`: an empty row.
    pub msg_sep: Option<char>,
    /// Config `tools:` — model tool calling for chat-completion replies.
    pub tools: crate::config::ToolsConfig,
    /// Completed tool -> model follow-up rounds in the current user turn.
    pub tool_rounds: usize,
    /// An interactive `ask` tool call waiting for the user's answer.
    pub pending_ask: Option<crate::toolask::PendingAsk>,
    /// True while the current generation is part of a tool loop (its trace
    /// rows are live context); cleared when the turn commits or aborts.
    pub tool_turn_active: bool,
    /// Original regenerate/swipe request preserved across tool follow-ups so
    /// the final prose replaces/swipes the old message only once committed.
    pub tool_replace_last: bool,
    pub tool_reset: bool,
    /// Generation type of the turn whose tool follow-up is running.
    pub tool_gen_type: Option<&'static str>,
}

/// What the screen is showing: windows, render caches and transient UI state.
pub struct UiState {
    /// The theme this screen draws with (injected into the scoped render pass).
    pub theme: crate::theme::Theme,
    /// What the last draw measured.
    pub layout: Layout,
    /// The window stack, pickers and pending asks.
    pub windows: Windows,
    /// Display-only thinking-block flips, measured ranges and preset cache.
    pub render: RenderState,
    /// Spell checker, its suggestion menu and the rest timer.
    pub spell: SpellState,
    /// The `/import` path menu: folder-listing cache and open flag.
    pub path: PathState,
    /// Pointer/scroll state: input scroll, pending click and wheel burst.
    pub pointer: PointerState,
    /// Terminal mouse reporting, phone touch mode and keyboard handoff.
    pub terminal: TerminalState,
    /// One-line status message and whether it is an error.
    pub status: Option<(String, bool, Instant)>,
    /// Message to scroll into view on the next draw.
    pub reveal: Option<usize>,
    /// Config `command_menu`: the `/command` menu above the input box.
    pub command_menu: bool,
    /// Said on the terminal once the chat screen has closed.
    pub exit_note: Option<String>,
    /// Start-up without a character: the picker is the whole screen.
    pub startup_pick: bool,
}

/// Services, configuration and background work around the conversation.
pub struct Runtime {
    /// Settings, file snapshots and the active persona identity.
    pub config: ConfigState,
    /// In-flight work: pending reply, prompt builds, summarize and import.
    pub jobs: Jobs,
    /// The API connection, its health and the labels derived from it.
    pub backend: Backend,
    /// Process-wide services (HTTP client, lanes, model cache, stats).
    pub services: std::sync::Arc<Services>,
    /// This round's task ownership: cancellation token + JoinSet.
    pub session: Session,
    /// Revision counters for off-thread stamps and the dirty chat revision.
    pub revisions: RevisionState,
    /// This chat file's writer actor.
    pub chat_writer: WriterHandle,
    /// Pending terminal side effects drained by the main loop.
    pub effects: Vec<Effect>,
    /// The UI inbox sender, attached by `main` per round.
    pub inbox_tx: Option<tokio::sync::mpsc::Sender<crate::services::UiMsg>>,
    pub gen_tx: Sender<GenMsg>,
    /// Token counter, cached prompt text and status-row totals.
    pub metrics: StatsState,
    pub chars_per_token: f32,
    /// Config `chat_img_res`: inline chat image resolution percentage (1-100).
    pub chat_img_res: u8,
    pub should_quit: bool,
    /// Set with `should_quit` when a picker choice sends us to another chat.
    pub exit_to: Option<Exit>,
    /// Set by `/api`: open the API manager after this screen.
    pub open_api: bool,
    /// Set by `/models`: open the active connection's model picker.
    pub open_models: bool,
    /// Set by `/formatting`: open the formatting editor after this screen.
    pub open_formatting: bool,
    /// Set by `/lore`: open the lorebook manager after this screen.
    pub open_lore: bool,
    /// Set by `/embedding` (`/embed`): open the embedding settings manager.
    pub open_embeddings: bool,
    /// Set by `/presets`: open the preset manager after this screen.
    pub open_presets: bool,
    /// Set by `/char`, `/persona`, `/system`, `/note`, `/memory`, `/config`.
    pub open_char: bool,
    pub open_persona: bool,
    pub open_system: bool,
    pub open_note: bool,
    pub open_memory: bool,
    pub open_config: bool,
    /// Set by `/summarize-prompt` (`/summ-prompt`): edit the prompt
    /// `/summarize` sends.
    pub open_summarize_prompt: bool,
    /// Plugin operation `composer.submit` was queued; the UI loop submits.
    pub plugin_submit_pending: bool,
    /// Plugin operation modified the chat; the UI loop saves it.
    pub plugin_save_pending: bool,
    /// `/plugins` asked the UI loop to open the host management screen.
    pub open_plugins: bool,
    /// Current plugin generation delivery token (cleared when invalid).
    pub plugin_job_token: String,
    pub plugin_job_seq: u64,
    /// Pending synthetic end status: Some(None) = done, Some(Some(err)) = error.
    pub plugin_gen_outcome: Option<Option<String>>,
}
