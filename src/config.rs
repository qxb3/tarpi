use anyhow::{bail, Context, Result};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use unicode_width::UnicodeWidthChar;

/// Settings read from `~/.config/tarpi/config.yaml`.
///
/// Every key is optional: whatever is missing keeps its default. An older
/// `config.toml` (same keys) is still read when there is no `config.yaml`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileConfig {
    /// Rough characters-per-token ratio used when trimming old history to fit
    /// the context window. Lower = more conservative. Default 3.2.
    pub chars_per_token: Option<f32>,
    /// The menu of `/commands` that opens above the input box while a command
    /// is typed (Tab / arrows / Enter pick from it). Default true.
    pub command_menu: Option<bool>,
    /// `sync:` section: sharing between devices (`tarpi serve` / `tarpi connect`).
    sync: Option<SyncSection>,
    mouse: Option<MouseConfig>,
    /// `editor:` section: how the text boxes behave (see `EditorConfig`).
    editor: Option<EditorConfig>,
    /// `msg_seperator:` section (`msg_separator:` is read too).
    #[serde(rename = "msg_seperator", alias = "msg_separator")]
    msg_separator: Option<MsgSeparatorConfig>,
    /// `keybinds:` — override any chat action's key(s); omitted actions keep
    /// their built-in defaults (see [`crate::keybinds`]).
    keybinds: Option<BTreeMap<String, crate::keybinds::KeybindSpec>>,
    /// `tools:` — model tool calling for chat-completion connections.
    tools: Option<ToolsConfig>,
}

/// Global tool-calling settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ToolsConfig {
    /// Offer tarpi's built-in tools to chat-completion models and run calls.
    /// Default false (also overridable per chat with `/tools`).
    pub enabled: bool,
    /// Maximum tool -> model follow-up rounds per user turn. Default 4.
    pub max_rounds: usize,
    /// Hide tool calls/results in the chat transcript. They still run.
    /// Default false.
    pub hide: bool,
    /// Maximum characters in one tool result. Default 8000.
    pub max_result_chars: usize,
}

/// Default cap for one tool result, in characters.
pub const DEFAULT_MAX_RESULT_CHARS: usize = 8000;

impl Default for ToolsConfig {
    fn default() -> Self {
        ToolsConfig {
            enabled: false,
            max_rounds: 4,
            hide: false,
            max_result_chars: DEFAULT_MAX_RESULT_CHARS,
        }
    }
}

/// `sync:` section as written in the file (every key optional).
#[derive(Debug, Clone, Default)]
struct SyncSection {
    /// Default provider for `tarpi connect`: `server` or `git`.
    use_provider: Option<String>,
    /// Existing `serve` / `connect` provider (`sync.server:` or legacy flat keys).
    server: Option<SyncMap>,
    /// Generic Git remote storage (`sync.git:`).
    git: Option<GitSyncMap>,
}

/// The `sync:` server map as written (every key optional).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct SyncMap {
    serve_url: Option<String>,
    serve_trust_all: Option<bool>,
    encrypted: Option<bool>,
    clean_api_keys: Option<bool>,
    #[serde(alias = "only")]
    items: Option<Vec<String>>,
}

/// The `sync.git:` map as written (every key optional).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct GitSyncMap {
    remote: Option<String>,
    branch: Option<String>,
    path: Option<String>,
    items: Option<Vec<String>>,
    auth: Option<String>,
    token_env: Option<String>,
    clean_api_keys: Option<bool>,
    interval_secs: Option<u64>,
}

impl<'de> Deserialize<'de> for SyncSection {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use serde::de::Error as DeError;
        let value = serde_yaml::Value::deserialize(deserializer)?;
        let map = match value {
            serde_yaml::Value::Null => return Ok(SyncSection::default()),
            // The serving machine's shorthand: `sync: [chat, api, system]`.
            serde_yaml::Value::Sequence(seq) => {
                let items: Vec<String> = serde_yaml::from_value(serde_yaml::Value::Sequence(seq))
                    .map_err(D::Error::custom)?;
                return Ok(SyncSection {
                    server: Some(SyncMap {
                        items: Some(items),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            }
            serde_yaml::Value::Mapping(m) => m,
            _ => return Err(D::Error::custom(
                "sync: expected a mapping (use/server/git or legacy flat keys) or a list of items",
            )),
        };
        let mut sec = SyncSection::default();
        let mut legacy = serde_yaml::Mapping::new();
        for (k, v) in map {
            let Some(key) = k.as_str() else {
                return Err(D::Error::custom("sync: keys must be strings"));
            };
            match key {
                "use" => {
                    let s: String = serde_yaml::from_value(v).map_err(D::Error::custom)?;
                    sec.use_provider = Some(s);
                }
                "server" => {
                    if !v.is_null() {
                        sec.server = Some(
                            serde_yaml::from_value(v).map_err(D::Error::custom)?,
                        );
                    }
                }
                "git" => {
                    if !v.is_null() {
                        sec.git = Some(
                            serde_yaml::from_value(v).map_err(D::Error::custom)?,
                        );
                    }
                }
                "serve_url" | "serve_trust_all" | "encrypted" | "clean_api_keys" | "items"
                | "only" => {
                    legacy.insert(k, v);
                }
                other => {
                    return Err(D::Error::custom(format!(
                        "sync: unknown key `{other}` (expected use, server, git, or legacy serve_url/serve_trust_all/encrypted/clean_api_keys/items)"
                    )))
                }
            }
        }
        if !legacy.is_empty() {
            if sec.server.is_some() || sec.git.is_some() {
                return Err(D::Error::custom(
                    "sync: legacy flat keys cannot be mixed with server/git sections",
                ));
            }
            let m: SyncMap = serde_yaml::from_value(serde_yaml::Value::Mapping(legacy))
                .map_err(D::Error::custom)?;
            sec.server = Some(m);
        }
        Ok(sec)
    }
}

/// Git-backed sync provider settings with defaults filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSyncConfig {
    /// Any Git remote URL (`file://`, SSH, HTTPS, self-hosted). None when not set.
    pub remote: Option<String>,
    /// Remote branch to store the files on. Default `main`.
    pub branch: String,
    /// Optional subfolder inside the repository. None means repository root.
    pub path: Option<String>,
    /// `items:` categories to sync; None means the legacy default (`chat`,
    /// `api`, `system`), with API keys cleaned unless `clean_api_keys` is off.
    pub items: Option<Vec<String>>,
    /// `auto`, `ssh`, `token`, or `helper`.
    pub auth: String,
    /// Environment variable holding the HTTPS token for `auth: token`.
    pub token_env: Option<String>,
    /// Strip API keys (`api_key` fields) from synced `api.yaml` and
    /// `embeddings.yaml` before they enter the repository. Default true;
    /// `false` stores raw keys (explicitly risky).
    pub clean_api_keys: bool,
    /// Background polling interval; 0 disables the timer.
    pub interval_secs: u64,
}

impl Default for GitSyncConfig {
    fn default() -> Self {
        GitSyncConfig {
            remote: None,
            branch: "main".to_string(),
            path: None,
            items: None,
            auth: "auto".to_string(),
            token_env: None,
            clean_api_keys: true,
            interval_secs: 60,
        }
    }
}

impl GitSyncConfig {
    pub fn is_configured(&self) -> bool {
        self.remote.as_deref().is_some_and(|r| !r.trim().is_empty())
    }

    /// Effective scope; item selection is the same `items:` list as the
    /// server provider. API keys are cleaned by default (`clean_api_keys`).
    pub fn raw_scope(&self) -> crate::mirror::Scope {
        match &self.items {
            Some(items) => {
                crate::mirror::Scope::parse(items).unwrap_or(crate::mirror::Scope::LEGACY)
            }
            None => crate::mirror::Scope::LEGACY,
        }
    }

    pub fn effective_scope(&self) -> crate::mirror::Scope {
        self.raw_scope()
    }
}

/// The sharing settings with their defaults filled in (see [`FileConfig::sync`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
    /// Default provider for `tarpi connect`: `server` or `git`.
    pub use_provider: String,
    /// Address of the machine that runs `tarpi serve`, e.g. "192.168.1.20:7878"
    /// (port 7878 if left out). `tarpi connect` uses it. Default: none.
    pub serve_url: Option<String>,
    /// `true`: no token is needed between `tarpi serve` and `tarpi connect`.
    /// On the serving machine, `serve` lets every client in; on the other
    /// device, `connect` does not ask for a token. `false` (default): the
    /// token is required.
    pub serve_trust_all: bool,
    /// `true` (default): the link between `serve` and `connect` is encrypted.
    /// Both sides must have the same setting; they tell each other when not.
    pub encrypted: bool,
    /// `true` (default): strip API keys from synced `api.yaml` /
    /// `embeddings.yaml`; local keys are preserved on each device.
    pub clean_api_keys: bool,
    /// `items:`: what `tarpi serve` shares with connecting devices —
    /// `chat` (chats, characters, lorebooks and personas together), `api`,
    /// `formatting`, `system`, `config`, `preset` and `command_hist`. Only
    /// the serving machine's list counts: a connecting device syncs what the
    /// server offers and cannot choose more. `None` (the key left out): the
    /// server shares `chat`, `api` and `system`, as it always has. Validated
    /// by `load`.
    pub items: Option<Vec<String>>,
    /// Git-backed storage provider settings (`sync.git:`).
    pub git: GitSyncConfig,
}

impl SyncConfig {
    /// What a `tarpi serve` with these settings offers to connecting
    /// devices (see [`SyncConfig::items`]).
    pub fn offer(&self) -> crate::mirror::Scope {
        match &self.items {
            Some(items) => {
                crate::mirror::Scope::parse(items).unwrap_or(crate::mirror::Scope::LEGACY)
            }
            None => crate::mirror::Scope::LEGACY,
        }
    }
}

/// `mouse:` section.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MouseConfig {
    /// Phones (Termux): tapping a text input (the chat box, text windows,
    /// full-screen editors, search/help/filter lines) opens the on-screen
    /// keyboard. Mouse reporting is switched off for a moment so the terminal
    /// sees the tap itself. Has no effect on desktop terminals.
    pub open_keyboard_on_tap: bool,
    /// Clicking / tapping inside the input box moves the text cursor there.
    pub tap_to_move_cursor: bool,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            open_keyboard_on_tap: true,
            tap_to_move_cursor: true,
        }
    }
}

/// `editor:` section: how the input box and the text windows behave.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    /// Auto-close `"`, `'`, `*` and brackets while typing in the input box.
    /// Default true.
    pub autopair: bool,
    /// Offline spell checking in the chat input box and the text windows
    /// (`/char`, `/persona`, `/lore`): misspelled words get a red underline.
    /// Default false (off).
    pub spellcheck: bool,
    /// `true`: line numbers count from the cursor line (each other line
    /// shows its distance from it; the cursor line keeps its absolute
    /// number). `false`: absolute numbers. Multi-line text windows only —
    /// never the chat box. Default false.
    pub relative_line_numbers: bool,
    /// `true`: long lines wrap at the window edge (Up/Down move by display
    /// row). `false`: a line is one row, clipped with horizontal scrolling
    /// that follows the cursor (Up/Down move by line). Text windows only —
    /// the chat box always wraps. Default true.
    pub wrap: bool,
    /// Lines kept visible above and below the cursor when a text window
    /// scrolls to follow it (vim's `scrolloff`); fewer near the start/end
    /// of the text, and never more than half the window. `0` (the default):
    /// the cursor may sit on the edge row.
    pub scroll_off: usize,
    /// Columns kept visible left and right of the cursor when a text
    /// window scrolls horizontally to follow it (only with `wrap: false`,
    /// the only mode that scrolls sideways). Never more than half the
    /// window width. `0` (the default): the cursor may sit on the edge
    /// column.
    pub side_scroll_off: usize,
    /// `editor.vim:` — the vim-style modes (see `VimConfig`).
    pub vim: Option<VimConfig>,
}

