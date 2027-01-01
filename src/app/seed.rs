//! What building a screen takes from the world outside it.
//!
//! [`App::new`] used to be one constructor that both read the world (the
//! active persona, preset and system prompt, the prompt history, the chat's
//! writer, the backend label) and assembled the screen. A test could not build
//! a screen without a config directory behind it. The reads live in [`Seed`]
//! now: [`Seed::read`] takes them from disk, [`Seed::in_memory`] fills the same
//! shape with defaults, and [`App::assemble`] is the pure part that takes a
//! seed and builds the `App`. `App::new` is read-then-assemble; `App::for_test`
//! is defaults-then-assemble.

use super::backend_info;
use super::App;
use super::Backend;
use super::Character;
use super::ChatSession;
use super::ChatState;
use super::Comp;
use super::ConfigState;
use super::FileSnapshots;
use super::GenMsg;
use super::History;
use super::HistoryState;
use super::Input;
use super::Jobs;
use super::Layout;
use super::PathState;
use super::PointerState;
use super::RenderState;
use super::RevisionState;
use super::Runtime;
use super::Services;
use super::Session;
use super::SpellState;
use super::StatsState;
use super::TerminalState;
use super::UiState;
use super::Windows;
use super::WriterHandle;
use crate::formatting::Formatting;
#[cfg(test)]
use crate::settings::Settings;
use tokio::sync::mpsc::Sender;

/// The world-derived inputs of `App::assemble`.
pub(super) struct Seed {
    pub user_name: String,
    pub persona_title: String,
    pub persona: String,
    pub persona_position: i64,
    pub preset: Option<crate::preset::Preset>,
    pub persona_snapshot: crate::persona::Persona,
    pub sysprompt_snapshot: Option<crate::sysprompt::SysPrompt>,
    pub formatting_snapshot: Formatting,
    pub runtime: crate::settings::PromptConfig,
    pub hist: History,
    pub global_variables: Vec<(String, String)>,
    pub chat_writer: WriterHandle,
    pub model: String,
    pub source: String,
    pub label: String,
}

impl Seed {
    /// Read the world: the active persona, preset and system prompt, the
    /// prompt history, and a writer for the chat's file.
    pub(super) fn read(chat: &ChatState, services: &Services) -> Seed {
        let root = services.root();
        let p = crate::persona::current_in(&root);
        let sys = crate::sysprompt::current_in(&root);
        let formatting = Formatting::load_in(&root)
            .ok()
            .flatten()
            .unwrap_or_default();
        let pi = crate::settings::PersonaInjection {
            description: p.description.clone(),
            position: p.position,
            depth: p.depth,
            role: p.role,
            lorebook: p.lorebook.clone(),
        };
        let runtime = crate::settings::PromptConfig::from_domain(
            &pi,
            crate::settings::SysPromptSettings::from_prompt(sys.as_ref()),
            &formatting,
            crate::settings::ApiSettings::from_connection(None),
        );
        let (source, model, label) = backend_info(&runtime.api);
        Seed {
            user_name: p.name.clone(),
            persona_title: p.title.clone(),
            persona: pi.description,
            persona_position: pi.position,
            preset: root
                .presets_dir()
                .and_then(|d| crate::preset::current_in(&d)),
            persona_snapshot: p,
            sysprompt_snapshot: sys,
            formatting_snapshot: formatting,
            runtime,
            hist: History::load_in(&root),
            global_variables: crate::config::load_global_variables_in(&root),
            chat_writer: services.writer_for(
                &crate::chatstore::path_for_in(&root, chat.avatar(), chat.file())
                    .unwrap_or_else(|_| std::path::PathBuf::from(chat.file())),
            ),
            model,
            source,
            label,
        }
    }

    /// The same shape with nothing from disk: the fallback persona, no preset
    /// or system prompt, default formatting, empty history, and a writer for a
    /// throwaway path (a `WriterHandle` only touches its file once something
    /// publishes to it).
    #[cfg(test)]
    pub(super) fn in_memory(settings: &Settings, services: &Services) -> Seed {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = crate::persona::initial();
        let pi = settings.persona();
        let formatting = Formatting::default();
        // Test construction: parse the legacy settings value through the
        // adapter so tests can seed display/power overrides directly.
        let runtime = settings.prompt();
        let (source, model, label) = backend_info(&runtime.api);
        Seed {
            user_name: p.name.clone(),
            persona_title: p.title.clone(),
            persona: pi.description,
            persona_position: pi.position,
            preset: None,
            persona_snapshot: p,
            sysprompt_snapshot: None,
            formatting_snapshot: formatting,
            runtime,
            hist: History::at(None),
            global_variables: Vec::new(),
            chat_writer: services
                .writer_for(&std::env::temp_dir().join(format!("tarpi-test-chat-{n}.jsonl"))),
            model,
            source,
            label,
        }
    }
}

