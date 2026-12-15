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

use super::*;
use crate::formatting::Formatting;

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
    pub hist: History,
    pub chat_writer: WriterHandle,
    pub model: String,
    pub source: String,
    pub label: String,
}

impl Seed {
    /// Read the world: the active persona, preset and system prompt, the
    /// prompt history, and a writer for the chat's file.
    pub(super) fn read(settings: &Value, chat: &ChatState, services: &Services) -> Seed {
        let p = crate::persona::current();
        let pi = crate::settings::PersonaInjection::from_settings(settings);
        let (source, model, label) = backend_info(settings);
        Seed {
            user_name: p.name.clone(),
            persona_title: p.title.clone(),
            persona: pi.description,
            persona_position: pi.position,
            preset: crate::preset::current(),
            persona_snapshot: p,
            sysprompt_snapshot: crate::sysprompt::current(),
            formatting_snapshot: Formatting::load().ok().flatten().unwrap_or_default(),
            hist: History::load(),
            chat_writer: services.writer_for(
                &crate::chatstore::path_for(&chat.avatar, &chat.file)
                    .unwrap_or_else(|_| std::path::PathBuf::from(&chat.file)),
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
    pub(super) fn in_memory(settings: &Value, services: &Services) -> Seed {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = crate::persona::initial();
        let pi = crate::settings::PersonaInjection::from_settings(settings);
        let (source, model, label) = backend_info(settings);
        Seed {
            user_name: p.name.clone(),
            persona_title: p.title.clone(),
            persona: pi.description,
            persona_position: pi.position,
            preset: None,
            persona_snapshot: p,
            sysprompt_snapshot: None,
            formatting_snapshot: Formatting::default(),
            hist: History::at(None),
            chat_writer: services.writer_for(
                &std::env::temp_dir().join(format!("tarpi-test-chat-{n}.jsonl")),
            ),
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
        settings: Value,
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
            hist,
            chat_writer,
            model,
            source,
            label,
        } = seed;
        let metrics = StatsState::new(services.clone());
        let backend = Backend::new(&services);
        let files = FileSnapshots::new(persona_snapshot, sysprompt_snapshot, formatting_snapshot);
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
            jobs: Jobs::default(),
            layout: Layout::default(),
            status: None,
            next_nudge: None,
            next_impersonate: false,
            edit_mode: false,
            render: RenderState::default(),
            exit_note: None,
            gen_tx,
            services,
            session: Session::new(),
            chat_rev: 0,
            settings_rev: 0,
            preset_rev: 0,
            next_job_id: 0,
            chat_writer,
            effects: Vec::new(),
            inbox_tx: None,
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
            startup_pick: false,
            preset,
            windows: Windows::default(),
            regex_engine: std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
            engine_watch: tokio::sync::watch::channel((
                0,
                std::sync::Arc::new(crate::regexscript::RegexEngine::default()),
            ))
            .0,
            engine_deferred: false,
            files,
            one_shot_armed: false,
            editing: None,
            settings_ver: 0,
            metrics,
            reveal: None,
            comp: Comp::default(),
            hist: HistoryState::new(hist),
            command_menu: true,
            spell: SpellState::default(),
            path: PathState::default(),
            pointer: PointerState::default(),
            vim: true,
            tap_move_cursor: true,
            tap_open_keyboard: true,
            msg_sep: Some('\u{254C}'),
            chars_per_token,
            backend,
        };
        app.backend.set_labels(source, model, label);
        // Defer the regex-engine compile (26-script presets take ~600 ms):
        // the first frame must not wait for it. `main` kicks the background
        // build right after attaching the inbox; prompt jobs wait on
        // `engine_watch` for their revision (see generation.rs).
        app.engine_deferred = app.preset.is_some();
        let fp = app
            .preset
            .as_ref()
            .and_then(|p| crate::preset::disk_fingerprint(&p.id));
        app.files.set_preset_fingerprint(fp);
        app.update_stats();
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> ChatState {
        ChatState {
            avatar: "Tarpi.png".to_string(),
            char_name: "Tarpi".to_string(),
            file: "Tarpi01".to_string(),
            header: serde_json::json!({}),
            messages: Vec::new(),
        }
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
        assert_eq!(a.user_name, "User");
        assert_eq!(a.files.persona().id, "user");
        assert!(a.preset.is_none(), "no preset file is read");
        assert!(a.files.sysprompt().is_none());
        assert_eq!(a.hist.len(), 0);
        assert!(!a.jobs.is_generating());
        assert_eq!(a.chars_per_token, 4.0);
        // The backend still comes from the settings it was handed.
        assert_eq!(a.backend.source(), "openai");
        assert_eq!(a.backend.label(), "openai (unsupported)");
    }

    #[test]
    fn two_screens_built_from_the_same_settings_do_not_share_state() {
        let mut a = App::for_test(serde_json::json!({}), Character::default(), chat());
        a.scroll = 7;
        a.jobs.begin_import();
        let b = App::for_test(serde_json::json!({}), Character::default(), chat());
        assert_eq!(b.scroll, 0);
        assert!(!b.jobs.is_importing());
    }
}