impl Default for EditorConfig {
    fn default() -> Self {
        EditorConfig {
            autopair: true,
            spellcheck: false,
            relative_line_numbers: false,
            wrap: true,
            scroll_off: 0,
            side_scroll_off: 0,
            vim: None,
        }
    }
}

/// `editor.vim:` section.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct VimConfig {
    /// `true`: vim-style INSERT / NORMAL / VISUAL modes in the input box.
    /// `false`: plain text editing, the box is always in "typing" mode.
    pub enabled: bool,
    /// Keys that, typed quickly one after the other in INSERT mode, switch to
    /// NORMAL mode. Two or more characters, e.g. `qq` or `jk`.
    pub normal_mode_keys: String,
    /// The `<leader>` key of the NORMAL / VISUAL mappings (`<leader>y` copies
    /// to the system clipboard). One character, or `space`. Default space.
    pub leader: String,
}

impl Default for VimConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            normal_mode_keys: "qq".to_string(),
            leader: "space".to_string(),
        }
    }
}

/// The vector memory settings: older messages of the chat that are close in
/// meaning to the latest ones are added to the prompt (see `memory`). They are
/// not part of `config.yaml`: only the `/memory` window
/// changes them, and they live in `vector-memory.yaml` (see
/// `load_vector_memory`), which `serve` and `connect` share.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VectorMemoryConfig {
    /// Switched on. Default false.
    pub enabled: bool,
    /// How many older messages come back. Default 3.
    pub results: usize,
    /// The latest this-many messages are not searched (they are normally
    /// still in the prompt). Default 12.
    pub recent: usize,
    /// How close a message must be to come back, in percent (0 to 100).
    /// Default 15.
    pub min_score: usize,
    /// Where the memories go: this many messages from the end of the chat
    /// (0 = after the last one). Default 4.
    pub depth: usize,
    /// Who the memories are said by: `system`, `user` or `assistant`.
    /// Default `system`.
    pub role: String,
    /// The text that is put into the prompt; `{{result}}` is where the
    /// recalled messages go (see `memory::render`).
    pub template: String,
}

impl Default for VectorMemoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            results: 3,
            recent: 12,
            min_score: 15,
            depth: 4,
            role: "system".to_string(),
            template: crate::memory::DEFAULT_TEMPLATE.to_string(),
        }
    }
}

impl VectorMemoryConfig {
    /// The settings as YAML, the way the window writes them.
    fn to_yaml(&self) -> String {
        format!(
            "# Vector memory. Managed by /memory inside a chat.\n\
             enabled: {}\nresults: {}\nrecent: {}\nmin_score: {}\ndepth: {}\nrole: {}\ntemplate: {}\n",
            self.enabled,
            self.results,
            self.recent,
            self.min_score.min(100),
            self.depth,
            match self.role.trim().to_lowercase().as_str() {
                "user" => "user",
                "assistant" => "assistant",
                _ => "system",
            },
            // A JSON string is a YAML string too, and keeps the line breaks.
            serde_json::to_string(&self.template).unwrap_or_else(|_| "\"\"".to_string())
        )
    }
}

/// Read the vector memory settings from `text`; a missing key keeps its default.
fn parse_vector_memory(text: &str) -> VectorMemoryConfig {
    if text
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        return VectorMemoryConfig::default();
    }
    serde_yaml::from_str(text).unwrap_or_default()
}

/// The vector memory settings (off, with the defaults, when there is no file
/// or it cannot be read).
pub fn load_vector_memory_in(root: &StorageRoot) -> VectorMemoryConfig {
    root.vector_memory_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_vector_memory(&t))
        .unwrap_or_default()
}

/// `/memory`: write the settings to `vector-memory.yaml`.
pub fn load_vector_memory() -> VectorMemoryConfig {
    load_vector_memory_in(&storage_root())
}

pub fn save_vector_memory_in(root: &StorageRoot, cfg: &VectorMemoryConfig) -> Result<()> {
    let path = root.vector_memory_path().context("no config folder")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    // Written whole or not at all: `tarpi serve` may read the file while it is
    // saved, and a half-written one reads as "off, all defaults".
    crate::mirror::write_atomic(&path, cfg.to_yaml().as_bytes(), None)
}

pub fn save_vector_memory(cfg: &VectorMemoryConfig) -> Result<()> {
    save_vector_memory_in(&storage_root(), cfg)
}

/// The `/summarize-prompt` window: the instructions `/summarize` sends, with
/// `{{user}}` and `{{char}}` filled in per request (see
/// `summary::DEFAULT_PROMPT` and `summary::body`). Like the vector memory
/// settings they are not part of `config.yaml`: only the window changes them,
/// and they live in `summarize-prompt.yaml` in the shared data root, which
/// `serve` and `connect` share. No file (or an empty prompt in it) means the
/// built-in default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SummarizePromptConfig {
    pub prompt: String,
}

impl Default for SummarizePromptConfig {
    fn default() -> Self {
        SummarizePromptConfig {
            prompt: crate::summary::DEFAULT_PROMPT.to_string(),
        }
    }
}

impl SummarizePromptConfig {
    /// The effective prompt: the saved text, or the built-in default when it
    /// is blank.
    pub fn effective(&self) -> String {
        if self.prompt.trim().is_empty() {
            crate::summary::DEFAULT_PROMPT.to_string()
        } else {
            self.prompt.clone()
        }
    }

    /// The settings as YAML, the way the window writes them.
    fn to_yaml(&self) -> String {
        format!(
            "# The prompt /summarize sends ({{{{user}}}} and {{{{char}}}} are filled in).\n\
             # Managed by /summarize-prompt inside a chat.\n\
             prompt: {}\n",
            // A JSON string is a YAML string too, and keeps the line breaks.
            serde_json::to_string(&self.effective()).unwrap_or_else(|_| "\"\"".to_string())
        )
    }
}

/// Read the summarize prompt settings from `text`; a missing key keeps the
/// built-in default.
fn parse_summarize_prompt(text: &str) -> SummarizePromptConfig {
    if text
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        return SummarizePromptConfig::default();
    }
    serde_yaml::from_str(text).unwrap_or_default()
}

/// The prompt `/summarize` sends: the text saved by `/summarize-prompt`, or
/// the built-in default when there is no file or it cannot be read.
pub fn load_summarize_prompt_in(root: &StorageRoot) -> String {
    root.summarize_prompt_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_summarize_prompt(&t).effective())
        .unwrap_or_else(|| crate::summary::DEFAULT_PROMPT.to_string())
}

/// `/summarize-prompt`: write the prompt to `summarize-prompt.yaml`.
pub fn save_summarize_prompt_in(root: &StorageRoot, prompt: &str) -> Result<()> {
    let path = root.summarize_prompt_path().context("no config folder")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let cfg = SummarizePromptConfig {
        prompt: prompt.to_string(),
    };
    // Written whole or not at all, like the vector memory settings.
    crate::mirror::write_atomic(&path, cfg.to_yaml().as_bytes(), None)
}

/// `msg_seperator:` section: the rule drawn between two messages.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MsgSeparatorConfig {
    /// `true`: a faint line of `char` under every message. `false`: just an
    /// empty row between messages.
    pub enabled: bool,
    /// The character the line is made of (one character).
    #[serde(rename = "char")]
    pub ch: String,
}

impl Default for MsgSeparatorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ch: "\u{254C}".to_string(),
        }
    }
}

impl MsgSeparatorConfig {
    /// The character of the line: exactly one visible character (not a
    /// control or zero-width one).
    pub fn glyph(&self) -> Option<char> {
        let mut it = self.ch.chars();
        match (it.next(), it.next()) {
            (Some(c), None) if !c.is_control() && c.width().unwrap_or(0) > 0 => Some(c),
            _ => None,
        }
    }
}

impl VimConfig {
    /// The NORMAL-mode key sequence as characters (already validated by `load`).
    pub fn keys(&self) -> Vec<char> {
        self.normal_mode_keys.trim().chars().collect()
    }
}

impl VimConfig {
    /// The leader key: a single character, or `space` / `<space>`.
    pub fn leader_char(&self) -> Option<char> {
        let l = self.leader.as_str();
        if l.eq_ignore_ascii_case("space") || l.eq_ignore_ascii_case("<space>") || l == " " {
            return Some(' ');
        }
        let mut it = l.chars();
        match (it.next(), it.next()) {
            (Some(c), None) if !c.is_alphanumeric() && !c.is_control() => Some(c),
            _ => None,
        }
    }
}

impl FileConfig {
    /// The `sync:` settings, with the defaults filled in.
    pub fn sync(&self) -> SyncConfig {
        let sec = self.sync.clone().unwrap_or_default();
        let server = sec.server.unwrap_or_default();
        let g = sec.git.unwrap_or_default();
        SyncConfig {
            use_provider: sec.use_provider.unwrap_or_else(|| "server".to_string()),
            serve_url: server.serve_url,
            serve_trust_all: server.serve_trust_all.unwrap_or(false),
            encrypted: server.encrypted.unwrap_or(true),
            clean_api_keys: server.clean_api_keys.unwrap_or(true),
            items: server.items,
            git: GitSyncConfig {
                remote: g.remote,
                branch: g.branch.unwrap_or_else(|| "main".to_string()),
                path: g
                    .path
                    .map(|p| p.trim().trim_matches('/').to_string())
                    .filter(|p| !p.is_empty()),
                items: g.items,
                auth: g.auth.unwrap_or_else(|| "auto".to_string()),
                token_env: g.token_env,
                clean_api_keys: g.clean_api_keys.unwrap_or(true),
                interval_secs: g.interval_secs.unwrap_or(60),
            },
        }
    }

    pub fn mouse(&self) -> MouseConfig {
        self.mouse.clone().unwrap_or_default()
    }

    /// The `editor:` section, with defaults for whatever is missing.
    pub fn editor(&self) -> EditorConfig {
        self.editor.clone().unwrap_or_default()
    }

    /// The `editor.vim:` section, with defaults for whatever is missing.
    pub fn vim(&self) -> VimConfig {
        self.editor().vim.clone().unwrap_or_default()
    }

    pub fn msg_separator(&self) -> MsgSeparatorConfig {
        self.msg_separator.clone().unwrap_or_default()
    }

    /// The `tools:` section, with defaults for whatever is missing.
    pub fn tools(&self) -> ToolsConfig {
        self.tools.clone().unwrap_or_default()
    }