impl App {
    /// Build the screen from an already-read seed. Nothing here touches the
    /// filesystem or the config directory.
    pub(super) fn assemble(
        character: Character,
        chat: ChatState,
        gen_tx: Sender<GenMsg>,
        services: std::sync::Arc<Services>,
        chars_per_token: f32,
        seed: Seed,
    ) -> App {
        let Seed {
            user_name,
            persona_title,
            persona,
            persona_position,
            preset,
            persona_snapshot,
            sysprompt_snapshot,
            formatting_snapshot,
            runtime,
            hist,
            global_variables,
            chat_writer,
            model,
            source,
            label,
        } = seed;
        let metrics = StatsState::new(services.clone());
        let backend = Backend::new(&services);
        let files = FileSnapshots::new(persona_snapshot, sysprompt_snapshot, formatting_snapshot);
        let mut config = ConfigState::new(
            runtime,
            files,
            user_name,
            persona_title,
            persona,
            persona_position,
        );
        config.set_global_variables(global_variables);
        let mut app = App {
            chat_session: ChatSession {
                character,
                chat,
                input: Input::default(),
                attachments: crate::attachment::PendingAttachments::default(),
                scroll: 0,
                next_nudge: None,
                next_impersonate: false,
                next_empty_send: false,
                editing: None,
                preset,
                regex_engine: std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
                engine_watch: tokio::sync::watch::channel((
                    0,
                    std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
                ))
                .0,
                engine_deferred: false,
                one_shot_armed: false,
                comp: Comp::default(),
                hist: HistoryState::new(hist),
                vim: true,
                keybinds: crate::keybinds::Keybinds::default(),
                tap_move_cursor: true,
                tap_open_keyboard: true,
                msg_sep: Some('\u{254C}'),
                tools: crate::config::ToolsConfig::default(),
                tool_rounds: 0,
                pending_ask: None,
                tool_turn_active: false,
                tool_replace_last: false,
                tool_reset: false,
                tool_gen_type: None,
            },
            ui: UiState {
                theme: crate::theme::Theme::default_theme(),
                layout: Layout::default(),
                windows: Windows::default(),
                render: RenderState::default(),
                spell: SpellState::default(),
                path: PathState::default(),
                pointer: PointerState::default(),
                terminal: TerminalState::default(),
                status: None,
                reveal: None,
                command_menu: true,
                exit_note: None,
                startup_pick: false,
            },
            runtime: Runtime {
                config,
                jobs: Jobs::default(),
                backend,
                services,
                session: Session::new(),
                revisions: RevisionState::default(),
                chat_writer,
                effects: Vec::new(),
                inbox_tx: None,
                gen_tx,
                metrics,
                chars_per_token,
                should_quit: false,
                exit_to: None,
                open_api: false,
                open_models: false,
                open_formatting: false,
                open_lore: false,
                open_embeddings: false,
                open_presets: false,
                open_char: false,
                open_persona: false,
                open_system: false,
                open_note: false,
                open_memory: false,
                open_config: false,
                open_summarize_prompt: false,
                plugin_submit_pending: false,
                plugin_save_pending: false,
                open_plugins: false,
                plugin_job_token: String::new(),
                plugin_job_seq: 0,
                plugin_gen_outcome: None,
            },
        };
        app.runtime.backend.set_labels(source, model, label);
        // Defer the regex-engine compile (26-script presets take ~600 ms):
        // the first frame must not wait for it. `main` kicks the background
        // build right after attaching the inbox; prompt jobs wait on
        // `engine_watch` for their revision (see generation.rs).
        app.chat_session.engine_deferred = app.chat_session.preset.is_some();
        let pdir = app.runtime.services.root().presets_dir();
        let fp = pdir.as_deref().and_then(|d| {
            app.chat_session
                .preset
                .as_ref()
                .and_then(|p| crate::preset::disk_fingerprint_in(d, &p.id))
        });
        app.runtime.config.files_mut().set_preset_fingerprint(fp);
        app.update_stats();
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> ChatState {
        ChatState::from_parts(
            "Tarpi.png",
            "Tarpi",
            "Tarpi01",
            crate::chat::ChatMetadata::from(serde_json::json!({})),
            Vec::new(),
        )
    }

    #[test]
    fn a_screen_builds_without_a_world_behind_it() {
        let a = App::for_test(
            serde_json::json!({"main_api": "openai"}),
            Character::default(),
            chat(),
        );
        // The defaults a fresh install would have, none of them read from
        // disk: the fallback persona, no preset, no system prompt, no history.
        assert_eq!(a.runtime.config.user_name(), "User");
        assert_eq!(a.runtime.config.files().persona().id, "user");
        assert!(a.chat_session.preset.is_none(), "no preset file is read");
        assert!(a.runtime.config.files().sysprompt().is_none());
        assert_eq!(a.chat_session.hist.len(), 0);
        assert!(!a.runtime.jobs.is_generating());
        assert_eq!(a.runtime.chars_per_token, 4.0);
        // The backend still comes from the settings it was handed.
        assert_eq!(a.runtime.backend.source(), "openai");
        assert_eq!(a.runtime.backend.label(), "openai (unsupported)");

        // merged: two_screens_built_from_the_same_settings_do_not_share_state

        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat());
        a.chat_session.scroll = 7;
        a.runtime.jobs.begin_import();
        let b = App::for_test(serde_json::json!({}), Character::default(), chat());
        assert_eq!(b.chat_session.scroll, 0);
        assert!(!b.runtime.jobs.is_importing());
    }
}
