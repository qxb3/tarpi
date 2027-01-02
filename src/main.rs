mod api;
mod apitui;
mod app;
mod attach;
mod attachment;
mod base64;
mod cache;
mod cardedit;
mod character;
mod charimg;
mod charstore;
mod chat;
mod chatstore;
mod clipboard;
mod cmds;
mod config;
mod conn;
mod connect;
mod edittui;
mod embeddings;
mod embedtui;
mod fmttui;
mod formatting;
mod gen;
mod greetask;
mod greetedit;
mod health;
mod history;
mod imgproto;
mod import;
mod import_st;
mod importask;
mod inlineimg;
mod input;
mod jv;
mod keybinds;
mod leakguard;
mod loreask;
mod lorebook;
mod lorestore;
mod loretui;
mod markup;
mod media;
mod memory;
mod mirror;
mod modelpick;
mod note;
mod pathcomp;
mod persona;
mod picker;
mod plugins;
mod posedit;
mod preset;
mod presetstui;
mod prompt;
mod prose;
mod regexscript;
mod search;
mod serve;
mod services;
mod settings;
mod spell;
mod store;
mod summary;
mod sysprompt;
mod termcolors;
mod textgen;
mod theme;
mod tokens;
mod toolask;
mod tools;
mod tui;
mod ui;
mod wire;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures_util::StreamExt;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::app::App;
use crate::character::Card;
use crate::chat::ChatState;
use crate::chatstore::ChatInfo;

/// How the chat screen of a round was reached (told to the `tarpi serve` log
/// when connected, see `Services::report`).
#[derive(Clone, Copy)]
enum Arrival {
    Start,
    Chat,
    Character,
}

#[derive(Parser, Debug)]
#[command(
    name = "tarpi",
    version,
    about = "Standalone terminal chat client for character cards",
    long_about = "Chat with a character from the terminal. Everything is kept by \
                  tarpi itself in ~/.config/tarpi/ (characters, personas, system prompts, \
                  formatting, chats). Add cards with `/import` (inside a chat); \
                  `tarpi import-st <url>` can copy yours over from a \
                  SillyTavern server. Nothing needs a server \
                  except the backend: replies come from the API connection managed with \
                  `/api` inside a chat.",
    disable_help_subcommand = true,
    after_help = concat!(
        "INSIDE A CHAT:\n",
        "  /chats          choose, create or delete chats (a window)\n",
        "  /chars          choose another character; d deletes one (a window)\n",
        "  /import <card>  add a character: card .png / .json file, chub.ai or pygmalion.chat link\n",
        "  /persona        choose who you are in the chat (a window)\n",
        "  /note           edit this chat's Author's Note (/an)\n",
        "  /memory         vector memory: recall older messages of the chat\n",
        "  /api            API settings (address, model and sampler); back to the chat on quit\n",
        "  /models         switch the active connection's model (a window; saved at once)\n",
        "  /formatting     context and instruct templates (story string, prefixes, suffixes)\n",
        "  /lore           lorebooks: write, import, edit and switch them on (a window)\n",
        "  /embedding      embedding connections (Api, LocalM2v or LocalOnnx) for lorebooks and vector memory (/embed)\n",
        "  /config         edit config.yaml in a window; applied as soon as you save\n",
        "  /char           view and edit this character's card\n",
        "  /char-img       show the card's picture in a square window\n",
        "  /new            new chat with this character (keeps this one)\n",
        "  /newchat        delete this chat and start a new one (/nc)\n",
        "  /summarize      add an in-depth summary of the chat as a new summary branch (/summ)\n",
        "  /deletebranch   delete the branch that is showing (/db)\n",
        "  /new-greeting   add an alternate greeting in a window (/ng)\n",
        "  /del-greeting   delete the greeting that is showing, asks first (/dg)\n",
        "  /regen [nudge]  regenerate the last reply, optionally steered\n",
        "  /swipe [nudge]  new swipe of the last reply, optionally steered\n",
        "  /next [nudge]   ask the character to reply, optionally steered (/n)\n",
        "  /continue       continue the last reply (/c)\n",
        "  /undo [n]       delete the last message, or the last n (/u)\n",
        "  /search [text]  find text in this chat; Enter jumps to a message\n",
        "  /help           all keys and commands\n",
        "\nSHARING BETWEEN DEVICES:\n",
        "  tarpi serve (s)         share your characters, chats and settings on the network\n",
        "  tarpi connect (c) [token]   sync with the provider chosen by `sync: use:` (server or plugin)\n",
        "  tarpi connect --use <id>   pick server or a plugin provider for this run only\n",
        "  tarpi sync [--provider <id>] [--once|--pull|--push|--status]   sync manually with a provider\n",
        "\nTyping / opens a command menu above the input box; the top entry is picked\n(Tab, Shift+Tab, Up, Down to change it, Enter to choose it).\nAfter /import, Tab opens a menu of the folders and card files of the path being\ntyped (Tab or Enter fills one in, a folder opens, a file is imported).\nWith only a / in the box, Up brings back the commands you ran before."
    )
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Character name or card file name (a partial match works).
    /// Leave it out to choose in the character window that opens.
    character: Option<String>,

    /// Chat to open: its number (3) or name (Tarpi03). Default: the latest.
    #[arg(requires = "character", conflicts_with = "new")]
    chat: Option<String>,

    /// Start a new chat instead of continuing the latest one
    #[arg(short, long)]
    new: bool,

    /// List characters, or the chats of the given character, and exit
    #[arg(short, long)]
    list: bool,

    /// Run this process without opening, initializing, or calling any plugin
    /// (management commands still edit the local registry)
    #[arg(long, global = true)]
    disable_plugins: bool,
}

/// The commands that are not a chat. Each has its own options and `--help`,
/// handled by the module that runs it; clap only passes everything after the
/// command name on (`Rest`).
#[derive(Subcommand, Debug)]
enum Commands {
    /// Copy the personas and characters of a SillyTavern server into tarpi's own folders
    #[command(disable_help_flag = true)]
    ImportSt(Rest),
    /// Share characters, chats, personas, system prompts and API connections with other devices (no chat screen)
    #[command(disable_help_flag = true, visible_alias = "s")]
    Serve(Rest),
    /// Chat using the data of a machine that runs `tarpi serve`, keeping a copy in step
    #[command(disable_help_flag = true, visible_alias = "c")]
    Connect(Rest),
    /// Sync using a configured provider (`server` or a plugin provider id)
    #[command(disable_help_flag = true)]
    Sync(Rest),
    /// Install, remove, enable, disable, and list native plugins
    #[command(disable_help_flag = true)]
    Plugin(Rest),
}

/// Everything after a command's name, passed on unchanged (`--help` included).
#[derive(Args, Debug)]
struct Rest {
    // Only here so clap accepts the arguments; the modules re-read them from argv.
    #[arg(num_args = 0.., trailing_var_arg = true, allow_hyphen_values = true)]
    _args: Vec<String>,
}

type Term = Terminal<CrosstermBackend<Stdout>>;

/// Set when the terminal was asked to report modified keys (Shift+Enter).
static KEYS_ENHANCED: AtomicBool = AtomicBool::new(false);

fn char_display_name(c: &Card) -> String {
    let n = c.name();
    if n.is_empty() {
        c.avatar().to_string()
    } else {
        n.to_string()
    }
}

fn avatar_stem(c: &Card) -> String {
    let a = c.avatar().to_lowercase();
    a.strip_suffix(".png").map(|s| s.to_string()).unwrap_or(a)
}

/// Resolve the user's query to exactly one character, or explain why not.
fn find_character<'a>(list: &'a [Card], query: &str) -> Result<&'a Card> {
    let q = query.trim().to_lowercase();
    let q_stem = q.strip_suffix(".png").unwrap_or(&q).to_string();

    let exact: Vec<&Card> = list
        .iter()
        .filter(|c| c.name().to_lowercase() == q || avatar_stem(c) == q_stem)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }

    let candidates: Vec<&Card> = if exact.len() > 1 {
        exact
    } else {
        list.iter()
            .filter(|c| c.name().to_lowercase().contains(&q) || avatar_stem(c).contains(&q_stem))
            .collect()
    };

    match candidates.len() {
        0 => bail!(
            "no character matches '{}'. Run `tarpi -l` to see what is available.",
            query
        ),
        1 => Ok(candidates[0]),
        _ => {
            let mut msg = format!("'{}' matches several characters:\n", query);
            for c in candidates.iter().take(15) {
                msg.push_str(&format!("  {}  ({})\n", char_display_name(c), c.avatar()));
            }
            msg.push_str("Be more specific, or pass the card file name.");
            Err(anyhow!(msg))
        }
    }
}

fn is_fav(c: &Card) -> bool {
    c.fav()
}

fn print_characters(list: &[Card]) {
    let mut items: Vec<&Card> = list.iter().collect();
    items.sort_by_key(|c| char_display_name(c).to_lowercase());
    for c in items {
        println!(
            "{}{}  ({})",
            if is_fav(c) { "\u{2605} " } else { "  " },
            char_display_name(c),
            c.avatar()
        );
    }
}