    /// Resolved chat keybinds (defaults plus any `keybinds:` overrides).
    pub fn keybinds(&self) -> crate::keybinds::Keybinds {
        crate::keybinds::Keybinds::from_config(self.keybinds.as_ref())
            .unwrap_or_else(|_| crate::keybinds::Keybinds::default())
    }
}

/// A commented starting point, written the first time tarpi runs without
/// any config file.
const TEMPLATE: &str = "\
# tarpi configuration. Every option is optional; the values below are the defaults.

# Characters per token, used to trim old chat history to fit the context window.
# Lower is more conservative.
# chars_per_token: 3.2

# The menu of /commands that opens above the input box when you type a
# slash: the top entry is highlighted, Tab / Down and Shift+Tab / Up move
# through it, Enter chooses the highlighted one (and adds a space). false: no
# menu, and Enter runs exactly what you typed.
# command_menu: true

# Model tool calling (chat-completion connections): offer the built-in tools
# (roll_dice, random_choice, tarot_draw, search_chat, search_lorebook,
# character_info, get_time, ask), run the model's tool
# calls locally and let it continue with the results. Off by default; turn it
# on per chat with /tools on (or set enabled: true here).
# ask pauses the reply and shows choices (plus an optional custom answer) in
# place of the input box until you answer or press Esc.
# Tool calls/results are turn-local: only the final prose is saved and replayed.
# max_rounds bounds tool -> model follow-up rounds per turn (1-16).
# max_result_chars caps the size of one tool result (256-100000).
tools:
  enabled: false
  max_rounds: 4
  max_result_chars: 8000
  # Hide tool calls and results in the chat transcript.
  hide: false

# Sharing between devices (`tarpi serve` / `tarpi connect`) and Git storage.
# Each provider is its own category under `sync:`.
sync:
  # use: default provider for `tarpi connect`: server | git. Omitted: server.
  # `tarpi connect --use server` or `--use git` overrides this for one run.
  use: server
  # server: the existing `tarpi serve` / `tarpi connect` TCP provider.
  server:
    # serve_url: the machine that runs `tarpi serve`, for `tarpi connect` on this
    # device (host:port; the port may be left out for 7878).
    # serve_url: 192.168.1.20:7878
    # serve_trust_all: true needs no token: `tarpi serve` (on the serving
    # machine) lets every client in without one, and `tarpi connect` finds that
    # out from the server and does not ask for one (it only matters on the
    # serving machine). Anyone who can reach the port can then read and change
    # everything shared (including API keys when clean_api_keys is false), so
    # only use it on a network you fully trust. With `encrypted: true` they
    # cannot listen in, but the server
    # cannot be told from an impostor either. false: the token `tarpi serve`
    # prints is required.
    serve_trust_all: false
    # encrypted: true encrypts everything between `tarpi serve` and `tarpi
    # connect` (X25519 key exchange, ChaCha20-Poly1305), and the token is proved
    # without being sent, so nobody on the network can read the chats or shared
    # settings (or API keys when clean_api_keys is false), or change them on the
    # way. Set it the same on both devices: one that
    # is set differently says so and does not connect. false: plain TCP, only
    # for a network you trust (or through an SSH tunnel).
    encrypted: true
    # clean_api_keys: true strips api_key fields from synced api.yaml and
    # embeddings.yaml (local keys are preserved on each device; the synced
    # copies only carry the connections' addresses/models/settings). Set false
    # to sync raw API keys — only if you understand the risk.
    clean_api_keys: true
    # items: what `tarpi serve` (on this machine) shares with connecting
    # devices. Only the serving machine's list counts: a device running
    # `tarpi connect` syncs what the server offers and cannot choose more.
    # Each name is a kind of file: chat (chats, characters, lorebooks and
    # personas together), api (api.yaml), formatting (formatting.yaml),
    # system (system-prompt.jsonl, vector-memory.yaml and embeddings.yaml), config
    # (config.yaml), preset (presets/*.json; which preset is active stays
    # per machine) and command_hist (command_history: recent commands and
    # messages; off unless listed). Left out, a server shares chat, api and
    # system, as it always has; formatting.yaml, config.yaml and
    # command_history then stay on each machine.
    # (On the serving machine the section may also be written as a plain
    # list: `sync: [chat, api, system]`.)
    # items: [chat, api, system]
  # git: optional Git storage provider (GitHub, GitLab, self-hosted, any Git
  # remote). Works alongside the server provider.
  # git:
  #   remote: git@github.com:you/tarpi-data.git
  #   branch: main
  #   # path: tarpi          # optional subfolder in the repository
  #   # items: [chat, api, formatting, system, config, preset]
  #   # clean_api_keys: true strips api_key fields from api.yaml and
  #   # embeddings.yaml before they enter this repository; API keys stay local.
  #   # Set false to store raw API keys in the repository (risky).
  #   clean_api_keys: true
  #   # auth: auto | ssh | token | helper (token read from environment)
  #   # auto accepts any remote; ssh needs user@host:path or ssh://;
  #   # token and helper need an http(s) remote.
  #   auth: auto
  #   # token_env: TARPI_GIT_TOKEN
  #   # Background auto-sync interval; 0 disables the timer.
  #   interval_secs: 60

mouse:
  # Phones (Termux): tapping a text input opens the on-screen keyboard
  # (chat box, text windows, full-screen editors, search/help/filter lines).
  # tarpi turns mouse reporting off for a moment so the tap reaches the
  # terminal. Does nothing on desktop terminals.
  open_keyboard_on_tap: true
  # Clicking / tapping in the input box moves the text cursor to that spot.
  tap_to_move_cursor: true

editor:
  # Auto-close quotes, *asterisks*, `backticks` and brackets while typing: \" gives \"|\",
  # ' gives '|', ` gives `|`, * gives *|*, ** gives **|**, ( gives (|). Typing the closer steps
  # over it, and Backspace between a pair removes both. Stays off next to words
  # (2*3, 5\", don't).
  autopair: true
  # Spell checking in the input box and the /char, /persona and /lore windows:
  # misspelled words get a red underline (the red of your terminal's theme).
  # Works offline with a built-in English word list covering the American,
  # British, Canadian, Australian and South African spellings, modern and
  # roleplay vocabulary; your own words can go in
  # ~/.config/tarpi/dictionary.txt (one per line), and the character's and
  # your persona's names are always accepted.
  # Off by default.
  spellcheck: false
  # true: line numbers in multi-line text windows count from the cursor line
  # (other lines show their distance, the cursor line its absolute number).
  # false: absolute line numbers. Never applies to the chat box.
  relative_line_numbers: false
  # true: long lines wrap at the window edge; Up/Down move by display row.
  # false: each line is one row, clipped with horizontal scrolling that
  # follows the cursor; Up/Down move by line. Text windows only — the chat
  # box always wraps.
  wrap: true
  # Lines kept visible above and below the cursor when scrolling follows
  # it (vim's scrolloff), in the text windows and the chat box alike.
  # 0 = the cursor may sit on the edge row.
  scroll_off: 0
  # Columns kept visible left/right of the cursor when a text window
  # scrolls sideways to follow it (only with wrap: false).
  side_scroll_off: 0
  vim:
    # true: vim-style INSERT / NORMAL / VISUAL modes in the input box.
    # false: normal text editing (arrow keys, Home/End, ...), no modes.
    enabled: true
    # Typed quickly in INSERT mode, these keys switch to NORMAL mode.
    # Two or more characters, for example qq or jk. Ignored when vim is disabled.
    normal_mode_keys: qq
    # The <leader> key for NORMAL / VISUAL mode mappings: one character
    # (for example a comma) or the word space. <leader>y copies to the
    # system clipboard (<leader>yy a line, <leader>y{motion}, or on a VISUAL
    # selection); plain y only fills vim's own register.
    leader: space

msg_seperator:
  # true: a faint line runs under every message, made of the character below.
  # false: no line, only an empty row between messages.
  enabled: true
  # The character the line is made of: exactly one character. Put it in quotes
  # (YAML reads a bare - # * or ' as something else).
  char: \"\u{254C}\"

# Keyboard shortcuts for the chat screen (the keys below are the defaults).
# Every action is listed; change any key, leave an action out for its default,
# or set it to `none` to disable it. One key or a list of keys works:
#   send: ctrl+enter
#   edit_last: [ctrl+p, alt+p]
#   help: none
# Chords: ctrl / alt / shift + a key (enter, esc, tab, up, down, left,
# right, home, end, pgup, pgdn, backspace, delete, insert, f1..f24, space,
# plus, or one character). Keys resolve by context: send accepts an open
# menu, stop closes one, and the arrow/menu actions follow the cursor, menu
# or history depending on where you are. `?` / F1 shows the current keys.
# Conflicting keys (two actions active in the same context) are rejected.
keybinds:
  # chat
  send: enter                 # send message / save edit / accept a menu
  newline: shift+enter        # insert a new line in the composer
  stop: esc                   # stop generating / cancel edit / close menu
  quit_or_clear: ctrl+c       # clear non-empty box; quit when empty
  delete_or_quit: ctrl+d      # delete at cursor; quit when empty
  continue: ctrl+k            # continue the last reply
  regenerate: ctrl+r          # regenerate the last reply
  cycle_reply_mode: ctrl+t # cycle /regen, /swipe, /next in the composer
  edit_last: ctrl+p           # edit the character's last reply
  edit_user: ctrl+o           # edit your own last message
  save_card: ctrl+s           # save an edited greeting to the card
  help: f1                    # open the help reference
  # navigation
  swipe_prev: left            # previous swipe/greeting (empty box)
  swipe_next: right           # next swipe/greeting (empty box)
  branch_prev: ctrl+left      # previous summary branch (empty box)
  branch_next: ctrl+right     # next summary branch (empty box)
  page_up: pageup             # scroll chat up
  page_down: pagedown         # scroll chat down
  history_prev: up            # older history entry
  history_next: down          # newer history entry
  complete: tab               # completion / spelling suggestions
  menu_next: down             # next completion or suggestion entry
  menu_prev: [up, backtab]    # previous completion or suggestion entry
  # editing
  line_start: [home, ctrl+a]  # start of line
  line_end: [end, ctrl+e]     # end of line
  word_left: alt+left         # move one word left
  word_right: alt+right       # move one word right
  cursor_left: left           # cursor left
  cursor_right: right         # cursor right
  cursor_up: up               # cursor up (multi-line / NORMAL mode)
  cursor_down: down           # cursor down (multi-line / NORMAL mode)
  backspace: backspace        # delete before cursor
  delete: delete              # delete at cursor
  clear_line: ctrl+u          # clear the line
  delete_word: ctrl+w         # delete the word before cursor
  half_page_up: ctrl+u        # half a box up (NORMAL / VISUAL)
  half_page_down: ctrl+d      # half a box down (NORMAL / VISUAL)
";

/// `~/.config/tarpi`: where the settings that belong to this machine live
/// (`config.yaml`, `command_history`, `dictionary.txt`) and, normally, the data.
fn dir() -> Option<PathBuf> {
    // POSIX-style tooling (and the live harness) sets XDG_CONFIG_HOME; on
    // Windows that overrides the usual %APPDATA% location when present.
    #[cfg(windows)]
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return Some(PathBuf::from(x).join("tarpi"));
        }
    }
    dirs::config_dir().map(|d| d.join("tarpi"))
}

/// Resolved storage paths: the local config directory, the shared data root
/// and the sync-shared flags. A value owned by `Services`/`App`; the
/// process-wide default exists only for the binary entry point and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageRoot {
    local: Option<PathBuf>,
    data: Option<PathBuf>,
    api_local: bool,
    formatting_shared: bool,
    config_shared: bool,
    command_hist_shared: bool,
}

impl StorageRoot {
    /// A root with local and shared data in the same folder.
    pub fn for_root(root: PathBuf) -> StorageRoot {
        StorageRoot {
            local: Some(root.clone()),
            data: Some(root),
            api_local: false,
            formatting_shared: false,
            config_shared: false,
            command_hist_shared: false,
        }
    }

    /// The root described by the process-level flags (set once at startup).
    pub fn from_globals() -> StorageRoot {
        StorageRoot {
            local: dir(),
            data: data(),
            api_local: API_LOCAL.load(Ordering::Relaxed),
            formatting_shared: FORMATTING_SHARED.load(Ordering::Relaxed),
            config_shared: CONFIG_SHARED.load(Ordering::Relaxed),
            command_hist_shared: COMMAND_HIST_SHARED.load(Ordering::Relaxed),
        }
    }

    pub fn with_api_local(mut self, local: bool) -> StorageRoot {
        self.api_local = local;
        self
    }

    pub fn with_formatting_shared(mut self, shared: bool) -> StorageRoot {
        self.formatting_shared = shared;
        self
    }

    pub fn with_config_shared(mut self, shared: bool) -> StorageRoot {
        self.config_shared = shared;
        self
    }

    pub fn with_command_hist_shared(mut self, shared: bool) -> StorageRoot {
        self.command_hist_shared = shared;
        self
    }

    pub fn key(&self, name: &str) -> String {
        format!(
            "{name}|{}|{}|{}|{}|{}|{}",
            self.local
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            self.data
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            self.api_local,
            self.formatting_shared,
            self.config_shared,
            self.command_hist_shared
        )
    }

    pub fn local_dir(&self) -> Option<PathBuf> {
        self.local.clone()
    }

    pub fn data_root(&self) -> Option<PathBuf> {
        self.data.clone()
    }

    pub fn serve_token_path(&self) -> Option<PathBuf> {
        self.local.as_ref().map(|d| d.join("serve-token"))
    }

    pub fn config_path(&self) -> Option<PathBuf> {
        let base = if self.config_shared {
            &self.data
        } else {
            &self.local
        };
        base.as_ref().map(|d| d.join("config.yaml"))
    }

    pub fn dictionary_path(&self) -> Option<PathBuf> {
        self.local.as_ref().map(|d| d.join("dictionary.txt"))
    }

    pub fn history_path(&self) -> Option<PathBuf> {
        let base = if self.command_hist_shared {
            &self.data
        } else {
            &self.local
        };
        base.as_ref().map(|d| d.join("command_history"))
    }

    pub fn message_history_path(&self) -> Option<PathBuf> {
        self.local.as_ref().map(|d| d.join("message_history"))
    }

    pub fn api_path(&self) -> Option<PathBuf> {
        let base = if self.api_local {
            &self.local
        } else {
            &self.data
        };
        base.as_ref().map(|d| d.join("api.yaml"))
    }

    pub fn formatting_path(&self) -> Option<PathBuf> {
        let base = if self.formatting_shared {
            &self.data
        } else {
            &self.local
        };
        base.as_ref().map(|d| d.join("formatting.yaml"))
    }

    pub fn persona_dir(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("persona"))
    }

    pub fn lorebooks_dir(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("lorebooks"))
    }

    pub fn presets_dir(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("presets"))
    }

    pub fn sysprompt_path(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("system-prompt.jsonl"))
    }

    pub fn characters_dir(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("characters"))
    }

    pub fn chats_dir(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("chats"))
    }

    pub fn vector_memory_path(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("vector-memory.yaml"))
    }

    pub fn summarize_prompt_path(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("summarize-prompt.yaml"))
    }

    /// `embeddings.yaml`: the HTTP embedding endpoint settings used by
    /// lorebook semantic matching and vector memory (`/embedding`). Lives in
    /// the shared data root so
    /// `serve` / `connect` sync it with the other `system` files.
    pub fn embeddings_path(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|d| d.join("embeddings.yaml"))
    }
}

/// `global-variables.json` under the shared data root: ST-style global
/// variables (`extension_settings.variables.global`) persisted across chats.
pub fn global_variables_path_in(root: &StorageRoot) -> Option<PathBuf> {
    root.data_root().map(|d| d.join("global-variables.json"))
}