fn sort_chats_newest_first(chats: &mut [ChatInfo]) {
    chats.sort_by(|a, b| {
        b.last_mes
            .partial_cmp(&a.last_mes)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

/// "5m ago" for a chat ("unknown" when its time is not known).
fn when(c: &ChatInfo) -> String {
    ago(c.last_mes)
}

/// "5m ago", "3h ago", "2d ago" from a millisecond timestamp.
fn ago(ms: f64) -> String {
    if ms <= 0.0 {
        return "unknown".to_string();
    }
    let secs = ((chrono::Utc::now().timestamp_millis() as f64 - ms) / 1000.0).max(0.0) as u64;
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

fn print_chat_list(chats: &[ChatInfo], indent: &str) {
    let width = chats
        .iter()
        .map(|c| c.file_id.chars().count())
        .max()
        .unwrap_or(0);
    // Narrow terminals: drop the size column and shorten the wording.
    let narrow = ui::term_cols() < 60;
    for c in chats {
        if narrow {
            println!(
                "{}{:<w$}  {:>4} msgs  {}",
                indent,
                c.file_id,
                c.chat_items,
                when(c),
                w = width
            );
        } else {
            println!(
                "{}{:<w$}  {:>4} messages  {:>8}  {}",
                indent,
                c.file_id,
                c.chat_items,
                c.file_size,
                when(c),
                w = width
            );
        }
    }
}

// ------------------------------------------------------ chat name lookup

/// Find a chat of one character by exact name, chat number (`3` -> `Tarpi03`)
/// or a unique partial name.
fn match_chat(char_name: &str, chats: &[ChatInfo], query: &str) -> Result<String> {
    let q = query.trim().trim_end_matches(".jsonl").to_string();
    let ql = q.to_lowercase();
    let ids: Vec<String> = chats.iter().map(|c| c.file_id.clone()).collect();

    if let Some(id) = ids.iter().find(|i| i.to_lowercase() == ql) {
        return Ok(id.clone());
    }
    if let Ok(n) = q.parse::<u32>() {
        let safe = chat::safe_name(char_name).to_lowercase();
        for cand in [format!("{}{:02}", safe, n), format!("{}{}", safe, n)] {
            if let Some(id) = ids.iter().find(|i| i.to_lowercase() == cand) {
                return Ok(id.clone());
            }
        }
        bail!(
            "{} has no chat number {}. See `tarpi {} -l`.",
            char_name,
            n,
            char_name
        );
    }
    let prefix: Vec<&String> = ids
        .iter()
        .filter(|i| i.to_lowercase().starts_with(&ql))
        .collect();
    let contains: Vec<&String> = ids
        .iter()
        .filter(|i| i.to_lowercase().contains(&ql))
        .collect();
    for set in [prefix, contains] {
        if set.len() == 1 {
            return Ok(set[0].clone());
        }
        if set.len() > 1 {
            let names: Vec<&str> = set.iter().take(10).map(|s| s.as_str()).collect();
            bail!("'{}' matches several chats: {}", query, names.join(", "));
        }
    }
    bail!(
        "{} has no chat '{}'. See `tarpi {} -l`.",
        char_name,
        query,
        char_name
    )
}

// ------------------------------------------------------- start-up helpers

enum Want {
    Latest,
    New,
    File(String),
}

/// Termux or any other Android terminal.
fn on_android() -> bool {
    std::env::var_os("TERMUX_VERSION").is_some()
        || std::env::var_os("ANDROID_ROOT").is_some()
        || std::env::var("PREFIX")
            .map(|p| p.contains("com.termux"))
            .unwrap_or(false)
}

fn setup_terminal(mouse: bool) -> Result<Term> {
    enable_raw_mode().context("enabling raw mode")?;
    // Read the terminal's theme colours for the prose styling. Must run now:
    // raw mode is on and nothing else is reading the keyboard yet.
    termcolors::detect();
    match setup_terminal_screen(mouse) {
        Ok(term) => Ok(term),
        Err(e) => {
            // Raw mode and possibly the alternate screen / mouse capture are
            // already on; never return an error and leave the terminal broken.
            restore_terminal();
            Err(e)
        }
    }
}

fn setup_terminal_screen(mouse: bool) -> Result<Term> {
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableBracketedPaste)?;
    // With mouse reporting on, taps go to tarpi as clicks. With it off the
    // terminal handles touch itself, so a tap opens the phone's keyboard.
    if mouse {
        execute!(out, EnableMouseCapture)?;
    }
    // Ask for the kitty keyboard protocol (kitty, WezTerm, foot, Ghostty,
    // Alacritty, recent iTerm2, ...) so Shift+Enter can be told from Enter.
    // The sequence is ignored by terminals that do not know it, so send it
    // unconditionally: querying first is unreliable (a terminal can answer
    // the device-attributes probe before the flags probe, which reads as
    // "unsupported" even though it does support the protocol). Other
    // terminals keep working, but Shift+Enter then cannot add a line.
    if execute!(
        out,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        )
    )
    .is_ok()
    {
        KEYS_ENHANCED.store(true, Ordering::SeqCst);
    }
    Ok(Terminal::new(CrosstermBackend::new(out))?)
}

/// Escape sequences that put the terminal back into a usable state. Kept
/// separate so the restore sequence (cursor included) can be tested.
fn write_restore_codes(out: &mut impl Write) {
    use crossterm::Command;
    let mut seq = String::new();
    let _ = DisableMouseCapture.write_ansi(&mut seq);
    let _ = DisableBracketedPaste.write_ansi(&mut seq);
    let _ = LeaveAlternateScreen.write_ansi(&mut seq);
    let _ = crossterm::cursor::Show.write_ansi(&mut seq);
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

fn restore_terminal() {
    if KEYS_ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = disable_raw_mode();
    // Old Windows consoles without virtual-terminal processing need the
    // WinAPI path for the screen/cursor restore; every other terminal and
    // the cross-platform test read the ANSI sequence directly.
    #[cfg(windows)]
    if !crossterm::ansi_support::supports_ansi() {
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
        return;
    }
    let mut out = io::stdout();
    write_restore_codes(&mut out);
}

/// Put mouse reporting back when a screen that temporarily enabled it could
/// not be opened (or closes); a phone's tap-to-keyboard relies on it being off.
fn restore_screen_mouse(effects: &mut Vec<crate::services::Effect>, was_on: bool) {
    if !was_on {
        effects.push(crate::services::Effect::SetMouse(false));
    }
}

/// The active screen: managers are states in the one loop, not
/// awaited modal sub-loops, so generation/tick events keep flowing
/// behind them. Screen state stays encapsulated in the screen structs;
/// `App` (the chat) is untouched by a screen except through its
/// `*_closed` application points.
#[allow(clippy::large_enum_variant)]
enum Screen {
    Chat,
    Api(crate::apitui::ApiScreen),
    Formatting(crate::fmttui::FmtScreen),
    Lore(crate::loretui::LoreScreen),
    Embedding(crate::embedtui::EmbeddingScreen),
    Presets(crate::presetstui::PresetsScreen),
    Char(crate::edittui::CharScreen),
    Pick(crate::edittui::PickScreen),
    Note(crate::edittui::NoteScreen),
    Memory(crate::edittui::MemoryScreen),
    SummarizePrompt(crate::edittui::SummarizePromptScreen),
    Config(crate::edittui::ConfigScreen),
    Models(crate::modelpick::ModelsScreen),
    Plugins(crate::plugins::screen::PluginsScreen),
    Plugin(crate::plugins::screen::PluginSurfaceScreen),
}

fn poll_pending_surfaces(
    app: &mut App,
    screen: &mut Screen,
    modals: &mut Vec<crate::plugins::screen::PluginSurfaceScreen>,
) -> bool {
    let Some(rt) = app.runtime.services.plugin_runtime() else {
        return false;
    };
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    let pending_screen = guard.take_pending_screen();
    let pending_modal = guard.take_pending_modal();
    let mut changed = false;
    if let Some((plugin_id, surface_id)) = pending_screen {
        if let Some((_, reg)) = guard
            .runtime
            .screens()
            .into_iter()
            .find(|(id, _)| id == &surface_id)
        {
            let services = app.runtime.services.clone();
            *screen = Screen::Plugin(crate::plugins::screen::PluginSurfaceScreen::new(
                services,
                plugin_id,
                surface_id,
                reg.title,
                reg.key_hints,
                false,
                false,
            ));
            changed = true;
        }
    }
    if let Some((plugin_id, surface_id)) = pending_modal {
        if let Some((_, reg)) = guard
            .runtime
            .modals()
            .into_iter()
            .find(|(id, _)| id == &surface_id)
        {
            let services = app.runtime.services.clone();
            modals.push(crate::plugins::screen::PluginSurfaceScreen::new(
                services,
                plugin_id,
                surface_id,
                reg.title,
                vec![],
                true,
                reg.fullscreen,
            ));
            changed = true;
        }
    }
    changed
}

/// Own the terminal event stream and forward events into the UI inbox:
/// exactly one consumer of the stream, ever. (An earlier pause/resume
/// hand-back for modal sub-loops was removed when every screen became
/// loop state — nothing pauses the forwarder any more.)
async fn forwarder_task(
    mut events: EventStream,
    inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    tok: tokio_util::sync::CancellationToken,
) {
    use crate::services::UiMsg;
    loop {
        tokio::select! {
            biased;
            _ = tok.cancelled() => break,
            ev = events.next() => match ev {
                Some(Ok(e)) => {
                    if inbox.send(UiMsg::Term(e)).await.is_err() {
                        break;
                    }
                }
                Some(Err(_)) | None => break,
            }
        }
    }
}

/// Execute the queued terminal side effects — the loop is the
/// only task that ever writes to the terminal. Clipboard effects run
/// as External-lane jobs (never blocking the loop on a hung tool).
fn drain_effects(
    app: &mut App,
    term: &mut Term,
    inbox_tx: &tokio::sync::mpsc::Sender<crate::services::UiMsg>,
) -> bool {
    use crate::services::{Effect, Lane, UiMsg};
    let mut cleared = false;
    let effects = std::mem::take(&mut app.runtime.effects);
    for effect in effects {
        match effect {
            Effect::SetMouse(true) => {
                let _ = execute!(io::stdout(), EnableMouseCapture);
            }
            Effect::SetMouse(false) => {
                let _ = execute!(io::stdout(), DisableMouseCapture);
            }
            Effect::ClearScreen => {
                let _ = term.clear();
                cleared = true;
            }
            Effect::WriteBytes(bytes) => {
                let w = term.backend_mut();
                let _ = w.write_all(&bytes);
                let _ = w.flush();
            }
            Effect::CopyClipboard(text) => {
                let tx = inbox_tx.clone();
                let services = app.runtime.services.clone();
                app.runtime.session.spawn(async move {
                    let permit = services
                        .lanes
                        .acquire(Lane::External, &services.stats)
                        .await;
                    let n = text.chars().count();
                    let mut handle =
                        tokio::task::spawn_blocking(move || crate::clipboard::copy(&text));
                    let timed = tokio::time::timeout(Duration::from_secs(2), &mut handle).await;
                    let out = match timed {
                        Ok(Ok(Ok(how))) => Ok((how, n)),
                        Ok(Ok(Err(e))) => Err(e),
                        Ok(Err(e)) => Err(format!(
                            "clipboard {}",
                            crate::services::describe_join_failure(e)
                        )),
                        Err(_) => {
                            // The timeout reports to the user *now*, but
                            // the blocking copy may keep running: move
                            // the lane permit and the join handle into a
                            // supervised waiter that holds the permit
                            // until the copy actually finishes, so a hung
                            // clipboard tool cannot accumulate unbounded
                            // threads behind fresh permits.
                            services.spawn_service(async move {
                                let _permit = permit;
                                let _ = handle.await;
                            });
                            Err("clipboard tool timed out".to_string())
                        }
                    };
                    let _ = tx.send(UiMsg::ClipboardDone(out)).await;
                });
            }
            Effect::ReadClipboard(stamp) => {
                let tx = inbox_tx.clone();
                let services = app.runtime.services.clone();
                app.runtime.session.spawn(async move {
                    let permit = services
                        .lanes
                        .acquire(Lane::External, &services.stats)
                        .await;
                    let mut handle = tokio::task::spawn_blocking(crate::clipboard::paste);
                    let timed = tokio::time::timeout(Duration::from_secs(8), &mut handle).await;
                    let out = match timed {
                        Ok(Ok(res)) => res,
                        Ok(Err(e)) => Err(format!(
                            "clipboard {}",
                            crate::services::describe_join_failure(e)
                        )),
                        Err(_) => {
                            services.spawn_service(async move {
                                let _permit = permit;
                                let _ = handle.await;
                            });
                            Err("clipboard tool timed out".to_string())
                        }
                    };
                    let _ = tx.send(UiMsg::ClipboardPasteReady(stamp, out)).await;
                });
            }
        }
    }
    cleared
}

async fn run_tui(
    term: &mut Term,
    app: &mut App,
    inbox_rx: &mut tokio::sync::mpsc::Receiver<crate::services::UiMsg>,
    inbox_tx: &tokio::sync::mpsc::Sender<crate::services::UiMsg>,
) -> Result<()> {
    use crate::services::{Effect, UiMsg};
    enum Closed {
        Api,
        Formatting,
        Lore,
        Embedding,
        Presets(crate::presetstui::PresetExit),
        Char(crate::edittui::CharExit),
        Pick(crate::edittui::PickExit, crate::edittui::PickScope),
        Note(crate::edittui::NoteExit),
        Memory(crate::edittui::MemoryExit),
        SummarizePrompt(crate::edittui::SummarizePromptExit),
        Config(Box<crate::edittui::ConfigExit>),
        Models(crate::modelpick::ModelsExit),
        Plugins,
        Plugin(serde_json::Value),
    }
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    // A stall must not produce a burst of back-to-back ticks trying to
    // "catch up": skip missed beats.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let img_proto = charimg::detect();
    let mut img_shown = false;
    type InlineSig = (
        Vec<(ratatui::layout::Rect, String, Option<(u16, u16)>)>,
        (u32, u32),
        u8,
    );
    let mut inline_sent: Option<InlineSig> = None;
    // Kitty pictures uploaded to the terminal once; placements after that
    // are tiny `a=p` commands, so scrolling does not resend image data.
    let mut kitty_uploaded: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Draw coalescing: draw on dirty, at most one frame
    // per 33 ms for generation-driven updates; input/resize frames and
    // the first frame bypass the budget so keys always echo immediately.
    let mut dirty = true;
    let mut bypass = true;
    let mut last_draw = std::time::Instant::now() - Duration::from_secs(1);
    // The active screen: managers are loop states, not modal
    // sub-loops, so generation and tick events keep flowing behind them.
    let mut screen = Screen::Chat;
    let mut screen_token: Option<tokio_util::sync::CancellationToken> = None;
    let mut screen_mouse_was_on = true;
    let mut plugin_modals: Vec<crate::plugins::screen::PluginSurfaceScreen> = Vec::new();
    loop {
        if poll_pending_surfaces(app, &mut screen, &mut plugin_modals) {
            dirty = true;
            bypass = true;
        }
        // The picture window closed or another modal covers it: take the
        // terminal-drawn picture off the screen.
        let image_modal_active = matches!(screen, Screen::Chat)
            && app.ui.windows.active_modal() == Some(crate::app::ActiveModal::ImageModal);
        if img_shown && !image_modal_active {
            if img_proto == charimg::Proto::Kitty {
                app.runtime
                    .effects
                    .push(Effect::WriteBytes(charimg::KITTY_DELETE.to_vec()));
            }
            app.runtime.effects.push(Effect::ClearScreen);
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
            if let Some(m) = app.ui.windows.image_modal_mut() {
                m.placed = None;
                let _ = m.want.take();
            }
            img_shown = false;
            dirty = true;
            bypass = true;
        }
        if dirty && (bypass || last_draw.elapsed() >= Duration::from_millis(33)) {
            let t0 = std::time::Instant::now();
            let plugin_services = app.runtime.services.clone();
            match &mut screen {
                Screen::Chat => {
                    term.draw(|f| {
                        app.draw_frame(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Api(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Formatting(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Lore(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Embedding(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Presets(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Char(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Pick(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Note(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Memory(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::SummarizePrompt(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Config(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Models(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
                Screen::Plugins(s) => {
                    term.draw(|f| s.draw(f))?;
                }
                Screen::Plugin(s) => {
                    term.draw(|f| {
                        s.draw(f);
                        let _ = crate::plugins::ui::composite_frame(&plugin_services, app, f);
                    })?;
                }
            }
            if !matches!(screen, Screen::Plugins(_)) && !plugin_modals.is_empty() {
                term.draw(|f| {
                    for m in plugin_modals.iter_mut() {
                        m.draw(f);
                    }
                })?;
            }
            app.runtime.services.stats.record_draw(t0.elapsed());
            last_draw = std::time::Instant::now();
            dirty = false;
            bypass = false;
            // Inline chat pictures are drawn by the terminal over their
            // reserved blank rows. Re-send only when the visible set or the
            // terminal cell geometry changes.
            let placements: Vec<crate::inlineimg::ImagePlacement> =
                if matches!(screen, Screen::Chat)
                    && app.ui.windows.active_modal().is_none()
                    && !app.ui.startup_pick
                {
                    app.ui.layout.inline_images.clone()
                } else {
                    Vec::new()
                };
            let img_res = app.runtime.chat_img_res;
            let sig: InlineSig = (
                placements
                    .iter()
                    .map(|p| (p.rect, p.key.clone(), p.crop))
                    .collect(),
                imgproto::cell_px_key(),
                img_res,
            );
            let mut cleared_now = false;
            if inline_sent.as_ref() != Some(&sig) {
                let had_inline = inline_sent.as_ref().is_some_and(|s| !s.0.is_empty());
                let mut resend_after_redraw = false;
                match img_proto {
                    charimg::Proto::Blocks => {}
                    charimg::Proto::Kitty => {
                        let mut bytes = Vec::new();
                        // Upload each picture once; then replace only the
                        // visible placements (image data stays in the terminal).
                        for p in placements.iter() {
                            let upload_key = format!("{}@{}", p.key, img_res);
                            if !kitty_uploaded.contains(&upload_key) {
                                if let Some(upload) =
                                    crate::inlineimg::kitty_transmit_for(&p.key, img_res)
                                {
                                    bytes.extend_from_slice(&upload);
                                    kitty_uploaded.insert(upload_key);
                                }
                            }
                        }
                        // Remove old placements without freeing image data.
                        bytes.extend_from_slice(b"\x1b_Ga=d,d=a,q=2\x1b\\");
                        let mut placed = Vec::new();
                        for (i, p) in placements.iter().enumerate() {
                            if let Some(esc) = crate::inlineimg::kitty_place_region_for(
                                &p.key,
                                p.rect,
                                i as u32 + 1,
                                p.crop,
                                img_res,
                            ) {
                                placed.extend_from_slice(&esc);
                            }
                        }
                        // Placement commands move the cursor to the picture;
                        // restore it so the composer caret stays put.
                        if !placed.is_empty() {
                            bytes.extend_from_slice(b"\x1b7");
                            bytes.extend_from_slice(&placed);
                            bytes.extend_from_slice(b"\x1b8");
                        }
                        if !bytes.is_empty() {
                            app.runtime.effects.push(Effect::WriteBytes(bytes));
                            drain_effects(app, term, inbox_tx);
                        }
                    }
                    _ => {
                        if had_inline {
                            // Sixel/iTerm2 have no delete-all sequence:
                            // clear and redraw before placing the new set, so
                            // stale pictures cannot show over menus or modals.
                            app.runtime.effects.push(Effect::ClearScreen);
                            drain_effects(app, term, inbox_tx);
                            dirty = true;
                            bypass = true;
                            cleared_now = true;
                            resend_after_redraw = true;
                        } else if !placements.is_empty() {
                            let mut bytes = Vec::new();
                            for (i, p) in placements.iter().enumerate() {
                                if let Some(esc) = crate::inlineimg::escape_region_for(
                                    &p.key,
                                    img_proto,
                                    p.rect,
                                    i as u32 + 1,
                                    p.crop,
                                    img_res,
                                ) {
                                    bytes.extend_from_slice(&esc);
                                }
                            }
                            if !bytes.is_empty() {
                                let mut wrapped = Vec::with_capacity(bytes.len() + 4);
                                wrapped.extend_from_slice(b"\x1b7");
                                wrapped.extend_from_slice(&bytes);
                                wrapped.extend_from_slice(b"\x1b8");
                                app.runtime.effects.push(Effect::WriteBytes(wrapped));
                                drain_effects(app, term, inbox_tx);
                            }
                        }
                    }
                }
                inline_sent = if resend_after_redraw { None } else { Some(sig) };
            }
            // Terminal graphics for the /char-img window are sent after the
            // frame, over the blank cells. Skip this pass after a clear: the
            // forced redraw will place the window picture again.
            if cleared_now {
                if let Some(m) = app.ui.windows.image_modal_mut() {
                    m.placed = None;
                    let _ = m.want.take();
                }
                img_shown = false;
            } else {
                let mut kitty_bytes: Option<Vec<u8>> = None;
                if let Some(m) = app.ui.windows.image_modal_mut() {
                    if let Some(r) = m.want.take() {
                        if m.placed != Some(r) {
                            let mut bytes = Vec::new();
                            if m.proto == charimg::Proto::Kitty {
                                bytes.extend_from_slice(charimg::KITTY_DELETE);
                                kitty_uploaded.clear();
                            }
                            let esc = m.escape(r);
                            if !esc.is_empty() {
                                bytes.extend_from_slice(b"\x1b7");
                                bytes.extend_from_slice(&esc);
                                bytes.extend_from_slice(b"\x1b8");
                            }
                            kitty_bytes = Some(bytes);
                            m.placed = Some(r);
                            img_shown = true;
                        }
                    }
                }
                if let Some(bytes) = kitty_bytes {
                    app.runtime.effects.push(Effect::WriteBytes(bytes));
                    drain_effects(app, term, inbox_tx);
                }
            }
        }
        // Draw coalescing wake-up: when a generation-driven frame is
        // dirty but inside the 33 ms budget, sleep only until the
        // budget expires (instead of waiting for the next event or the
        // 250 ms tick). A throttled streaming parse that was reused for
        // newer text also schedules a wake-up, so the last tokens appear
        // even if the model pauses. Recreated each iteration, so
        // intervening events just shorten the remaining wait.
        let draw_wait = if dirty && !bypass {
            Some(Duration::from_millis(33).saturating_sub(last_draw.elapsed()))
        } else {
            None
        };
        let refresh_wait = if dirty {
            // A dirty frame already sleeps only until its draw budget; a
            // due refresh is picked up by that frame (and may reschedule).
            None
        } else {
            app.ui
                .render
                .next_redraw_at()
                .map(|at| at.saturating_duration_since(std::time::Instant::now()))
        };
        let wake_in = match (draw_wait, refresh_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let mut draw_sleep = Box::pin(tokio::time::sleep(
            wake_in.unwrap_or(Duration::from_secs(3600)),
        ));
        tokio::select! {
            biased;
            _ = &mut draw_sleep => {
                dirty = true;
            }
            msg = inbox_rx.recv() => {
                match msg {
                    Some(UiMsg::Term(ev)) => {
                        let mut needs_draw = true;
                        let mut closed: Option<Closed> = None;
                        if let Event::Resize(_, rows) = &ev {
                            if matches!(screen, Screen::Chat) {
                                if let Some(m) = app.ui.windows.image_modal_mut() {
                                    m.placed = None;
                                }
                                inline_sent = None;
                                kitty_uploaded.clear();
                            }
                            app.on_resize(*rows);
                        }
                        let mut bubble_event: Option<tarpi_plugin_protocol::InputEvent> = None;
                        let mut modal_handled = false;
                        if !matches!(screen, Screen::Plugins(_)) && !plugin_modals.is_empty() {
                            if let Some(top) = plugin_modals.last_mut() {
                                top.on_event(ev.clone(), &mut *app);
                                if top.is_done() {
                                    let res = top.result.clone();
                                    plugin_modals.pop();
                                    if !res.is_null() {
                                        app.show_status(format!("plugin modal closed: {res}"), false);
                                    }
                                }
                            }
                            modal_handled = true;
                            if !plugin_modals.is_empty() {
                                dirty = true;
                                bypass = true;
                            }
                        }
                        let gated_ev = if modal_handled {
                            None
                        } else if matches!(screen, Screen::Plugins(_)) || matches!(screen, Screen::Plugin(_)) {
                            Some(ev)
                        } else {
                            let mut current = Some(ev);
                            if let Some(Event::Key(k)) = &current {
                                if crate::plugins::hooks::dispatch_key_actions(&mut *app, k) {
                                    current = None;
                                }
                            }
                            if let Some(e) = current {
                                let g = crate::plugins::hooks::gateway_input(&mut *app, e);
                                bubble_event = g.bubble_event;
                                g.event
                            } else {
                                None
                            }
                        };
                        if let Some(ev) = gated_ev {
                        match &mut screen {
                            Screen::Chat => match ev {
                                Event::Resize(..) => {}
                                Event::Mouse(m)
                                    if matches!(
                                        m.kind,
                                        crossterm::event::MouseEventKind::Moved
                                    ) =>
                                {
                                    // Pointer motion only redraws when a
                                    // button's hover state changes.
                                    needs_draw = app.on_hover_move(m);
                                }
                                e => app.on_event(e).await,
                            },
                            Screen::Api(s) => {
                                if let Some(text) = s.on_event(ev) {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Api);
                                }
                            }
                            Screen::Formatting(s) => {
                                let act = s.on_event(ev);
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if let Some(text) = act.clipboard {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if let Some((fmt, backup)) = act.save {
                                    let services = app.runtime.services.clone();
                                    let tx = inbox_tx.clone();
                                    app.runtime.session.spawn(async move {
                                        let _permit = services
                                            .lanes
                                            .acquire(crate::services::Lane::Save, &services.stats)
                                            .await;
                                        let res = tokio::task::spawn_blocking(move || {
                                            if backup {
                                                if let Some(path) = crate::config::formatting_path() {
                                                    let _ = std::fs::copy(
                                                        &path,
                                                        path.with_extension("yaml.bad"),
                                                    );
                                                }
                                            }
                                            fmt.save().map_err(|e| format!("{e:#}")).map(|_| fmt)
                                        })
                                        .await;
                                        let out = match res {
                                            Ok(r) => r,
                                            Err(e) => Err(format!(
                                                "formatting save {}",
                                                crate::services::describe_join_failure(e)
                                            )),
                                        };
                                        let _ = tx
                                            .send(crate::services::UiMsg::FormattingSaved(out))
                                            .await;
                                    });
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Formatting);
                                }
                            }
                            Screen::Lore(s) => {
                                if let Some(text) = s.on_event(ev) {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Lore);
                                }
                            }
                            Screen::Embedding(s) => {
                                if let Some(text) = s.on_event(ev) {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Embedding);
                                }
                            }
                            Screen::Presets(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Presets(s.exit()));
                                }
                            }
                            Screen::Char(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Char(s.exit()));
                                }
                            }
                            Screen::Pick(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    let scope = s.scope();
                                    closed = Some(Closed::Pick(s.exit(), scope));
                                }
                            }
                            Screen::Note(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Note(s.exit()));
                                }
                            }
                            Screen::Memory(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Memory(s.exit()));
                                }
                            }
                            Screen::SummarizePrompt(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::SummarizePrompt(s.exit()));
                                }
                            }
                            Screen::Config(s) => {
                                if let Some(text) = s.on_event(ev).await {
                                    app.runtime.effects.push(Effect::CopyClipboard(text));
                                }
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Config(Box::new(s.exit())));
                                }
                            }
                            Screen::Models(s) => {
                                s.on_event(ev);
                                if s.take_tap_keyboard() {
                                    app.open_keyboard_on_tap();
                                }
                                if s.is_done() {
                                    closed = Some(Closed::Models(s.exit()));
                                }
                            }
                            Screen::Plugins(s) => {
                                s.on_event(ev, &mut *app, inbox_tx);
                                if s.is_done() {
                                    closed = Some(Closed::Plugins);
                                }
                            }
                            Screen::Plugin(s) => {
                                s.on_event(ev, &mut *app);
                                if s.is_done() {
                                    closed = Some(Closed::Plugin(s.result.clone()));
                                }
                            }
                        }
                        }
                        if let Some(be) = bubble_event {
                            if !matches!(screen, Screen::Plugins(_)) {
                                crate::plugins::hooks::gateway_bubble(&mut *app, &be);
                            }
                        }
                        if needs_draw {
                            dirty = true;
                            bypass = true;
                        }
                        if let Some(kind) = closed {
                            if let Some(tok) = screen_token.take() {
                                tok.cancel();
                            }
                            screen = Screen::Chat;
                            restore_screen_mouse(&mut app.runtime.effects, screen_mouse_was_on);
                            app.runtime.effects.push(Effect::ClearScreen);
                            let rows = crossterm::terminal::size()
                                .map(|(_, h)| h)
                                .unwrap_or(0);
                            match kind {
                                Closed::Api => app.api_closed(Ok(()), rows).await,
                                Closed::Formatting => app.formatting_closed(Ok(()), rows),
                                Closed::Lore => app.lore_closed(Ok(()), rows),
                                Closed::Embedding => app.embedding_closed(rows),
                                Closed::Presets(exit) => {
                                    app.presets_closed(Ok(exit), rows).await
                                }
                                Closed::Char(exit) => app.char_closed(exit, rows),
                                Closed::Pick(exit, scope) => app.pick_closed(scope, exit, rows),
                                Closed::Note(exit) => app.note_closed(exit, rows).await,
                                Closed::Memory(exit) => app.memory_closed(exit, rows),
                                Closed::SummarizePrompt(exit) => {
                                    app.summarize_prompt_closed(exit, rows)
                                }
                                Closed::Config(exit) => app.config_closed(*exit, rows),
                                Closed::Models(exit) => app.models_closed(Ok(exit), rows).await,
                                Closed::Plugins => {}
                                Closed::Plugin(result) => {
                                    if !result.is_null() {
                                        app.show_status(
                                            format!("plugin surface closed: {result}"),
                                            false,
                                        );
                                    }
                                }
                            }
                            // Do not fire the ticks that piled up while a manager was open.
                            tick.reset();
                        }
                    }
                    Some(UiMsg::Gen(m)) => {
                        app.on_gen_event(m).await;
                        app.apply_plugin_generation_outcome().await;
                        dirty = true;
                    }
                    Some(UiMsg::FormattingSaved(res)) => {
                        if let Screen::Formatting(s) = &mut screen {
                            s.on_saved(res);
                            dirty = true;
                        }
                    }
                    Some(UiMsg::ApiProbe(req, res)) => {
                        if let Screen::Api(s) = &mut screen {
                            s.on_probe(req, res);
                            dirty = true;
                        }
                    }
                    Some(UiMsg::EmbeddingTest(req, res)) => {
                        if let Screen::Embedding(s) = &mut screen {
                            s.on_test(req, res);
                            dirty = true;
                        }
                    }
                    Some(UiMsg::PromptReady {
                        stamp,
                        prompt,
                        embedding_error,
                    }) => {
                        if app.apply_prompt_ready(&stamp, &prompt, embedding_error) {
                            dirty = true;
                            bypass = true;
                        }
                    }
                    Some(UiMsg::ImageReady { stamp, result }) => {
                        if app.stamp_current(&stamp) {
                            match result {
                                Ok(m) => app.ui.windows.set_image_modal(Some(m)),
                                Err(e) => app.show_status(e, true),
                            }
                            dirty = true;
                            bypass = true;
                        }
                    }
                    Some(UiMsg::InlineImageReady) => {
                        // The decoded picture is already in the cache.
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::RegexReady { stamp, engine }) => {
                        if app.apply_regex_ready(&stamp, engine) {
                            dirty = true;
                            bypass = true;
                        }
                    }
                    Some(UiMsg::ApiModels(req, key, res)) => {
                        match &mut screen {
                            Screen::Api(s) => {
                                s.on_models(req, key, res);
                                dirty = true;
                            }
                            Screen::Models(s) => {
                                s.on_models(req, key, res);
                                dirty = true;
                            }
                            _ => {}
                        }
                    }
                    Some(UiMsg::ClipboardDone(Ok((how, n)))) => {
                        app.show_status(
                            format!("yanked {n} chars to the clipboard ({how})"),
                            false,
                        );
                        dirty = true;
                    }
                    Some(UiMsg::ClipboardDone(Err(e))) => {
                        app.show_status(e, true);
                        dirty = true;
                    }
                    Some(UiMsg::ClipboardPasteReady(stamp, res)) => {
                        app.apply_clipboard_paste(stamp, res);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::TokenError(e)) => {
                        app.show_status(
                            format!("token count failed, using the estimate: {e}"),
                            true,
                        );
                        dirty = true;
                    }
                    Some(UiMsg::LorebookImported(res)) => {
                        app.apply_lorebook_imported(res);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::PresetImported(res)) => {
                        app.apply_preset_imported(res);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::LoreCopyDone(outcome)) => {
                        app.apply_lore_copy_done(outcome);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::FileSnapshotsReady(payload)) => {
                        if app.apply_file_snapshots(payload) {
                            dirty = true;
                            bypass = true;
                        }
                    }
                    Some(UiMsg::ImportPrepared(res)) => {
                        app.apply_import_prepared(res).await;
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::ImportPlanned(plan)) => {
                        app.apply_import_planned(plan);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::ImportAskDone(outcome)) => {
                        app.apply_import_ask_done(outcome);
                        dirty = true;
                        bypass = true;
                    }
                    Some(UiMsg::JobFailed(e)) => {
                        app.note_job_failed(e);
                        dirty = true;
                    }
                    Some(UiMsg::Plugin(msg)) => {
                        match msg {
                            plugins::PluginUiMsg::Redraw => {
                                dirty = true;
                                bypass = true;
                            }
                            plugins::PluginUiMsg::Event(ev) => {
                                let svc = app.runtime.services.clone();
                                if let Some(rt) = svc.plugin_runtime() {
                                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                                    ps.runtime.deliver_event(ev);
                                    ps.drain_commands(&mut *app);
                                    if ps.take_redraw() {
                                        dirty = true;
                                    }
                                    for (msg, is_err) in ps.take_notices() {
                                        app.show_status(msg, is_err);
                                    }
                                }
                            }
                            plugins::PluginUiMsg::BuildProgress { label } => {
                                if let Screen::Plugins(s) = &mut screen {
                                    s.on_build_progress(label.clone());
                                }
                                app.show_status(label, false);
                                dirty = true;
                            }
                            plugins::PluginUiMsg::BuildDone { result } => {
                                if let Screen::Plugins(s) = &mut screen {
                                    s.on_build_done(result.clone());
                                }
                                match result {
                                    Ok(o) => app.show_status(format!("plugin {} {} {}", o.kind.label(), o.id, o.version), false),
                                    Err(e) => app.show_status(format!("plugin build failed: {e}"), true),
                                }
                                dirty = true;
                            }
                            plugins::PluginUiMsg::ServiceDone { request_id, result } => {
                                let payload = match result {
                                    Ok(v) => serde_json::json!({"request_id": request_id, "ok": true, "result": v}),
                                    Err(e) => serde_json::json!({"request_id": request_id, "ok": false, "error": e}),
                                };
                                let svc = app.runtime.services.clone();
                                if let Some(rt) = svc.plugin_runtime() {
                                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                                    ps.runtime.deliver_event(tarpi_plugin_protocol::PluginEvent {
                                        topic: "service.complete".into(),
                                        plugin_id: None,
                                        payload,
                                        request_id: Some(request_id),
                                    });
                                    ps.drain_commands(&mut *app);
                                }
                                dirty = true;
                            }
                        }
                    }
                    None => break,
                }
            }
            _ = tick.tick() => {
                // `tarpi connect`: the server went away, so there is nothing to chat on.
                if connect::server_lost() {
                    app.runtime.should_quit = true;
                }
                app.on_tick().await;
                let svc = app.runtime.services.clone();
                if let Some(rt) = svc.plugin_runtime() {
                    let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                    ps.tick(&mut *app);
                    let pending_svc = ps.take_pending_services();
                    if !pending_svc.is_empty() {
                        let svc = app.runtime.services.clone();
                        let tx = inbox_tx.clone();
                        for req in pending_svc {
                            let svc2 = svc.clone();
                            let tx2 = tx.clone();
                            app.runtime.services.spawn_service(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    crate::plugins::services::call_service_blocking(
                                        &svc2,
                                        &req.service,
                                        &req.method,
                                        req.params,
                                        None,
                                    )
                                })
                                .await
                                .map_err(|e| format!("service task {e}"))
                                .and_then(|r| r.map_err(|e| e.message));
                                let _ = tx2
                                    .send(crate::services::UiMsg::Plugin(
                                        crate::plugins::PluginUiMsg::ServiceDone {
                                            request_id: req.request_id,
                                            result: res.map_err(|e| e),
                                        },
                                    ))
                                    .await;
                            });
                        }
                    }
                    if ps.take_redraw() {
                        bypass = true;
                    }
                    for (msg, is_err) in ps.take_notices() {
                        app.show_status(msg, is_err);
                    }
                }
                app.apply_plugin_generation_outcome().await;
                if app.runtime.plugin_submit_pending {
                    app.runtime.plugin_submit_pending = false;
                    app.submit().await;
                    bypass = true;
                }
                if app.runtime.plugin_save_pending {
                    app.runtime.plugin_save_pending = false;
                    app.save().await;
                }
                if let Screen::Lore(s) = &mut screen {
                    s.on_tick();
                }
                if let Screen::Plugin(s) = &mut screen {
                    s.on_tick();
                }
                for m in plugin_modals.iter_mut() {
                    m.on_tick();
                }
                // Panicked session jobs surface on the status row.
                for e in app.runtime.session.poll_finished() {
                    app.note_job_failed(e);
                }
                for e in app.runtime.services.poll_service_jobs() {
                    app.note_job_failed(e);
                }
                dirty = true;
            }
        }
        if drain_effects(app, term, inbox_tx) {
            inline_sent = None;
            kitty_uploaded.clear();
        }
        if app.runtime.open_api {
            app.runtime.open_api = false;
            // The manager is clicked and dragged, so mouse reporting must
            // be on even when a phone's keyboard had switched it off.
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            match crate::apitui::ApiScreen::new(app.runtime.services.clone(), app.connection_rev())
            {
                Ok(mut s) => {
                    let tok = app.runtime.session.child();
                    for fut in s.forwarders(inbox_tx.clone(), tok.clone()) {
                        app.runtime.session.spawn(fut);
                    }
                    screen_token = Some(tok);
                    screen = Screen::Api(s);
                }
                Err(e) => {
                    restore_screen_mouse(&mut app.runtime.effects, screen_mouse_was_on);
                    let rows = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(0);
                    app.api_closed(Err(e), rows).await;
                }
            }
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_models {
            app.runtime.open_models = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            match crate::modelpick::ModelsScreen::new(
                app.runtime.services.clone(),
                app.connection_rev(),
            ) {
                Ok(mut s) => {
                    let tok = app.runtime.session.child();
                    for fut in s.forwarders(inbox_tx.clone(), tok.clone()) {
                        app.runtime.session.spawn(fut);
                    }
                    screen_token = Some(tok);
                    screen = Screen::Models(s);
                }
                Err(e) => {
                    restore_screen_mouse(&mut app.runtime.effects, screen_mouse_was_on);
                    let rows = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(0);
                    app.models_closed(Err(e), rows).await;
                }
            }
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_plugins {
            app.runtime.open_plugins = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Plugins(crate::plugins::screen::PluginsScreen::new(
                app.runtime.services.clone(),
                &cfg,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_formatting {
            app.runtime.open_formatting = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Formatting(crate::fmttui::FmtScreen::new(&app.chat_session.input));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_lore {
            app.runtime.open_lore = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let avatar = app.chat_session.character.avatar.clone();
            let name = app.chat_session.character.name.clone();
            let spellcheck = app.spell_enabled();
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Lore(crate::loretui::LoreScreen::new(
                &app.chat_session.input,
                &avatar,
                &name,
                spellcheck,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_embeddings {
            app.runtime.open_embeddings = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            screen_token = Some(app.runtime.session.child());
            let all = app.chat_session.chat.messages();
            // Keep enough non-system turns for both query modes; calibration
            // applies the configured mode when it builds the actual query.
            let history = crate::embeddings::probe_history(
                all,
                crate::embeddings::QueryMode::Recent,
                None,
                false,
            );
            let probe = crate::embeddings::EmbeddingProbe {
                avatar: app.chat_session.character.avatar.clone(),
                ch: app.chat_session.character.clone(),
                user_name: app.runtime.config.user_name().to_string(),
                persona: app.runtime.config.persona_text().to_string(),
                history,
                continue_text: None,
                empty_send: false,
            };
            screen = Screen::Embedding(crate::embedtui::EmbeddingScreen::new(
                &app.chat_session.input,
                app.runtime.services.clone(),
                inbox_tx.clone(),
                probe,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_presets {
            app.runtime.open_presets = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            screen_token = Some(app.runtime.session.child());
            let character = app
                .chat_session
                .character
                .effective_character_id()
                .map(|id| (id, app.chat_session.character.name.clone()));
            let provider = app.api_provider();
            screen = Screen::Presets(crate::presetstui::PresetsScreen::new(
                app.runtime.services.clone(),
                &app.chat_session.input,
                provider,
                character,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_char {
            app.runtime.open_char = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let avatar = app.chat_session.character.avatar.clone();
            let fallback = app.chat_session.character.clone();
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Char(
                crate::edittui::CharScreen::new(
                    app.runtime.services.clone(),
                    &cfg,
                    &avatar,
                    &fallback,
                )
                .await,
            );
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_persona {
            app.runtime.open_persona = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Pick(
                crate::edittui::PickScreen::new(
                    app.runtime.services.clone(),
                    &cfg,
                    crate::edittui::PickScope::Persona,
                )
                .await,
            );
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_system {
            app.runtime.open_system = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Pick(
                crate::edittui::PickScreen::new(
                    app.runtime.services.clone(),
                    &cfg,
                    crate::edittui::PickScope::System,
                )
                .await,
            );
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_note {
            app.runtime.open_note = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            let n = crate::note::Note::from_chat(&app.chat_session.chat);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Note(crate::edittui::NoteScreen::new(&cfg, &n));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_memory {
            app.runtime.open_memory = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Memory(crate::edittui::MemoryScreen::new(
                app.runtime.services.clone(),
                &cfg,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_summarize_prompt {
            app.runtime.open_summarize_prompt = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            screen_token = Some(app.runtime.session.child());
            screen = Screen::SummarizePrompt(crate::edittui::SummarizePromptScreen::new(
                app.runtime.services.clone(),
                &cfg,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.open_config {
            app.runtime.open_config = false;
            screen_mouse_was_on = app.mouse_reporting();
            if !app.mouse_reporting() {
                app.runtime.effects.push(Effect::SetMouse(true));
            }
            let mut cfg = crate::input::Input::default();
            cfg.copy_config(&app.chat_session.input);
            let text = crate::config::read_text_async(&app.runtime.services).await;
            screen_token = Some(app.runtime.session.child());
            screen = Screen::Config(crate::edittui::ConfigScreen::new(
                app.runtime.services.clone(),
                &text,
                &cfg,
            ));
            dirty = true;
            bypass = true;
            if drain_effects(app, term, inbox_tx) {
                inline_sent = None;
                kitty_uploaded.clear();
            }
        }
        if app.runtime.should_quit {
            break;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    block_on_and_shutdown(runtime, run())
}

/// Run `fut` on `runtime`, then shut the runtime down with a timeout instead
/// of dropping it: dropping waits for every still-running blocking task (a
/// detached git round, a hung clipboard helper, …), which made exit hang
/// after the screen closed when sync work was in flight. `shutdown_timeout`
/// bounds that wait; anything still running then is left to die with the
/// process. The same bound applies when the future panics: otherwise the
/// unwinding runtime drop would hang even after the panic hook restored the
/// terminal.
fn block_on_and_shutdown<F>(runtime: tokio::runtime::Runtime, fut: F) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(fut)));
    runtime.shutdown_timeout(Duration::from_secs(2));
    match outcome {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

async fn run() -> Result<()> {
    crate::plugins::evaluate_process_gates_from_argv(std::env::args());
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    // `tarpi <plugin-command> --help` would otherwise be caught by Clap's
    // top-level help before the plugin CLI pre-scan. If the first word is a
    // plugin command and help was requested, dispatch it now (after gates).
    if !crate::plugins::process_disabled()
        && raw_args.iter().any(|a| a == "--help" || a == "-h")
        && crate::plugins::plugin_cli::candidate_command(&raw_args)
            .is_some_and(|(c, _)| !crate::plugins::plugin_cli::is_builtin_command(&c))
    {
        if let Ok(services) = crate::services::Services::new().map(std::sync::Arc::new) {
            let session = std::sync::Arc::new(std::sync::Mutex::new(
                crate::plugins::session::PluginSession::new(services.clone(), None),
            ));
            services.set_plugin_runtime(session.clone());
            if let Some(res) = crate::plugins::plugin_cli::try_dispatch(&services, &raw_args) {
                let code = match res {
                    Ok(outcome) => {
                        crate::plugins::plugin_cli_tui::finish(outcome, services.clone()).await
                    }
                    Err(msg) => Err(msg),
                };
                if let Some(rt) = services.plugin_runtime() {
                    rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
                }
                services.shutdown_workers();
                return match code {
                    Ok(0) => Ok(()),
                    Ok(code) => std::process::exit(code),
                    Err(msg) => Err(anyhow::anyhow!(msg)),
                };
            }
            services.shutdown_workers();
        }
    }
    let mut cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // --help / --version are normal Clap exits, not errors.
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                e.exit();
            }
            // A plugin CLI provider may own this top-level command. Load
            // plugins only after gates and only when Clap does not recognize
            // the command shape; otherwise exit with Clap's normal error.
            if !crate::plugins::process_disabled() {
                if let Ok(services) = crate::services::Services::new().map(std::sync::Arc::new) {
                    let session = std::sync::Arc::new(std::sync::Mutex::new(
                        crate::plugins::session::PluginSession::new(services.clone(), None),
                    ));
                    services.set_plugin_runtime(session.clone());
                    if let Some(res) = crate::plugins::plugin_cli::try_dispatch(&services, &raw_args) {
                        let code = match res {
                            Ok(outcome) => {
                                crate::plugins::plugin_cli_tui::finish(outcome, services.clone()).await
                            }
                            Err(msg) => Err(msg),
                        };
                        if let Some(rt) = services.plugin_runtime() {
                            rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
                        }
                        services.shutdown_workers();
                        return match code {
                            Ok(0) => Ok(()),
                            Ok(code) => std::process::exit(code),
                            Err(msg) => Err(anyhow::anyhow!(msg)),
                        };
                    }
                    services.shutdown_workers();
                }
            }
            e.exit();
        }
    };
    if cli.disable_plugins {
        crate::plugins::set_flag_disabled(true);
    }
    if matches!(cli.command, Some(Commands::Plugin(_))) {
        return crate::plugins::cli::run().await;
    }
    // The commands have their own arguments and `--help`: each module reads
    // them again from the command line. Everything else is the chat CLI.
    // `connect` is the chat CLI too, on a copy of another machine's data: it
    // syncs first (see `connect`), then you pick a character as usual.
    let mut sync_session: Option<connect::Session> = None;
    let mut plugin_sync_sessions: Vec<crate::plugins::sync::PluginSyncSession> = Vec::new();
    // Process-wide services: one shared HTTP client,
    // lanes, model cache and stats, built once for every round (and
    // handed to serve/connect so their tasks/reporter live in it).
    let services = std::sync::Arc::new(crate::services::Services::new()?);
    // Load the plugin runtime once for this process after all disable gates
    // were evaluated (after management, which never loads plugins). The
    // library set is fixed for the process lifetime and is shared by chat and
    // headless modes.
    let mode = match &cli.command {
        Some(Commands::ImportSt(_)) => ("import-st", true),
        Some(Commands::Serve(_)) => ("serve", true),
        Some(Commands::Connect(_)) => ("connect", true),
        Some(Commands::Sync(_)) => ("sync", true),
        _ => ("chat", false),
    };
    let plugin_session = std::sync::Arc::new(std::sync::Mutex::new({
        let mut ps = crate::plugins::session::PluginSession::new(services.clone(), None);
        ps.set_mode(mode.0, None, mode.1);
        ps
    }));
    services.set_plugin_runtime(plugin_session);
    // Subcommands that exit without opening the chat screen still go
    // through the writer flush below: `serve`/`connect` writes land in
    // the same per-file writers as chat saves.
    let early_exit: Option<Result<()>> = match cli.command.take() {
        Some(Commands::ImportSt(_)) => Some(import_st::run(services.clone()).await),
        Some(Commands::Serve(_)) => Some(serve::run(services.clone()).await),
        Some(Commands::Sync(_)) => {
            let argv: Vec<String> = std::env::args().skip(1).collect();
            let idx = argv
                .iter()
                .position(|a| a == "sync")
                .map(|i| i + 1)
                .unwrap_or(argv.len());
            let rest = argv.get(idx..).unwrap_or(&[]).to_vec();
            Some(plugins::sync::run_cli(services.clone(), None, &rest).await)
        }
        Some(Commands::Plugin(_)) => unreachable!("plugin management is handled before services"),
        Some(Commands::Connect(_)) => match connect::run(services.clone()).await? {
            connect::ConnectRun::Session(s) => {
                sync_session = Some(s);
                None
            }
            connect::ConnectRun::Plugin(s) => {
                plugin_sync_sessions.push(s);
                None
            }
        },
        None => None,
    };
    if let Some(result) = early_exit {
        if let Some(rt) = services.plugin_runtime() {
            rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
        }
        let unflushed = services.flush_all_writers(Duration::from_secs(10)).await;
        if unflushed > 0 {
            eprintln!(
                "tarpi: {unflushed} file writer(s) still had unwritten snapshots at exit (check the disk)"
            );
        }
        return result;
    }
    // `tarpi <plugin-command>` with no extra arguments parses as a
    // character name; give registered plugin CLI commands precedence.
    if cli.command.is_none() {
        if let Some(res) = crate::plugins::plugin_cli::try_dispatch(&services, &raw_args) {
            let code = match res {
                Ok(outcome) => {
                    crate::plugins::plugin_cli_tui::finish(outcome, services.clone()).await
                }
                Err(msg) => Err(msg),
            };
            if let Some(rt) = services.plugin_runtime() {
                rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
            }
            services.shutdown_workers();
            return match code {
                Ok(0) => Ok(()),
                Ok(code) => std::process::exit(code),
                Err(msg) => Err(anyhow::anyhow!(msg)),
            };
        }
    }
    let cfg = config::load_in(&services.root())?;
    let characters = charstore::list_async(&services).await?;

    let chars_per_token = cfg.chars_per_token.unwrap_or(3.2);
    // Mouse reporting starts on, so messages can be clicked or tapped. On a
    // phone, tapping the input box turns it off to bring up the keyboard
    // (see `App::touch`).
    let touch = on_android();
    let mut mouse_on = true;

    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();

    // ---- -l: list characters, or one character's chats, and exit
    if cli.list {
        match cli.character.as_deref() {
            Some(q) => {
                let entry = find_character(&characters, q)?;
                let mut chats = chatstore::list_async(&services, entry.avatar()).await?;
                sort_chats_newest_first(&mut chats);
                if chats.is_empty() {
                    println!("(no chats yet for {})", char_display_name(entry));
                } else {
                    print_chat_list(&chats, "");
                }
            }
            None => print_characters(&characters),
        }
        return Ok(());
    }

    // Optional plugin sync providers, alongside a `connect --use server`
    // copy when both are configured (the shared round lock orders them): the
    // background sessions start only for connect runs — `connect --use <id>`
    // already brought its own session above, and a plain `tarpi` never starts
    // one, so an ordinary session never syncs in the background and quitting
    // it never waits on the network.
    if plugin_sync_sessions.is_empty() && sync_session.is_some() {
        for provider_id in cfg.sync().plugin_provider_ids() {
            match plugins::sync::start_background(
                services.clone(),
                &cfg,
                &provider_id,
                false,
            )
            .await
            {
                Ok(Some(s)) => plugin_sync_sessions.push(s),
                Ok(None) => {}
                Err(e) => eprintln!("tarpi: sync provider `{provider_id}`: {e:#}"),
            }
        }
    }

    // ---- no characters at all: make a basic one, so there is always something to pick
    let characters = if characters.is_empty() {
        charstore::ensure_default_async(&services)
            .await
            .context("could not create the default character")?;
        let fresh = charstore::list_async(&services).await?;
        if fresh.is_empty() {
            bail!("no characters, and the default one could not be created");
        }
        fresh
    } else {
        characters
    };

    // ---- who to chat with, and which chat
    // Without a name on the command line the chat screen opens with the
    // `/chars` window over it (the character is chosen there, see
    // `App::startup_pick`). The screen needs some character to be built
    // around: the first one, as a chat in memory only that is never saved.
    let mut startup_pick = false;
    // `tarpi -n` with no name: the new chat is for whoever gets chosen.
    let mut pending_new = false;
    let mut entry: Card = match cli.character.as_deref() {
        Some(q) => find_character(&characters, q)?.clone(),
        None if interactive => {
            startup_pick = true;
            pending_new = cli.new;
            let mut sorted = characters.clone();
            sorted.sort_by_key(|c| char_display_name(c).to_lowercase());
            sorted[0].clone()
        }
        None => {
            eprintln!("Usage: tarpi [character] [chat] [-n]   (tarpi --help for more)\n");
            eprintln!("Characters:");
            print_characters(&characters);
            std::process::exit(2);
        }
    };
    let mut want = match cli.chat.clone() {
        Some(c) => Want::File(c),
        None if cli.new => Want::New,
        None => Want::Latest,
    };

    // Always give the terminal back, even on panic.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    // One round per chat screen. Choosing something in the `/chats` or
    // `/characters` window leaves the screen and comes back here for the next round.
    let mut arrival = Arrival::Start;
    loop {
        // The first round without a character on the command line is only the
        // setting for the character window: nothing is opened or saved.
        let startup = std::mem::take(&mut startup_pick);
        if startup {
            want = Want::New;
        }
        let avatar = entry.avatar().to_string();
        // The list may be "shallow" (lazyLoadCharacters), so always fetch the full card.
        // Card + chat list are independent: load them in parallel.
        let (full_res, chats_res) = tokio::join!(
            charstore::get_async(&services, &avatar),
            chatstore::list_async(&services, &avatar),
        );
        let full = full_res?;
        let character = full.into_character();

        let mut chats = chats_res?;
        sort_chats_newest_first(&mut chats);
        let ids: Vec<String> = chats.iter().map(|c| c.file_id.clone()).collect();
        let next_name = chat::next_chat_name(&character.name, &ids);

        let active_persona = persona::current_in(&services.root());
        let user_name = active_persona.name.clone();
        let persona_text = active_persona.description.clone();

        let explicit = matches!(want, Want::File(_));
        let (file, created_new) = match std::mem::replace(&mut want, Want::Latest) {
            Want::New => (next_name, true),
            Want::Latest => match chats.iter().find(|c| !chat::is_summary_backup(&c.file_id)) {
                Some(c) => (c.file_id.clone(), false),
                None => (next_name, true),
            },
            Want::File(q) => (match_chat(&character.name, &chats, &q)?, false),
        };

        let (chat_state, synced) = if created_new {
            let mut st = ChatState::new_empty(&avatar, &character.name, &file);
            if let Some(g) = app::make_greeting(&character, &user_name, &persona_text) {
                st.push_message(g);
            }
            (st, false)
        } else {
            let lines = chatstore::load_async(&services, &avatar, &file).await?;
            if lines.is_empty() && explicit {
                bail!(
                    "chat '{}' not found for {}. Run `tarpi {} -l`.",
                    file,
                    character.name,
                    character.name
                );
            }
            let mut st = ChatState::from_lines(&avatar, &character.name, &file, lines);
            // Older chats get the card's alternate greetings too.
            let synced = app::sync_greetings(&mut st, &character, &user_name, &persona_text);
            (st, synced)
        };

        let char_name = character.name.clone();
        if !startup {
            services.report(match (created_new, arrival) {
                (true, _) => format!("started a new chat {} with {}", file, char_name),
                (false, Arrival::Start) => format!("opened chat {} with {}", file, char_name),
                (false, Arrival::Chat) => format!("switched to chat {} with {}", file, char_name),
                (false, Arrival::Character) => {
                    format!("switched to {}: opened chat {}", char_name, file)
                }
            });
        }
        // Bounded generation channel (backpressure to the HTTP read) feeding
        // the one UI inbox through a session-owned forwarder task.
        let (gen_tx, mut gen_rx) = tokio::sync::mpsc::channel(256);
        let (inbox_tx, mut inbox_rx) = tokio::sync::mpsc::channel(256);
        let mut app = App::new(
            character,
            chat_state,
            gen_tx,
            services.clone(),
            chars_per_token,
        );
        app.attach_token_inbox(inbox_tx.clone());
        app.runtime.inbox_tx = Some(inbox_tx.clone());
        // Deferred regex-engine compile (heavy presets): start it now so
        // it overlaps terminal setup; the first frame does not wait.
        app.kick_regex_engine();
        {
            let tok = app.runtime.session.child();
            let inbox_tx = inbox_tx.clone();
            app.runtime.session.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = tok.cancelled() => break,
                        msg = gen_rx.recv() => {
                            match msg {
                                Some(m) => {
                                    if inbox_tx
                                        .send(crate::services::UiMsg::Gen(m))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }
            });
        }
        if (created_new && !startup) || synced {
            app.save().await;
        }

        // The standalone API connection (`/api`), if one is set up.
        app.set_connection(
            conn::Store::load_async(&services)
                .await?
                .active_connection(),
        );
        app.hint_if_no_connection();
        app.set_touch(touch);
        // Also what `/config` runs after a save, so a change applies live.
        app.apply_config(&cfg);
        app.set_max_rows(crossterm::terminal::size().map(|(_, h)| h).unwrap_or(0));
        app.set_mouse_reporting(mouse_on);
        let svc = app.runtime.services.clone();
        if let Some(rt) = svc.plugin_runtime() {
            let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
            ps.set_inbox(inbox_tx.clone());
            ps.startup(&mut app);
            ps.on_session_open(&mut app, &avatar, &file);
            for (msg, is_err) in ps.take_notices() {
                app.show_status(msg, is_err);
            }
        }
        if startup {
            app.open_startup_picker().await;
        }
        let mut term = setup_terminal(mouse_on)?;
        // setup_terminal runs the terminal colour probe. App::new built its
        // theme before that, from the light/dark fallback; rebuild it now so
        // every screen slot and prose colour uses the detected palette.
        app.ui.theme = crate::theme::Theme::default_theme();
        // The crossterm forwarder owns the EventStream for the round and
        // feeds terminal events into the inbox. Start it only after the
        // terminal setup: setup reads the terminal's colour replies itself.
        {
            let tok = app.runtime.session.child();
            app.runtime
                .session
                .spawn(forwarder_task(EventStream::new(), inbox_tx.clone(), tok));
        }
        let result = run_tui(&mut term, &mut app, &mut inbox_rx, &inbox_tx).await;
        {
            let svc = app.runtime.services.clone();
            if let Some(rt) = svc.plugin_runtime() {
                let mut ps = rt.lock().unwrap_or_else(|e| e.into_inner());
                ps.on_session_close(&mut app, &avatar, &file);
            }
        }
        app.flush_chat_with(Duration::from_secs(10)).await;
        let unflushed = services.flush_all_writers(Duration::from_secs(10)).await;
        if unflushed > 0 {
            eprintln!(
                "tarpi: {unflushed} file writer(s) still had unwritten snapshots at exit (check the disk)"
            );
        }
        // Round teardown: cancel and drain this round's tasks
        // before the next round (or exit) rebuilds the screen.
        let _ = app.runtime.session.drain(Duration::from_secs(2)).await;
        restore_terminal();
        let _ = term.show_cursor();
        result?;
        // Said after the screen is gone (a character was deleted: tarpi quit).
        if let Some(note) = app.ui.exit_note.take() {
            println!("{}", note);
        }
        mouse_on = app.mouse_reporting() || touch;
        if connect::server_lost() {
            break;
        }

        match app.runtime.exit_to.take() {
            None => {
                if !startup {
                    services.report(format!("left chat {} with {}", file, char_name));
                }
                break;
            }
            Some(app::Exit::NewChat) => want = Want::New,
            Some(app::Exit::Pick) => {
                // The last chat is gone, or the character was deleted: the
                // `choose a character` window again. A deleted character has
                // to be replaced to build the screen behind the window.
                let mut fresh = charstore::list_async(&services).await?;
                if !fresh.iter().any(|c| c.avatar() == entry.avatar()) {
                    if fresh.is_empty() {
                        charstore::ensure_default_async(&services)
                            .await
                            .context("could not create the default character")?;
                        fresh = charstore::list_async(&services).await?;
                    }
                    if fresh.is_empty() {
                        bail!("no characters, and the default one could not be created");
                    }
                    fresh.sort_by_key(|c| char_display_name(c).to_lowercase());
                    entry = fresh[0].clone();
                }
                arrival = Arrival::Start;
                startup_pick = true;
                pending_new = false;
            }
            Some(app::Exit::Chat {
                avatar,
                file: chat_file,
            }) => {
                arrival = Arrival::Chat;
                if avatar != entry.avatar() {
                    let fresh = charstore::list_async(&services).await?;
                    entry = fresh
                        .iter()
                        .find(|c| c.avatar() == avatar)
                        .cloned()
                        .ok_or_else(|| anyhow!("character '{}' not found", avatar))?;
                    arrival = Arrival::Character;
                }
                pending_new = false;
                want = Want::File(chat_file);
            }
            Some(app::Exit::Character(avatar)) => {
                arrival = Arrival::Character;
                // Read the list again: cards may have been added since the start.
                let fresh = charstore::list_async(&services).await?;
                entry = fresh
                    .iter()
                    .find(|c| c.avatar() == avatar)
                    .cloned()
                    .ok_or_else(|| anyhow!("character '{}' not found", avatar))?;
                want = if std::mem::take(&mut pending_new) {
                    Want::New
                } else {
                    Want::Latest
                };
            }
        }
    }
    if let Some(rt) = services.plugin_runtime() {
        rt.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
    }
    if std::env::var_os("TARPI_ASYNC_STATS").is_some() {
        services.stats.print();
    }
    // `tarpi connect`: send what changed during the last seconds.
    if let Some(session) = sync_session {
        session.finish().await;
    }
    for session in plugin_sync_sessions {
        session.finish().await;
    }
    services.shutdown_workers();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Effect;

    #[test]
    fn restore_sequence_shows_the_cursor_and_leaves_the_alt_screen() {
        let mut buf = Vec::new();
        write_restore_codes(&mut buf);
        let out = String::from_utf8_lossy(&buf);
        assert!(
            out.contains("\x1b[?25h"),
            "cursor must be shown again: {out:?}"
        );
        assert!(
            out.contains("\x1b[?1049l"),
            "alternate screen must be left: {out:?}"
        );
    }

    #[test]
    fn failed_screen_open_restores_previously_off_mouse_reporting() {
        let mut effects = Vec::new();
        restore_screen_mouse(&mut effects, false);
        assert_eq!(effects, vec![Effect::SetMouse(false)]);
        let mut effects = Vec::new();
        restore_screen_mouse(&mut effects, true);
        assert!(effects.is_empty());
    }

    #[test]
    fn panic_shutdown_does_not_wait_for_hung_blocking_tasks() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.spawn_blocking(|| std::thread::sleep(Duration::from_secs(6)));
        let start = std::time::Instant::now();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            block_on_and_shutdown(runtime, async { panic!("test panic") })
        }));
        assert!(caught.is_err());
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "panic shutdown waited on a blocking task"
        );
    }
}