pub fn load_global_variables_in(root: &StorageRoot) -> Vec<(String, String)> {
    let Some(path) = global_variables_path_in(root) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text)
    else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = map
        .into_iter()
        .map(|(k, v)| {
            let s = match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            (k, s)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Serialized global-variable JSON (for writer-actor publishes too).
pub fn global_variables_json(vars: &[(String, String)]) -> String {
    let mut map = serde_json::Map::new();
    for (k, v) in vars {
        map.insert(k.clone(), serde_json::Value::String(v.clone()));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(map)).unwrap_or_else(|_| "{}".into())
        + "\n"
}

#[cfg(test)]
pub fn save_global_variables_in(root: &StorageRoot, vars: &[(String, String)]) -> Result<()> {
    let Some(path) = global_variables_path_in(root) else {
        return Ok(());
    };
    if vars.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = global_variables_json(vars);
    // Unique temp name: concurrent processes/prompts must not overwrite each
    // other's staging file before rename.
    let tmp = path.with_extension(format!("json.tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, text)?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// The process-level root read by the sync compatibility wrappers and the
/// binary entry point. Services/App carry their own clone for async paths.
pub fn storage_root() -> StorageRoot {
    StorageRoot::from_globals()
}

/// Set by `tarpi connect`: the folder that holds a copy of the server's data.
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
/// `tarpi connect --local-api`: `api.yaml` stays on this machine.
static API_LOCAL: AtomicBool = AtomicBool::new(false);

/// Where the shared data lives (characters, chats, personas, system prompts,
/// formatting, API connections): `~/.config/tarpi`, unless `tarpi connect` has
/// pointed it at its copy of a server's data (see `connect`).
fn data() -> Option<PathBuf> {
    DATA_DIR.get().cloned().or_else(dir)
}

/// `tarpi connect`: use `path` instead of `~/.config/tarpi` for the shared data.
/// Only the first call counts; call it before anything reads the data.
pub fn set_data_dir(path: PathBuf) {
    let _ = DATA_DIR.set(path);
}

/// `tarpi connect --local-api`: keep `api.yaml` in `~/.config/tarpi` instead of syncing it.
pub fn set_api_local(local: bool) {
    API_LOCAL.store(local, Ordering::Relaxed);
}

/// Set by `tarpi connect` when the server offers `formatting` in its
/// `sync: items:`: `formatting.yaml` comes from the shared copy.
static FORMATTING_SHARED: AtomicBool = AtomicBool::new(false);

/// `tarpi connect`, server offers `formatting`: use the shared copy's
/// `formatting.yaml`.
pub fn set_formatting_shared(shared: bool) {
    FORMATTING_SHARED.store(shared, Ordering::Relaxed);
}

/// Set by `tarpi connect` when the server offers `config` in its
/// `sync: items:`: `config.yaml` comes from the shared copy (this
/// machine's own file was already read to reach the server).
static CONFIG_SHARED: AtomicBool = AtomicBool::new(false);

/// `tarpi connect`, server offers `config`: use the shared copy's
/// `config.yaml`.
pub fn set_config_shared(shared: bool) {
    CONFIG_SHARED.store(shared, Ordering::Relaxed);
}

/// Set by `tarpi connect` when the server offers `command_hist` in its
/// `sync: items:`: `command_history` comes from the shared copy.
static COMMAND_HIST_SHARED: AtomicBool = AtomicBool::new(false);

/// `tarpi connect`, server offers `command_hist`: use the shared copy's
/// `command_history`.
pub fn set_command_hist_shared(shared: bool) {
    COMMAND_HIST_SHARED.store(shared, Ordering::Relaxed);
}

/// `~/.config/tarpi` itself, whatever `set_data_dir` says.
pub fn local_dir() -> Option<PathBuf> {
    storage_root().local_dir()
}

/// The folder the shared data is read from and written to (what `tarpi serve` serves).
pub fn data_root() -> Option<PathBuf> {
    storage_root().data_root()
}

/// `~/.config/tarpi/serve-token`: the secret `tarpi connect` must present to `tarpi serve`.
pub fn serve_token_path() -> Option<PathBuf> {
    storage_root().serve_token_path()
}

/// `~/.config/tarpi/config.yaml`, unless `tarpi connect` is sharing the
/// server's (its copy, when the server offers `config`).
pub fn config_path() -> Option<PathBuf> {
    storage_root().config_path()
}

/// `~/.config/tarpi/dictionary.txt`: extra words the spell checker accepts.
pub fn dictionary_path() -> Option<PathBuf> {
    storage_root().dictionary_path()
}

/// `~/.config/tarpi/formatting.yaml`: the context and instruct templates
/// (see `formatting`). This device's own, unless `tarpi connect` is sharing
/// the server's (its copy, when the server offers `formatting`).
pub fn formatting_path() -> Option<PathBuf> {
    storage_root().formatting_path()
}

/// `~/.config/tarpi/persona/`: one `<id>.yaml` per persona, plus `active` (see `persona`).
pub fn persona_dir() -> Option<PathBuf> {
    storage_root().persona_dir()
}

/// `~/.config/tarpi/lorebooks/`: one `<id>.json` per standalone lorebook (see `lorestore`).
pub fn lorebooks_dir() -> Option<PathBuf> {
    storage_root().lorebooks_dir()
}

/// `~/.config/tarpi/presets/`: one `<id>.json` per RP preset, plus `active`
/// (see `preset`). The data folder, so `tarpi serve`/`connect` can share the
/// preset files themselves (the `active` pointer is never shared).
pub fn presets_dir() -> Option<PathBuf> {
    storage_root().presets_dir()
}

/// `~/.config/tarpi/system-prompt.jsonl`: the system prompts, one JSON object per line (see `sysprompt`).
pub fn sysprompt_path() -> Option<PathBuf> {
    storage_root().sysprompt_path()
}

/// `~/.config/tarpi/characters/`: the character cards, `.png` (card embedded) or `.json` (see `charstore`).
pub fn characters_dir() -> Option<PathBuf> {
    storage_root().characters_dir()
}

/// `~/.config/tarpi/chats/`: one folder per character, one `.jsonl` per chat (see `chatstore`).
pub fn chats_dir() -> Option<PathBuf> {
    storage_root().chats_dir()
}

pub fn load_in(root: &StorageRoot) -> Result<FileConfig> {
    let Some(yaml) = root.config_path() else {
        return Ok(FileConfig::default());
    };
    let legacy_path = root.local_dir().map(|d| d.join("config.toml"));
    let mut source_path = yaml.clone();
    let mut cfg = if yaml.exists() {
        let text = std::fs::read_to_string(&yaml)
            .with_context(|| format!("reading {}", yaml.display()))?;
        // An empty (or all-comment) file parses as "nothing set".
        if text.trim().is_empty()
            || text
                .lines()
                .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        {
            FileConfig::default()
        } else {
            let cfg: FileConfig = serde_yaml::from_str(&text)
                .with_context(|| format!("parsing {}", yaml.display()))?;
            bail_unknown_options(&text, &yaml)?;
            cfg
        }
    } else if let Some(toml_path) = legacy_path.filter(|p| p.exists()) {
        source_path = toml_path.clone();
        let text = std::fs::read_to_string(&toml_path)
            .with_context(|| format!("reading {}", toml_path.display()))?;
        let value: toml::Value =
            toml::from_str(&text).with_context(|| format!("parsing {}", toml_path.display()))?;
        if let Ok(yaml_text) = serde_yaml::to_string(&value) {
            bail_unknown_options(&yaml_text, &toml_path)?;
        }
        value
            .try_into()
            .with_context(|| format!("parsing {}", toml_path.display()))?
    } else {
        // First run: leave a documented config behind. Failing to write it
        // (read-only home, ...) is not a problem.
        if let Some(parent) = yaml.parent() {
            let _ = std::fs::create_dir_all(parent);
            let _ = std::fs::write(&yaml, TEMPLATE);
        }
        FileConfig::default()
    };

    // `tarpi connect` can read config.yaml from a server's shared copy. The
    // local `sync:` provider definitions (server address, git remote/auth,
    // default provider) belong to this machine and must survive that pull.
    if root.config_shared {
        let local_yaml = root
            .local_dir()
            .map(|d| d.join("config.yaml"))
            .filter(|p| p != &yaml && p.exists());
        let local_toml = root
            .local_dir()
            .map(|d| d.join("config.toml"))
            .filter(|p| p.exists());
        if let Some(local_yaml) = local_yaml {
            let text = std::fs::read_to_string(&local_yaml)
                .with_context(|| format!("reading {}", local_yaml.display()))?;
            if !text.trim().is_empty()
                && !text
                    .lines()
                    .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
            {
                let local: FileConfig = serde_yaml::from_str(&text)
                    .with_context(|| format!("parsing {}", local_yaml.display()))?;
                bail_unknown_options(&text, &local_yaml)?;
                if local.sync.is_some() {
                    cfg.sync = local.sync;
                }
            }
        } else if let Some(local_toml) = local_toml {
            let text = std::fs::read_to_string(&local_toml)
                .with_context(|| format!("reading {}", local_toml.display()))?;
            if !text.trim().is_empty() {
                let value: toml::Value = toml::from_str(&text)
                    .with_context(|| format!("parsing {}", local_toml.display()))?;
                if let Ok(yaml_text) = serde_yaml::to_string(&value) {
                    bail_unknown_options(&yaml_text, &local_toml)?;
                }
                let local: FileConfig = value
                    .try_into()
                    .with_context(|| format!("parsing {}", local_toml.display()))?;
                if local.sync.is_some() {
                    cfg.sync = local.sync;
                }
            }
        }
    }

    validate(&cfg, &source_path)?;
    Ok(cfg)
}

pub fn load() -> Result<FileConfig> {
    load_in(&storage_root())
}

/// The checks `load` makes on a parsed config (`yaml` is only named in the errors).
fn validate(cfg: &FileConfig, yaml: &std::path::Path) -> Result<()> {
    if let Some(v) = cfg.chars_per_token {
        if !v.is_finite() || v <= 0.0 {
            bail!(
                "{}: chars_per_token must be a positive number, got {v}",
                yaml.display()
            );
        }
    }
    let tools = cfg.tools();
    if tools.max_rounds == 0 || tools.max_rounds > 16 {
        bail!(
            "{}: tools.max_rounds must be between 1 and 16, got {}",
            yaml.display(),
            tools.max_rounds
        );
    }
    if tools.max_result_chars < 256 || tools.max_result_chars > 100_000 {
        bail!(
            "{}: tools.max_result_chars must be between 256 and 100000, got {}",
            yaml.display(),
            tools.max_result_chars
        );
    }
    let keys = cfg.vim().keys();
    if cfg.vim().enabled && (keys.len() < 2 || keys.iter().any(|c| c.is_whitespace())) {
        bail!(
            "{}: editor.vim.normal_mode_keys must be two or more characters without spaces \
             (for example qq or jk), got '{}'",
            yaml.display(),
            cfg.vim().normal_mode_keys
        );
    }
    if cfg.msg_separator().enabled && cfg.msg_separator().glyph().is_none() {
        bail!(
            "{}: msg_seperator.char must be exactly one visible character \
             (for example \u{254C} or -), got '{}'",
            yaml.display(),
            cfg.msg_separator().ch
        );
    }
    let sync = cfg.sync();
    if let Some(items) = &sync.items {
        // The names the serving machine may list under `sync: items:`.
        if let Err(e) = crate::mirror::Scope::parse(items) {
            bail!("{}: sync: {}", yaml.display(), e);
        }
    }
    if sync.use_provider != "server" && sync.use_provider != "git" {
        bail!(
            "{}: sync.use: expected `server` or `git`, got `{}`",
            yaml.display(),
            sync.use_provider
        );
    }
    let git_block = cfg.sync.as_ref().and_then(|s| s.git.as_ref()).is_some();
    if git_block || sync.git.is_configured() {
        let g = &sync.git;
        if !g.is_configured() {
            bail!("{}: sync.git.remote is required", yaml.display());
        }
        if let Some(remote) = &g.remote {
            let r = remote.trim();
            if r.is_empty() || r.chars().any(char::is_control) || r.starts_with('-') {
                bail!(
                    "{}: sync.git.remote: expected a Git URL or path without control characters",
                    yaml.display()
                );
            }
            if let Some((scheme, rest)) = r.split_once("://") {
                let authority = rest.split('/').next().unwrap_or("");
                if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
                    && authority.contains('@')
                {
                    bail!(
                        "{}: sync.git.remote must not embed credentials in an http(s) URL; use auth/token_env or a credential helper",
                        yaml.display()
                    );
                }
            }
        }
        if !valid_git_branch(&g.branch) {
            bail!(
                "{}: sync.git.branch: invalid branch name `{}`",
                yaml.display(),
                g.branch
            );
        }
        if let Some(path) = &g.path {
            if !valid_git_path(path) {
                bail!(
                    "{}: sync.git.path: invalid repository path `{}`",
                    yaml.display(),
                    path
                );
            }
        }
        if let Some(items) = &g.items {
            if let Err(e) = crate::mirror::Scope::parse(items) {
                bail!("{}: sync.git.items: {}", yaml.display(), e);
            }
        }
        if !matches!(g.auth.as_str(), "auto" | "ssh" | "token" | "helper") {
            bail!(
                "{}: sync.git.auth: expected auto, ssh, token or helper, got `{}`",
                yaml.display(),
                g.auth
            );
        }
        if let Some(remote) = &g.remote {
            if let Err(e) = validate_git_remote_auth(remote.trim(), &g.auth) {
                bail!("{}: {e}", yaml.display());
            }
        }
        if let Some(env) = &g.token_env {
            if env.trim().is_empty() || env.chars().any(char::is_whitespace) {
                bail!(
                    "{}: sync.git.token_env: invalid environment variable name",
                    yaml.display()
                );
            }
        }
    }
    if sync.use_provider == "git" && !sync.git.is_configured() {
        bail!(
            "{}: sync.use: `git` requires sync.git.remote to be set",
            yaml.display()
        );
    }
    if cfg.vim().enabled && cfg.vim().leader_char().is_none() {
        bail!(
            "{}: editor.vim.leader must be a single character that is not a letter or digit \
             (for example , or \\), or the word space, got '{}'",
            yaml.display(),
            cfg.vim().leader
        );
    }
    if let Err(e) = crate::keybinds::Keybinds::from_config(cfg.keybinds.as_ref()) {
        bail!("{}: {}", yaml.display(), e);
    }
    Ok(())
}

pub(crate) fn valid_git_branch(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && t == s
        && !t.starts_with('-')
        && !t.starts_with('/')
        && !t.ends_with('/')
        && !t.ends_with('.')
        && !t.contains("..")
        && !t.contains("@{")
        && !t.contains("//")
        && !t
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
        && t.split('/').all(|c| {
            !c.is_empty() && !c.starts_with('.') && !c.ends_with('.') && !c.ends_with(".lock")
        })
}

fn valid_git_path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 400
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains(['\\', '\0'])
        && !s.chars().any(char::is_control)
        && s.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitRemoteKind {
    Http,
    Ssh,
    Git,
    File,
    Local,
    Other,
}

impl GitRemoteKind {
    fn label(self) -> &'static str {
        match self {
            GitRemoteKind::Http => "HTTP(S)",
            GitRemoteKind::Ssh => "SSH",
            GitRemoteKind::Git => "git://",
            GitRemoteKind::File => "file://",
            GitRemoteKind::Local => "local path",
            GitRemoteKind::Other => "non-HTTP(S)",
        }
    }
}

/// Classify a Git remote URL the way Git transports do: scheme URLs,
/// scp-like `[user@]host:path`, or a local path.
fn git_remote_kind(remote: &str) -> GitRemoteKind {
    let r = remote.trim();
    if let Some((scheme, _rest)) = r.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => GitRemoteKind::Http,
            "ssh" | "git+ssh" | "ssh+git" => GitRemoteKind::Ssh,
            "git" => GitRemoteKind::Git,
            "file" => GitRemoteKind::File,
            _ => GitRemoteKind::Other,
        };
    }
    if r.starts_with('/')
        || r.starts_with("./")
        || r.starts_with("../")
        || r.starts_with('\\')
        || r.starts_with(".\\")
        || r.starts_with("..\\")
    {
        return GitRemoteKind::Local;
    }
    let Some(colon) = r.find(':') else {
        return GitRemoteKind::Local;
    };
    let before = &r[..colon];
    let after = &r[colon + 1..];
    // Windows drive paths (`C:\repo`, `C:/repo`) are local, not scp-like.
    let dos_drive = before.len() == 1
        && before.as_bytes()[0].is_ascii_alphabetic()
        && (after.starts_with('\\') || after.starts_with('/'));
    let slash_before_colon = r.find('/').is_some_and(|slash| slash < colon);
    // `ext::command` is a Git remote-helper address, not scp-like.
    let helper_syntax = after.starts_with(':');
    if !before.is_empty() && !dos_drive && !slash_before_colon && !helper_syntax {
        return GitRemoteKind::Ssh;
    }
    GitRemoteKind::Local
}

/// Check that the configured authentication mode matches the remote
/// transport. `auto` works with anything; `token` and `helper` are HTTP(S)
/// only; `ssh` requires an SSH remote.
pub(crate) fn validate_git_remote_auth(remote: &str, auth: &str) -> Result<()> {
    let kind = git_remote_kind(remote);
    match auth {
        "auto" => Ok(()),
        "token" | "helper" => {
            if kind == GitRemoteKind::Http {
                Ok(())
            } else {
                bail!(
                    "sync.git.auth: `{auth}` requires an http(s) remote URL, got {} remote `{remote}`",
                    kind.label()
                )
            }
        }
        "ssh" => {
            if kind == GitRemoteKind::Ssh {
                Ok(())
            } else {
                bail!(
                    "sync.git.auth: `ssh` requires an SSH remote (user@host:path or ssh://...), got {} remote `{remote}`",
                    kind.label()
                )
            }
        }
        _ => Ok(()),
    }
}

/// Lightweight live status for the `/config` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextStatus {
    Valid,
    /// `summary` fits the header; `detail` names the key and both actions and
    /// explains what each does.
    KeybindConflict {
        summary: String,
        detail: String,
    },
    /// Any other problem (unknown option, bad value, YAML syntax):
    /// `summary` is the first line of the error, trimmed for the header;
    /// `detail` is the full message.
    Invalid {
        summary: String,
        detail: String,
    },
}

/// Classify the current `config.yaml` text for the live `/config` indicator.
pub fn check_text(text: &str) -> TextStatus {
    match parse_text(text) {
        Ok(_) => TextStatus::Valid,
        Err(e) => {
            let full = format!("{:#}", e);
            if full.contains(crate::keybinds::CONFLICT_PREFIX) {
                let detail = full
                    .strip_prefix("config.yaml: ")
                    .unwrap_or(&full)
                    .to_string();
                let summary = detail.split(". ").next().unwrap_or(&detail).to_string();
                TextStatus::KeybindConflict { summary, detail }
            } else {
                let detail = full
                    .strip_prefix("config.yaml: ")
                    .unwrap_or(&full)
                    .to_string();
                let first = detail.lines().next().unwrap_or(&detail);
                let summary = if first.chars().count() > 90 {
                    let mut s: String = first.chars().take(89).collect();
                    s.push('\u{2026}');
                    s
                } else {
                    first.to_string()
                };
                TextStatus::Invalid { summary, detail }
            }
        }
    }
}

/// The options in `text` that tarpi does not know, as dotted paths with a
/// "did you mean …?" hint where one is close (`editor.vim.enable`), in file
/// order. Sections whose values are not mappings and the `keybinds:` subtree
/// (its keys are action names, checked by the keybind validation) are not
/// descended into. Refused both by `/config` saves and by startup loading
/// (see `bail_unknown_options`).
pub fn unknown_config_keys(text: &str) -> Vec<String> {
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    fn walk(value: &serde_yaml::Value, path: &str, out: &mut Vec<String>) {
        let known: &[&str] = match path {
            "" => &[
                "chars_per_token",
                "command_menu",
                "tools",
                "sync",
                "mouse",
                "editor",
                "msg_seperator",
                "msg_separator",
                "keybinds",
            ],
            "sync" => &[
                "use",
                "server",
                "git",
                "serve_url",
                "serve_trust_all",
                "encrypted",
                "clean_api_keys",
                "items",
                "only",
            ],
            "sync.server" => &[
                "serve_url",
                "serve_trust_all",
                "encrypted",
                "clean_api_keys",
                "items",
                "only",
            ],
            "sync.git" => &[
                "remote",
                "branch",
                "path",
                "items",
                "auth",
                "token_env",
                "clean_api_keys",
                "interval_secs",
            ],
            "mouse" => &["open_keyboard_on_tap", "tap_to_move_cursor"],
            "editor" => &[
                "autopair",
                "spellcheck",
                "relative_line_numbers",
                "wrap",
                "scroll_off",
                "side_scroll_off",
                "vim",
            ],
            "editor.vim" => &["enabled", "normal_mode_keys", "leader"],
            "msg_seperator" | "msg_separator" => &["enabled", "char"],
            "tools" => &["enabled", "max_rounds", "hide", "max_result_chars"],
            // `keybinds:` (action names are checked elsewhere) and leaves.
            _ => return,
        };
        let Some(map) = value.as_mapping() else {
            return;
        };
        for (k, v) in map {
            let Some(key) = k.as_str() else {
                continue;
            };
            let p = if path.is_empty() {
                key.to_string()
            } else {
                format!("{path}.{key}")
            };
            if known.contains(&key) {
                walk(v, &p, out);
            } else {
                let hint = crate::keybinds::closest_name(key, known)
                    .map(|s| format!(" (did you mean `{s}`?)"))
                    .unwrap_or_default();
                out.push(format!("`{p}`{hint}"));
            }
        }
    }
    walk(&value, "", &mut out);
    out
}

/// Refuse `text` (read from `path`) when it holds unknown options, naming
/// them all. Used by `/config` saves and by startup loading alike.
fn bail_unknown_options(text: &str, path: &std::path::Path) -> Result<()> {
    let unknown = unknown_config_keys(text);
    if !unknown.is_empty() {
        bail!(
            "{}: unknown option(s): {}",
            path.display(),
            unknown.join(", ")
        );
    }
    Ok(())
}

/// `/config`: check `text` the way `load` checks the file, without writing
/// anything. The error says what is wrong (YAML mistake, unknown option,
/// bad value).
pub fn parse_text(text: &str) -> Result<FileConfig> {
    let name = std::path::Path::new("config.yaml");
    let cfg = if text.trim().is_empty()
        || text
            .lines()
            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        FileConfig::default()
    } else {
        serde_yaml::from_str(text).with_context(|| format!("parsing {}", name.display()))?
    };
    // Unknown options are refused here (the `/config` save path): a typo'd
    // or moved key must not silently do nothing.
    bail_unknown_options(text, name)?;
    validate(&cfg, name)?;
    Ok(cfg)
}

/// Async facade over `read_text`, through the file's writer actor.
pub async fn read_text_async(services: &crate::services::Services) -> String {
    let Some(path) = services.root().config_path() else {
        return TEMPLATE.to_string();
    };
    match services.writer_for(&path).read().await {
        Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        _ => TEMPLATE.to_string(),
    }
}

/// Async facade over `write_text`, through the file's writer actor.
pub async fn write_text_async(services: &crate::services::Services, text: &str) -> Result<()> {
    let path = services.root().config_path().context("no config folder")?;
    let writer = services.writer_for(&path);
    crate::services::flush_outcome(
        writer
            .write_bytes_and_flush(text.as_bytes().to_vec(), std::time::Duration::from_secs(2))
            .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_memory_settings_round_trip_and_default_to_off() {
        assert_eq!(parse_vector_memory(""), VectorMemoryConfig::default());
        assert!(!VectorMemoryConfig::default().enabled);
        let cfg = VectorMemoryConfig {
            enabled: true,
            results: 5,
            role: "user".into(),
            template: "MEMORY START\n\n{{result}}\n\nMEMORY END \"quoted\"".into(),
            ..Default::default()
        };
        assert_eq!(parse_vector_memory(&cfg.to_yaml()), cfg);
        // A missing key keeps its default.
        assert_eq!(parse_vector_memory("enabled: true\n").results, 3);
    }

    #[test]
    fn summarize_prompt_defaults_to_the_built_in_one_and_round_trips() {
        // No file at all: the prompt that used to be hard-coded.
        assert_eq!(
            parse_summarize_prompt("").prompt,
            crate::summary::DEFAULT_PROMPT
        );
        assert_eq!(
            parse_summarize_prompt("# only a comment\n").effective(),
            crate::summary::DEFAULT_PROMPT
        );
        // A blank saved prompt is the default too; a missing key keeps it.
        assert_eq!(
            parse_summarize_prompt("prompt: \"\"\n").effective(),
            crate::summary::DEFAULT_PROMPT
        );
        assert_eq!(
            parse_summarize_prompt("other: 1\n").prompt,
            crate::summary::DEFAULT_PROMPT
        );

        let cfg = SummarizePromptConfig {
            prompt: "For {{user}}:\nbe {{char}}-like, \"exactly\" as written.".into(),
        };
        assert_eq!(parse_summarize_prompt(&cfg.to_yaml()), cfg);
        assert_eq!(
            parse_summarize_prompt(&cfg.to_yaml()).effective(),
            cfg.prompt
        );
    }

    #[test]
    fn the_template_is_valid_and_holds_the_defaults() {
        let cfg = parse_text(TEMPLATE).unwrap();
        let sep = cfg.msg_separator();
        assert!(sep.enabled);
        assert_eq!(sep.ch, "\u{254C}");
        assert_eq!(sep.glyph(), Some('\u{254C}'));
        // Same as leaving the section out.
        assert_eq!(MsgSeparatorConfig::default().ch, sep.ch);
    }

    #[test]
    fn vim_lives_under_editor_and_the_old_top_level_key_is_ignored() {
        // `editor.vim:` with every key set.
        let cfg = parse_text(
            "editor:\n  vim:\n    enabled: false\n    normal_mode_keys: jk\n    leader: ','\n",
        )
        .unwrap();
        let v = cfg.vim();
        assert!(!v.enabled);
        assert_eq!(v.normal_mode_keys, "jk");
        assert_eq!(v.leader, ",");

        // `editor.wrap` defaults on, `editor.relative_line_numbers` off,
        // `editor.scroll_off` defaults to 0.
        let e = parse_text("").unwrap().editor();
        assert!(e.wrap);
        assert!(!e.relative_line_numbers);
        assert_eq!(e.scroll_off, 0);
        assert_eq!(e.side_scroll_off, 0);
        let e = parse_text(
            "editor:\n  wrap: false\n  relative_line_numbers: true\n  scroll_off: 3\n  side_scroll_off: 5\n",
        )
        .unwrap()
        .editor();
        assert!(!e.wrap);
        assert!(e.relative_line_numbers);
        assert_eq!(e.scroll_off, 3);
        assert_eq!(e.side_scroll_off, 5);

        // `editor.autopair` defaults on, `editor.spellcheck` off.
        let e = parse_text("").unwrap().editor();
        assert!(e.autopair);
        assert!(!e.spellcheck);
        let e = parse_text("editor:\n  autopair: false\n  spellcheck: true\n")
            .unwrap()
            .editor();
        assert!(!e.autopair);
        assert!(e.spellcheck);
        // No backwards compatibility: top-level keys are unknown options
        // and `/config` refuses them (startup loading still ignores them).
        let err = parse_text("autopair: false\nspellcheck: true\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown option"), "{err}");
        assert!(
            err.contains("`autopair`") && err.contains("`spellcheck`"),
            "{err}"
        );

        // The template carries the same nesting (with the defaults).
        let v = parse_text(TEMPLATE).unwrap().vim();
        assert!(v.enabled);
        assert_eq!(v.normal_mode_keys, "qq");
        assert_eq!(v.leader, "space");

        // No backwards compatibility: a top-level `vim:` is an unknown
        // option and `/config` refuses it.
        let err = parse_text("vim:\n  enabled: false\n  normal_mode_keys: jk\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown option"), "{err}");
        assert!(err.contains("`vim`"), "{err}");
    }

    #[test]
    fn unknown_options_are_named_with_suggestions_and_refused() {
        // The template knows only known options.
        assert!(unknown_config_keys(TEMPLATE).is_empty());
        assert!(unknown_config_keys("").is_empty());
        assert!(unknown_config_keys("# only a comment\n").is_empty());

        // Unknown at every level, with dotted paths and did-you-mean hints.
        let text = "bogus: 1\neditor:\n  vim:\n    enable: false\n  wrapp: true\nsync:\n  git:\n    public: true\n    remot: x\n";
        let unknown = unknown_config_keys(text);
        assert_eq!(unknown.len(), 5, "{unknown:?}");
        assert!(
            unknown.iter().any(|u| u.starts_with("`bogus`")),
            "{unknown:?}"
        );
        assert!(
            unknown
                .iter()
                .any(|u| u == "`editor.vim.enable` (did you mean `enabled`?)"),
            "{unknown:?}"
        );
        assert_eq!(unknown[3], "`sync.git.public`", "{unknown:?}");
        assert!(
            unknown
                .iter()
                .any(|u| u == "`sync.git.remot` (did you mean `remote`?)"),
            "{unknown:?}"
        );
        // parse_text (the /config save path) refuses them all.
        let err = parse_text(text).unwrap_err().to_string();
        assert!(err.contains("unknown option(s):"), "{err}");
        assert!(err.contains("`editor.vim.enable`"), "{err}");

        // The live header classifies it with a one-line summary.
        let TextStatus::Invalid { summary, detail } = check_text(text) else {
            panic!("unknown options should be Invalid");
        };
        assert!(summary.contains("unknown option"), "{summary}");
        assert!(detail.contains("`bogus`"), "{detail}");

        // Known keys in every section (legacy spellings included) pass.
        let ok = "command_menu: false\nmouse:\n  tap_to_move_cursor: false\neditor:\n  autopair: false\n  scroll_off: 2\nmsg_separator:\n  char: \"-\"\nsync:\n  use: git\n  server:\n    serve_url: x:1\n  git:\n    remote: r.git\n    interval_secs: 30\nkeybinds:\n  send: enter\n";
        assert!(
            unknown_config_keys(ok).is_empty(),
            "{:?}",
            unknown_config_keys(ok)
        );
        assert!(parse_text(ok).is_ok(), "{:?}", parse_text(ok).unwrap_err());

        // merged: chars_per_token_must_be_positive

        for bad in ["0", "-1", ".inf", ".nan"] {
            let err = parse_text(&format!("chars_per_token: {bad}\n"))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("chars_per_token must be a positive number"),
                "{bad}: {err}"
            );
        }
        assert!(parse_text("chars_per_token: 4.5\n").is_ok());
    }

    #[test]
    fn startup_loading_refuses_unknown_nested_options() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-load-unknown-test-{}", uuid::Uuid::new_v4()));
        let root = StorageRoot::for_root(dir.clone());
        std::fs::create_dir_all(root.config_path().unwrap().parent().unwrap()).unwrap();

        // Nested typos in editor:/sync. are refused at load, named in full.
        std::fs::write(
            root.config_path().unwrap(),
            "editor:\n  vim:\n    enable: false\nsync:\n  server:\n    serve_urll: x:1\n  git:\n    remot: r.git\n",
        )
        .unwrap();
        let err = load_in(&root).unwrap_err().to_string();
        assert!(err.contains("unknown option(s):"), "{err}");
        assert!(err.contains("`editor.vim.enable`"), "{err}");
        assert!(err.contains("`sync.server.serve_urll`"), "{err}");
        assert!(err.contains("`sync.git.remot`"), "{err}");

        // A fully-known nested config loads.
        std::fs::write(
            root.config_path().unwrap(),
            "editor:\n  spellcheck: true\n  vim:\n    enabled: false\nsync:\n  server:\n    serve_url: x:1\n  git:\n    remote: r.git\n",
        )
        .unwrap();
        let cfg = load_in(&root).unwrap();
        assert!(cfg.editor().spellcheck);
        assert!(!cfg.vim().enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keybinds_section_overrides_defaults_and_template_matches_them() {
        // The template carries exactly the built-in defaults.
        assert_eq!(
            parse_text(TEMPLATE).unwrap().keybinds(),
            crate::keybinds::Keybinds::default()
        );
        // An empty section is the same as leaving it out.
        assert_eq!(
            parse_text("keybinds:\n").unwrap().keybinds(),
            crate::keybinds::Keybinds::default()
        );
        // A partial section changes only what it names.
        let cfg = parse_text("keybinds:\n  send: ctrl+enter\n  edit_last: [alt+p, f6]\n").unwrap();
        let kb = cfg.keybinds();
        assert_eq!(kb.compact(crate::keybinds::Action::Send), "Ctrl+Enter");
        assert_eq!(kb.compact(crate::keybinds::Action::EditLast), "Alt+P/F6");
        assert_eq!(kb.compact(crate::keybinds::Action::Regenerate), "Ctrl+R");
        // Invalid action or key is rejected with a clear error.
        let err = parse_text("keybinds:\n  sendd: ctrl+enter\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown keybind `sendd`"), "{err}");
        assert!(err.contains("did you mean `send`?"), "{err}");
        let err = parse_text("keybinds:\n  send: ctrl+\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("keybinds.send"), "{err}");
        assert!(err.contains("empty part around `+`"), "{err}");
        // Keybind conflicts are invalid and classified for the /config header.
        let conflict = "keybinds:\n  stop: ctrl+c\n";
        let err = parse_text(conflict).unwrap_err().to_string();
        assert!(err.contains("keybind conflict"), "{err}");
        assert!(
            err.contains("quit_or_clear") && err.contains("stop"),
            "{err}"
        );
        let TextStatus::KeybindConflict { summary, detail } = check_text(conflict) else {
            panic!("conflict should be classified as KeybindConflict");
        };
        assert_eq!(
            summary,
            "keybind conflict: `Ctrl+C` -> `stop` / `quit_or_clear`"
        );
        assert!(detail.contains("quit_or_clear"), "{detail}");
        assert!(detail.contains("stop"), "{detail}");
        assert!(detail.contains("quit when it is empty"), "{detail}");
        assert!(detail.contains("stop generating"), "{detail}");
        assert!(matches!(
            check_text("keybinds: [nope\n"),
            TextStatus::Invalid { .. }
        ));
        assert_eq!(check_text(TEMPLATE), TextStatus::Valid);
        assert!(parse_text("keybinds:\n  quit_or_clear: none\n  stop: ctrl+c\n").is_ok());
    }

    #[test]
    fn sync_settings_have_defaults_and_the_template_matches_them() {
        let d = parse_text("command_menu: false\n").unwrap().sync();
        assert_eq!(
            d,
            SyncConfig {
                use_provider: "server".to_string(),
                serve_url: None,
                serve_trust_all: false,
                encrypted: true,
                clean_api_keys: true,
                items: None,
                git: GitSyncConfig::default(),
            }
        );
        assert_eq!(parse_text(TEMPLATE).unwrap().sync(), d);
        let cfg = parse_text(
            "sync:\n  serve_url: 10.0.0.2:9000\n  serve_trust_all: true\n  encrypted: false\n",
        )
        .unwrap();
        let s = cfg.sync();
        assert_eq!(s.serve_url.as_deref(), Some("10.0.0.2:9000"));
        assert!(s.serve_trust_all);
        assert!(!s.encrypted);
        // No list: the server offers what it always has.
        assert_eq!(s.items, None);
        assert_eq!(s.offer(), crate::mirror::Scope::LEGACY);
    }

    #[test]
    fn sync_items_are_the_serving_machines_choice() {
        // The map form, under `items:`.
        let cfg = parse_text(
            "sync:\n  serve_url: 10.0.0.2:9000\n  items: [chat, api, formatting, system, config, preset, command_hist]\n",
        )
        .unwrap();
        let s = cfg.sync();
        assert_eq!(s.offer(), crate::mirror::Scope::ALL);
        // The list form: the whole section is the items (for `tarpi serve`,
        // which needs no address of its own).
        let cfg = parse_text("sync: [chat, formatting]\n").unwrap();
        let s = cfg.sync();
        assert_eq!(
            s.items,
            Some(vec!["chat".to_string(), "formatting".to_string()])
        );
        assert_eq!(
            s.offer(),
            crate::mirror::Scope {
                chat: true,
                formatting: true,
                ..Default::default()
            }
        );
        assert_eq!(s.serve_url, None);
        // An empty list offers nothing; `only:` is read too.
        let cfg = parse_text("sync:\n  only: []\n").unwrap();
        assert_eq!(cfg.sync().offer(), crate::mirror::Scope::default());
        // A typo is refused at load, not silently ignored.
        let err = parse_text("sync:\n  items: [chats]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown sync item 'chats'"), "{}", err);
        assert!(
            err.contains("valid: chat, api, formatting, system, config, preset, command_hist"),
            "{}",
            err
        );
        // `command_hist` is its own opt-in item.
        let cfg = parse_text("sync: [command_hist]\n").unwrap();
        let offer = cfg.sync().offer();
        assert_eq!(offer.names(), ["command_hist"]);
        assert!(offer.includes("command_history"));
        assert!(!crate::mirror::Scope::LEGACY.includes("command_history"));
    }

    #[test]
    fn the_separator_defaults_when_missing_or_partly_given() {
        let cfg = parse_text("command_menu: false\n").unwrap();
        assert!(cfg.msg_separator().enabled);
        assert_eq!(cfg.msg_separator().glyph(), Some('\u{254C}'));
        let cfg = parse_text("msg_seperator:\n  enabled: false\n").unwrap();
        assert!(!cfg.msg_separator().enabled);
        assert_eq!(cfg.msg_separator().glyph(), Some('\u{254C}'));
        let cfg = parse_text("msg_seperator:\n  char: \"-\"\n").unwrap();
        assert!(cfg.msg_separator().enabled);
        assert_eq!(cfg.msg_separator().glyph(), Some('-'));

        // merged: the_correct_spelling_is_read_too

        let cfg = parse_text("msg_separator:\n  char: \"=\"\n").unwrap();
        assert_eq!(cfg.msg_separator().glyph(), Some('='));

        // merged: the_separator_char_must_be_one_visible_character

        for bad in ["", "ab", "\\u0007", "\\u200b"] {
            let text = format!("msg_seperator:\n  char: \"{}\"\n", bad);
            let err = parse_text(&text).unwrap_err().to_string();
            assert!(err.contains("msg_seperator.char"), "{:?}: {}", bad, err);
        }
        // A wide character is one character.
        assert!(parse_text("msg_seperator:\n  char: \"\u{ff5c}\"\n").is_ok());
        // Not checked while the line is off.
        assert!(parse_text("msg_seperator:\n  enabled: false\n  char: \"ab\"\n").is_ok());
    }

    #[test]
    fn nested_sync_providers_use_selector_and_git_defaults() {
        let cfg = parse_text(
            "sync:\n  use: git\n  server:\n    serve_url: 10.0.0.2:9000\n    serve_trust_all: true\n    encrypted: false\n    items: [chat, system]\n  git:\n    remote: https://github.com/me/tarpi-data.git\n    branch: data\n    path: /tarpi/data/\n    items: [chat, api, formatting, system, config, preset]\n    auth: token\n    token_env: MY_TOKEN\n    interval_secs: 0\n",
        )
        .unwrap();
        let s = cfg.sync();
        assert_eq!(s.use_provider, "git");
        assert_eq!(s.serve_url.as_deref(), Some("10.0.0.2:9000"));
        assert!(s.serve_trust_all);
        assert!(!s.encrypted);
        assert_eq!(s.offer().names(), vec!["chat", "system"]);
        assert_eq!(
            s.git.remote.as_deref(),
            Some("https://github.com/me/tarpi-data.git")
        );
        assert_eq!(s.git.branch, "data");
        assert_eq!(s.git.path.as_deref(), Some("tarpi/data"));
        assert_eq!(s.git.auth, "token");
        assert_eq!(s.git.token_env.as_deref(), Some("MY_TOKEN"));
        assert!(s.git.clean_api_keys, "clean_api_keys defaults true for git");
        assert!(s.clean_api_keys, "clean_api_keys defaults true for server");
        assert_eq!(s.git.interval_secs, 0);
        assert!(
            s.git.effective_scope().api,
            "api is in the legacy items set"
        );
        // Separate options for server and git.
        let cfg = parse_text(
            "sync:\n  server:\n    serve_trust_all: true\n    clean_api_keys: false\n  git:\n    remote: git@github.com:me/x.git\n    clean_api_keys: false\n",
        )
        .unwrap();
        let s = cfg.sync();
        assert!(!s.clean_api_keys);
        assert!(!s.git.clean_api_keys);
        // Legacy flat key also maps to the server provider.
        let cfg = parse_text("sync:\n  serve_url: x:1\n  clean_api_keys: false\n").unwrap();
        assert!(!cfg.sync().clean_api_keys);
        assert!(cfg.sync().git.clean_api_keys);
        let cfg = parse_text("sync:\n  git:\n    remote: git@github.com:me/x.git\n").unwrap();
        assert_eq!(
            cfg.sync().git.effective_scope().names(),
            vec!["chat", "api", "system"]
        );
    }

    #[test]
    fn sync_validation_rejects_bad_provider_settings() {
        let err = parse_text("sync:\n  use: cloud\n").unwrap_err().to_string();
        assert!(err.contains("sync.use"), "{err}");
        let err = parse_text("sync:\n  use: git\n").unwrap_err().to_string();
        assert!(err.contains("requires sync.git.remote"), "{err}");
        let err = parse_text("sync:\n  git:\n    clean_api_keys: false\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.git.remote is required"), "{err}");
        let err = parse_text("sync:\n  git:\n    remote: x\n    branch: \"bad branch\"\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.git.branch"), "{err}");
        for bad in [".hidden", "foo.lock", "a/.b"] {
            let err = parse_text(&format!(
                "sync:\n  git:\n    remote: x\n    branch: \"{bad}\"\n"
            ))
            .unwrap_err()
            .to_string();
            assert!(err.contains("sync.git.branch"), "{bad}: {err}");
        }
        let err = parse_text("sync:\n  git:\n    remote: x\n    path: \"../escape\"\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.git.path"), "{err}");
        let err = parse_text("sync:\n  git:\n    remote: x\n    auth: magic\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.git.auth"), "{err}");
        let err = parse_text("sync:\n  git:\n    remote: https://user:token@example.com/r.git\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("must not embed credentials"), "{err}");
        let err = parse_text("sync:\n  git:\n    remote: x\n    token_env: \"  \"\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("token_env"), "{err}");
        let err = parse_text("sync:\n  git:\n    remote: x\n    items: [nope]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sync.git.items"), "{err}");
        let err = format!("{:#}", parse_text("sync:\n  mystery: {}\n").unwrap_err());
        assert!(err.contains("unknown key `mystery`"), "{err}");
        let err = format!(
            "{:#}",
            parse_text("sync:\n  serve_url: x\n  git:\n    remote: y\n").unwrap_err()
        );
        assert!(err.contains("cannot be mixed"), "{err}");
    }

    #[test]
    fn git_auth_must_match_remote_transport() {
        let parse_git = |remote: &str, auth: &str| {
            parse_text(&format!(
                "sync:\n  git:\n    remote: {remote}\n    auth: {auth}\n"
            ))
        };
        for (remote, auth) in [
            ("https://github.com/me/r.git", "token"),
            ("http://git.example/r.git", "token"),
            ("https://github.com/me/r.git", "helper"),
            ("git@github.com:me/r.git", "ssh"),
            ("ssh://git@github.com/me/r.git", "ssh"),
            ("git+ssh://git@github.com/me/r.git", "ssh"),
            ("https://github.com/me/r.git", "auto"),
            ("git@github.com:me/r.git", "auto"),
            ("file:///tmp/r.git", "auto"),
            ("/tmp/r.git", "auto"),
            ("git://github.com/me/r.git", "auto"),
        ] {
            parse_git(remote, auth)
                .unwrap_or_else(|e| panic!("{remote} with auth {auth} should be valid: {e}"));
        }
        for (remote, auth, needle) in [
            (
                "git@github.com:me/r.git",
                "token",
                "requires an http(s) remote",
            ),
            (
                "ssh://git@github.com/me/r.git",
                "token",
                "requires an http(s) remote",
            ),
            ("/tmp/r.git", "token", "requires an http(s) remote"),
            ("file:///tmp/r.git", "token", "requires an http(s) remote"),
            (
                "git@github.com:me/r.git",
                "helper",
                "requires an http(s) remote",
            ),
            (
                "https://github.com/me/r.git",
                "ssh",
                "requires an SSH remote",
            ),
            ("file:///tmp/r.git", "ssh", "requires an SSH remote"),
            ("/tmp/r.git", "ssh", "requires an SSH remote"),
            ("git://github.com/me/r.git", "ssh", "requires an SSH remote"),
        ] {
            let err = parse_git(remote, auth).unwrap_err().to_string();
            assert!(err.contains("sync.git.auth"), "{remote}/{auth}: {err}");
            assert!(err.contains(needle), "{remote}/{auth}: {err}");
        }
    }

    #[test]
    fn legacy_toml_and_shared_local_legacy_sync_are_honoured() {
        let base = std::env::temp_dir().join(format!(
            "tarpi-cfg-legacy-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("config.toml"), "chars_per_token = 4.5\n").unwrap();
        let root = StorageRoot::for_root(base.clone());
        let cfg = load_in(&root).unwrap();
        assert_eq!(cfg.chars_per_token, Some(4.5));

        let local = base.join("local");
        let data = base.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            local.join("config.toml"),
            "[sync]\nuse = \"git\"\n[sync.server]\nserve_url = \"local:1\"\n[sync.git]\nremote = \"local.git\"\n",
        )
        .unwrap();
        std::fs::write(
            data.join("config.yaml"),
            "chars_per_token: 4.5\nsync:\n  use: server\n  server:\n    serve_url: \"server:2\"\n  git:\n    remote: \"server.git\"\n",
        )
        .unwrap();
        let shared = StorageRoot {
            local: Some(local),
            data: Some(data),
            api_local: false,
            formatting_shared: false,
            config_shared: true,
            command_hist_shared: false,
        };
        let cfg = load_in(&shared).unwrap();
        let s = cfg.sync();
        assert_eq!(s.use_provider, "git");
        assert_eq!(s.serve_url.as_deref(), Some("local:1"));
        assert_eq!(s.git.remote.as_deref(), Some("local.git"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shared_config_keeps_local_sync_provider_block() {
        let base = std::env::temp_dir().join(format!(
            "tarpi-cfg-shared-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let local = base.join("local");
        let data = base.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("config.yaml"),
            "chars_per_token: 4.5\nsync:\n  use: server\n  git:\n    remote: shared-remote.git\n",
        )
        .unwrap();
        std::fs::write(
            local.join("config.yaml"),
            "chars_per_token: 3.2\nsync:\n  use: git\n  server:\n    serve_url: localhost:9999\n  git:\n    remote: local-remote.git\n",
        )
        .unwrap();
        let root = StorageRoot {
            local: Some(local),
            data: Some(data),
            api_local: false,
            formatting_shared: false,
            config_shared: true,
            command_hist_shared: false,
        };
        let cfg = load_in(&root).unwrap();
        assert_eq!(
            cfg.chars_per_token,
            Some(4.5),
            "shared settings come from shared copy"
        );
        let s = cfg.sync();
        assert_eq!(s.use_provider, "git", "local provider selector survives");
        assert_eq!(s.git.remote.as_deref(), Some("local-remote.git"));
        assert_eq!(s.serve_url.as_deref(), Some("localhost:9999"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn storage_root_builds_paths_and_isolates_cache_keys() {
        let root = StorageRoot::for_root(PathBuf::from("/tmp/a"));
        assert_eq!(root.persona_dir(), Some(PathBuf::from("/tmp/a/persona")));
        assert_eq!(root.api_path(), Some(PathBuf::from("/tmp/a/api.yaml")));
        assert_eq!(
            root.formatting_path(),
            Some(PathBuf::from("/tmp/a/formatting.yaml"))
        );
        assert_eq!(
            root.embeddings_path(),
            Some(PathBuf::from("/tmp/a/embeddings.yaml"))
        );
        let shared = root
            .clone()
            .with_api_local(true)
            .with_formatting_shared(true);
        assert_eq!(shared.api_path(), Some(PathBuf::from("/tmp/a/api.yaml")));
        assert_ne!(root.key("persona"), shared.key("persona"));
    }

    #[test]
    fn command_hist_path_follows_the_shared_flag() {
        let base =
            std::env::temp_dir().join(format!("tarpi-cfg-hist-{}", uuid::Uuid::new_v4().simple()));
        let local = base.join("local");
        let data = base.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let root = StorageRoot {
            local: Some(local.clone()),
            data: Some(data.clone()),
            api_local: false,
            formatting_shared: false,
            config_shared: false,
            command_hist_shared: false,
        };
        assert_eq!(
            root.history_path(),
            Some(local.join("command_history")),
            "default: history stays this device's own"
        );
        let shared = root.clone().with_command_hist_shared(true);
        assert_eq!(
            shared.history_path(),
            Some(data.join("command_history")),
            "command_hist: history reads/writes the shared copy"
        );
        assert_eq!(
            shared.message_history_path(),
            Some(local.join("message_history")),
            "the legacy per-device file stays local"
        );
        assert_ne!(root.key("history"), shared.key("history"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tools_section_defaults_parses_and_validates_max_rounds() {
        let cfg = parse_text("command_menu: false\n").unwrap();
        assert!(!cfg.tools().enabled, "tools are off by default");
        assert_eq!(cfg.tools().max_rounds, 4);
        assert!(!cfg.tools().hide);
        assert_eq!(cfg.tools().max_result_chars, 8000);
        let cfg = parse_text(
            "tools:\n  enabled: true\n  max_rounds: 2\n  hide: true\n  max_result_chars: 1200\n",
        )
        .unwrap();
        assert!(cfg.tools().enabled);
        assert_eq!(cfg.tools().max_rounds, 2);
        assert!(cfg.tools().hide);
        assert_eq!(cfg.tools().max_result_chars, 1200);
        assert!(parse_text("tools:\n  max_rounds: 0\n").is_err());
        assert!(parse_text("tools:\n  max_rounds: 99\n").is_err());
        assert!(parse_text("tools:\n  max_result_chars: 10\n").is_err());
        assert!(parse_text("tools:\n  max_result_chars: 999999\n").is_err());
        assert!(unknown_config_keys(
            "tools:\n  enabled: false\n  max_rounds: 3\n  hide: false\n  max_result_chars: 4000\n"
        )
        .is_empty());
    }
}
