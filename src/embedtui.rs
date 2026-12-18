//! `/embedding` (`/embed`): a full-screen manager for the HTTP embedding
//! endpoint, opened from inside a chat like `/api` and `/lore`.
//!
//! The window has two sections: **Lorebooks** (semantic lorebook matching) and
//! **Vector memory** (embedding-based recall for older chat messages) with its
//! own connection, or a tick to copy and lock onto the Lorebooks one.
//! Settings save straight to `~/.config/tarpi/embeddings.yaml`, and
//! keyword/word matching remains active whether embeddings are on, off, or
//! failing.

use crate::embeddings::{self, EmbeddingConfig, EmbeddingProbe};
use crate::fmttui::{draw_multi, multi_edit_key, multi_edit_mouse, EditEnd, MultiEdit};
use crate::input::{Input, Mode};
use crate::theme;
use crate::tui::{keep_row_visible, nav_selection};
use crate::ui::{
    arrows, centered, fit_cols as clip, is_hovered, modal_backdrop, render_status_line,
    screen_panel, Button, Component,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Lorebooks,
    Memory,
}

const SCOPES: [Scope; 2] = [Scope::Lorebooks, Scope::Memory];
const SCOPE_LABELS: [&str; 2] = ["1 Lorebooks", "2 Vector memory"];

/// One setting on the Lorebooks page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Enabled,
    Url,
    ApiKey,
    Model,
    Query,
    Prefixes,
    QueryPrefix,
    EntryPrefix,
    InputType,
    MinScore,
    Margin,
    Results,
    TimeoutMs,
    MemoryEnabled,
    MemoryUseLorebook,
    MemoryUrl,
    MemoryApiKey,
    MemoryModel,
    MemoryTimeoutMs,
}

const FIELDS: [Field; 13] = [
    Field::Enabled,
    Field::Url,
    Field::ApiKey,
    Field::Model,
    Field::Query,
    Field::Prefixes,
    Field::QueryPrefix,
    Field::EntryPrefix,
    Field::InputType,
    Field::MinScore,
    Field::Margin,
    Field::Results,
    Field::TimeoutMs,
];

const MEMORY_FIELDS: [Field; 6] = [
    Field::MemoryEnabled,
    Field::MemoryUseLorebook,
    Field::MemoryUrl,
    Field::MemoryApiKey,
    Field::MemoryModel,
    Field::MemoryTimeoutMs,
];

struct Tui {
    cfg: Input,
    scope: Scope,
    emb: EmbeddingConfig,
    /// Where to persist changes. `None` for unit tests: never touches the
    /// user's real settings file.
    save_root: Option<crate::config::StorageRoot>,
    sel: usize,
    scroll: usize,
    follow: bool,
    rows_rect: Rect,
    /// Clickable header tabs, filled in while drawing.
    tab_rects: [Rect; 2],
    edit: Option<(Box<MultiEdit>, Field)>,
    status: Option<(String, bool)>,
    /// Latest test request number and the one still waiting for a reply.
    test_req: u64,
    testing: Option<u64>,
    /// Set when `t` asks `EmbeddingScreen` to spawn a test request.
    pending_test: Option<(u64, EmbeddingConfig)>,
    /// Latest calibration report shown over the form until closed.
    calibration: Option<embeddings::EmbeddingTestResult>,
    hover: Option<Position>,
    quit: bool,
}

impl Tui {
    fn new(cfg: &Input, root: &crate::config::StorageRoot) -> Tui {
        Self::build(cfg, embeddings::load_config_in(root), Some(root.clone()))
    }

    #[cfg(test)]
    fn with_config(cfg: &Input, emb: EmbeddingConfig) -> Tui {
        Self::build(cfg, emb, None)
    }

    fn build(
        cfg: &Input,
        emb: EmbeddingConfig,
        save_root: Option<crate::config::StorageRoot>,
    ) -> Tui {
        let mut emb = emb;
        emb.sync_memory_connection();
        let mut t = Tui {
            cfg: Input::default(),
            scope: Scope::Lorebooks,
            emb,
            save_root,
            sel: 0,
            scroll: 0,
            follow: true,
            rows_rect: Rect::default(),
            tab_rects: [Rect::default(); 2],
            edit: None,
            status: None,
            test_req: 0,
            testing: None,
            pending_test: None,
            calibration: None,
            hover: None,
            quit: false,
        };
        t.cfg.copy_config(cfg);
        t
    }

    fn say(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = Some((msg.into(), is_error));
    }

    fn fields(&self) -> &'static [Field] {
        match self.scope {
            Scope::Lorebooks => &FIELDS,
            Scope::Memory => &MEMORY_FIELDS,
        }
    }

    fn field(&self) -> Option<Field> {
        self.fields().get(self.sel).copied()
    }

    fn set_scope(&mut self, scope: Scope) {
        if self.scope == scope {
            return;
        }
        self.cancel_test();
        self.scope = scope;
        self.sel = 0;
        self.scroll = 0;
        self.follow = true;
        self.status = None;
    }

    fn cancel_test(&mut self) {
        if self.testing.is_some() {
            self.test_req = self.test_req.wrapping_add(1);
            self.testing = None;
        }
        self.pending_test = None;
    }

    fn switch_scope(&mut self, delta: i64) {
        let i = SCOPES.iter().position(|s| *s == self.scope).unwrap_or(0) as i64;
        let n = SCOPES.len() as i64;
        let next = ((i + delta).rem_euclid(n)) as usize;
        self.set_scope(SCOPES[next]);
    }

    fn save(&mut self, mut next: EmbeddingConfig) -> Result<(), String> {
        next.sync_memory_connection();
        if next == self.emb {
            return Ok(());
        }
        if let Some(root) = &self.save_root {
            embeddings::save_config_in(root, &next).map_err(|e| format!("{:#}", e))?;
        }
        self.cancel_test();
        self.emb = next;
        Ok(())
    }

    fn set_status(&mut self, next: EmbeddingConfig) {
        match self.save(next) {
            Ok(()) => self.say("embedding settings saved", false),
            Err(e) => self.say(format!("could not save embeddings: {e}"), true),
        }
    }

    fn adjust(&mut self, dir: i64) {
        let Some(f) = self.field() else {
            return;
        };
        if field_locked(&self.emb, f)
            || matches!(
                f,
                Field::Url
                    | Field::ApiKey
                    | Field::Model
                    | Field::MemoryUrl
                    | Field::MemoryApiKey
                    | Field::MemoryModel
                    | Field::QueryPrefix
                    | Field::EntryPrefix
            )
        {
            return;
        }
        let next = stepped(f, &self.emb, dir);
        self.set_status(next);
    }

    fn begin_edit(&mut self) {
        let Some(f) = self.field() else {
            return;
        };
        if field_locked(&self.emb, f) {
            self.say("using the Lorebooks connection (locked)", false);
            return;
        }
        if matches!(
            f,
            Field::Enabled
                | Field::Query
                | Field::Prefixes
                | Field::InputType
                | Field::MemoryEnabled
                | Field::MemoryUseLorebook
        ) {
            self.adjust(1);
            return;
        }
        let text = match f {
            Field::Url => self.emb.url.clone(),
            Field::ApiKey => self.emb.api_key.clone(),
            Field::Model => self.emb.model.clone(),
            Field::MemoryUrl => self.emb.memory_url.clone(),
            Field::MemoryApiKey => self.emb.memory_api_key.clone(),
            Field::MemoryModel => self.emb.memory_model.clone(),
            Field::QueryPrefix => match self.emb.prefix_mode {
                embeddings::PrefixMode::Custom => self.emb.query_prefix.clone(),
                _ => embeddings::effective_prefixes(&self.emb).0,
            },
            Field::EntryPrefix => match self.emb.prefix_mode {
                embeddings::PrefixMode::Custom => self.emb.entry_prefix.clone(),
                _ => embeddings::effective_prefixes(&self.emb).1,
            },
            Field::MinScore => self.emb.min_score.to_string(),
            Field::Margin => self.emb.margin.to_string(),
            Field::Results => self.emb.results.to_string(),
            Field::TimeoutMs => self.emb.timeout_ms.to_string(),
            Field::MemoryTimeoutMs => self.emb.memory_timeout_ms.to_string(),
            Field::Enabled
            | Field::Query
            | Field::Prefixes
            | Field::InputType
            | Field::MemoryEnabled
            | Field::MemoryUseLorebook => return,
        };
        let mut m = MultiEdit::open(&self.cfg, text, true);
        m.hint = Some("Enter accept  Esc cancel");
        self.edit = Some((Box::new(m), f));
        self.status = None;
    }

    fn edit_key(&mut self, k: KeyEvent) {
        let Some((m, field)) = self.edit.take() else {
            return;
        };
        let mut m = *m;
        match multi_edit_key(&mut m, k) {
            EditEnd::Keep => {
                if numeric_field(field) {
                    clean_number_window(&mut m);
                }
                self.edit = Some((Box::new(m), field));
            }
            EditEnd::Cancel => {}
            EditEnd::Accept(text) => {
                let text = if numeric_field(field) {
                    keep_number(&text)
                } else {
                    text
                };
                match updated(field, &text, &self.emb) {
                    Ok(next) => {
                        let msg = match self.save(next) {
                            Ok(()) => ("embedding settings saved".to_string(), false),
                            Err(e) => (format!("could not save embeddings: {e}"), true),
                        };
                        self.status = Some(msg);
                    }
                    Err(e) => {
                        m.note = Some((e, true));
                        self.edit = Some((Box::new(m), field));
                    }
                }
            }
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.calibration.is_some() {
            if !ctrl && !alt && matches!(k.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q'))
            {
                self.calibration = None;
                return;
            }
            if !ctrl && !alt && k.code == KeyCode::Char('t') {
                self.calibration = None;
            } else {
                return;
            }
        }
        if self.edit.is_some() {
            self.edit_key(k);
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('t') && self.scope == Scope::Lorebooks {
            if self.emb.url.trim().is_empty() || self.emb.model.trim().is_empty() {
                self.say("test needs URL and model set", true);
                return;
            }
            self.test_req = self.test_req.wrapping_add(1);
            let req = self.test_req;
            self.testing = Some(req);
            self.status = None;
            self.pending_test = Some((req, self.emb.clone()));
            return;
        }
        if matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) && !ctrl && !alt {
            self.quit = true;
            return;
        }
        if k.code == KeyCode::Tab {
            self.switch_scope(1);
            return;
        }
        if k.code == KeyCode::BackTab {
            self.switch_scope(-1);
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('1') {
            self.set_scope(Scope::Lorebooks);
            return;
        }
        if !ctrl && !alt && k.code == KeyCode::Char('2') {
            self.set_scope(Scope::Memory);
            return;
        }
        self.status = None;
        let page = self.rows_rect.height.max(1) as usize;
        let count = self.fields().len();
        if nav_selection(&k, &mut self.sel, count, page, true) {
            self.follow = true;
            return;
        }
        match k.code {
            KeyCode::Enter => self.begin_edit(),
            KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt => self.adjust(-1),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') if !ctrl && !alt => {
                self.adjust(1)
            }
            _ => {}
        }
    }

    fn on_test(&mut self, req: u64, res: Result<embeddings::EmbeddingTestResult, String>) {
        if self.testing != Some(req) {
            return;
        }
        self.testing = None;
        match res {
            Ok(test) => {
                self.say(
                    format!(
                        "test ok: {} dimensions in {} ms",
                        test.dimensions, test.elapsed_ms
                    ),
                    false,
                );
                self.calibration = Some(test);
            }
            Err(e) => self.say(format!("test failed: {e}"), true),
        }
    }

    fn on_paste(&mut self, s: &str) {
        let Some((m, field)) = &mut self.edit else {
            return;
        };
        if m.input.mode == Mode::Command {
            return;
        }
        if numeric_field(*field) {
            m.input.paste_text(&keep_number(s.trim()));
            clean_number_window(m);
            return;
        }
        let one: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .map(|c| if c == '\n' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        m.input.paste_text(&one);
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if matches!(m.kind, MouseEventKind::Moved) {
            return;
        }
        if self.calibration.is_some() {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                self.calibration = None;
            }
            return;
        }
        if let Some((edit, _)) = &mut self.edit {
            multi_edit_mouse(edit, m);
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                self.follow = false;
                self.scroll += 3;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if self.tab_rects[0].contains(pos) {
                    self.set_scope(Scope::Lorebooks);
                    return;
                }
                if self.tab_rects[1].contains(pos) {
                    self.set_scope(Scope::Memory);
                    return;
                }
                if self.rows_rect.contains(pos) {
                    let r = self.scroll + (m.row - self.rows_rect.y) as usize;
                    if r < self.fields().len() {
                        let was = self.sel == r;
                        self.sel = r;
                        self.follow = true;
                        self.status = None;
                        if was {
                            self.begin_edit();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn header_status(&self) -> &'static str {
        match self.scope {
            Scope::Memory if !self.emb.memory_enabled => "word matching ",
            Scope::Memory if self.emb.memory_configured() => "embeddings on ",
            Scope::Memory => "setup incomplete ",
            Scope::Lorebooks if !self.emb.enabled => "keyword keys only ",
            Scope::Lorebooks if self.emb.ready() => "embeddings on ",
            Scope::Lorebooks => "setup incomplete ",
        }
    }

    fn help(&self) -> String {
        self.field()
            .map(|f| field_help(f).to_string())
            .unwrap_or_default()
    }
}

fn numeric_field(f: Field) -> bool {
    matches!(
        f,
        Field::MinScore
            | Field::Margin
            | Field::Results
            | Field::TimeoutMs
            | Field::MemoryTimeoutMs
    )
}

fn field_locked(emb: &EmbeddingConfig, f: Field) -> bool {
    emb.memory_use_lorebook
        && matches!(
            f,
            Field::MemoryUrl | Field::MemoryApiKey | Field::MemoryModel
        )
}

/// Drop everything but digits.
fn keep_number(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Clean a numeric edit window in place (cursor kept in range).
fn clean_number_window(m: &mut MultiEdit) {
    if m.input.mode == Mode::Command {
        return;
    }
    let clean = keep_number(&m.input.text);
    if clean != m.input.text {
        m.input.text = clean;
        m.input.cursor = m.input.cursor.min(m.input.len_chars());
    }
}

fn parse_number(text: &str, what: &str) -> Result<i64, String> {
    match text.trim().parse::<i64>() {
        Ok(n) if n >= 0 => Ok(n),
        _ => Err(format!("{what}: a whole number, 0 or more")),
    }
}

/// A text edit accepted by the form: validate it and return the new settings.
fn updated(f: Field, text: &str, cur: &EmbeddingConfig) -> Result<EmbeddingConfig, String> {
    let t = text.trim().to_string();
    let mut next = cur.clone();
    match f {
        Field::Url => next.url = t,
        Field::ApiKey => next.api_key = t,
        Field::Model => next.model = t,
        Field::MemoryUrl => next.memory_url = t,
        Field::MemoryApiKey => next.memory_api_key = t,
        Field::MemoryModel => next.memory_model = t,
        Field::MemoryTimeoutMs => {
            let n = parse_number(text, "memory timeout")?;
            if !(100..=120_000).contains(&n) {
                return Err("memory timeout: milliseconds from 100 to 120000".to_string());
            }
            next.memory_timeout_ms = n as u64;
        }
        Field::QueryPrefix => {
            next.query_prefix = text.to_string();
            next.prefix_mode = embeddings::PrefixMode::Custom;
        }
        Field::EntryPrefix => {
            next.entry_prefix = text.to_string();
            next.prefix_mode = embeddings::PrefixMode::Custom;
        }
        Field::MinScore => {
            let n = parse_number(text, "min score")?;
            if n > 100 {
                return Err("min score: a whole number from 0 to 100".to_string());
            }
            next.min_score = n as usize;
        }
        Field::Margin => {
            let n = parse_number(text, "relative margin")?;
            if n > 100 {
                return Err("relative margin: a whole number from 0 to 100".to_string());
            }
            next.margin = n as usize;
        }
        Field::Results => {
            let n = parse_number(text, "max extra entries")?;
            if n > 32 {
                return Err("max extra entries: a whole number from 0 to 32".to_string());
            }
            next.results = n as usize;
        }
        Field::TimeoutMs => {
            let n = parse_number(text, "timeout")?;
            if !(100..=120_000).contains(&n) {
                return Err("timeout: milliseconds from 100 to 120000".to_string());
            }
            next.timeout_ms = n as u64;
        }
        Field::Enabled
        | Field::Query
        | Field::Prefixes
        | Field::InputType
        | Field::MemoryEnabled
        | Field::MemoryUseLorebook => {}
    }
    Ok(next)
}

/// One left/right step on an inline-adjustable field.
fn cycle<T>(items: &[T], current: T, dir: i64) -> T
where
    T: Copy + PartialEq,
{
    let i = items.iter().position(|x| *x == current).unwrap_or(0) as i64;
    let n = items.len() as i64;
    items[((i + dir.signum()).rem_euclid(n)) as usize]
}

fn stepped(f: Field, cur: &EmbeddingConfig, dir: i64) -> EmbeddingConfig {
    let mut next = cur.clone();
    match f {
        Field::Enabled => next.enabled = !next.enabled,
        Field::MemoryEnabled => next.memory_enabled = !next.memory_enabled,
        Field::MemoryUseLorebook => next.memory_use_lorebook = !next.memory_use_lorebook,
        Field::Query => {
            next.query_mode = cycle(
                &[embeddings::QueryMode::Latest, embeddings::QueryMode::Recent],
                next.query_mode,
                dir,
            )
        }
        Field::Prefixes => {
            next.prefix_mode = cycle(
                &[
                    embeddings::PrefixMode::Auto,
                    embeddings::PrefixMode::Off,
                    embeddings::PrefixMode::Custom,
                ],
                next.prefix_mode,
                dir,
            )
        }
        Field::InputType => {
            next.input_type = cycle(
                &[
                    embeddings::InputTypeMode::Auto,
                    embeddings::InputTypeMode::On,
                    embeddings::InputTypeMode::Off,
                ],
                next.input_type,
                dir,
            )
        }
        Field::MinScore => {
            next.min_score = (next.min_score as i64 + dir.signum() * 5).clamp(0, 100) as usize
        }
        Field::Margin => {
            next.margin = (next.margin as i64 + dir.signum() * 5).clamp(0, 100) as usize
        }
        Field::Results => next.results = (next.results as i64 + dir.signum()).clamp(0, 32) as usize,
        Field::TimeoutMs => {
            next.timeout_ms =
                ((next.timeout_ms as i64 + dir.signum() * 500).clamp(100, 120_000)) as u64
        }
        Field::MemoryTimeoutMs => {
            next.memory_timeout_ms =
                ((next.memory_timeout_ms as i64 + dir.signum() * 500).clamp(100, 120_000)) as u64
        }
        Field::Url
        | Field::ApiKey
        | Field::Model
        | Field::QueryPrefix
        | Field::EntryPrefix
        | Field::MemoryUrl
        | Field::MemoryApiKey
        | Field::MemoryModel => {}
    }
    next
}

fn field_label(f: Field) -> &'static str {
    match f {
        Field::Enabled => "Enabled",
        Field::Url => "URL",
        Field::ApiKey => "API key",
        Field::Model => "Model",
        Field::Query => "Query",
        Field::Prefixes => "Prefixes",
        Field::QueryPrefix => "Query prefix",
        Field::EntryPrefix => "Entry prefix",
        Field::InputType => "Input type",
        Field::MinScore => "Min score (%)",
        Field::Margin => "Relative margin (%)",
        Field::Results => "Max extra entries",
        Field::TimeoutMs => "Timeout (ms)",
        Field::MemoryEnabled => "Use embeddings",
        Field::MemoryUseLorebook => "Use Lorebook conn.",
        Field::MemoryUrl => "URL",
        Field::MemoryApiKey => "API key",
        Field::MemoryModel => "Model",
        Field::MemoryTimeoutMs => "Timeout (ms)",
    }
}

fn field_help(f: Field) -> &'static str {
    match f {
        Field::Enabled => "On: use the HTTP embedding endpoint to match lorebook entries by meaning, alongside their normal keys. Off: keyword matching only. Left / Right switches it.",
        Field::Url => "Base URL of an OpenAI-compatible embeddings server (e.g. http://127.0.0.1:8081/v1), or a full /v1/embeddings endpoint. Enter edits it.",
        Field::ApiKey => "Optional bearer token for a hosted embeddings endpoint. Leave empty for local servers. Enter edits it.",
        Field::Model => "The embedding model name sent to the endpoint, for example nomic-embed-text, intfloat/e5-large-v2 or qwen/qwen3-embedding-8b. Enter edits it.",
        Field::Query => "Latest message: embed the latest chat message (continue uses the assistant message being continued; empty send uses the last character message). Recent window: use the older scan-depth window fallback. Left / Right switches it.",
        Field::Prefixes => "Auto: apply the known model-family query/document prefixes (E5 query:/passage:, Nomic search_query:/search_document:, Qwen3 instruction; none for BGE-M3/OpenAI). Off: none. Custom: use the two prefix rows below. Left / Right switches it.",
        Field::QueryPrefix => "Text prepended to the query before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
        Field::EntryPrefix => "Text prepended to every entry/chunk before embedding when Prefixes is Custom. Editing it switches Prefixes to Custom. In Auto it shows the detected prefix.",
        Field::InputType => "Auto: send input_type on OpenRouter for models that use it (search_query/search_document for Cohere, Gemini and Voyage; query/document for Perplexity v2). On: always send it. Off: never send it. Left / Right switches it.",
        Field::MinScore => "Absolute cosine-similarity cutoff in percent (0-100) used when Relative margin is 0. Default 35. 0 disables absolute threshold matching. Left / Right steps by 5, Enter types a number.",
        Field::Margin => "Relative margin in percentage points. 0: use Min score as an absolute cutoff. Above 0: anchor on the best entry and accept entries within this many points of it (Min score is ignored). Left / Right steps by 5, Enter types a number.",
        Field::Results => "At most this many semantic-only lorebook entries a book may add to one prompt. Entries that match by key are still always included. Left / Right steps by 1, Enter types a number.",
        Field::TimeoutMs => "How long one embeddings request may take, in milliseconds (100 to 120000). On timeout or error tarpi falls back to keyword matching.",
        Field::MemoryEnabled => "On: vector memory recall compares messages by meaning through its embedding connection, independently of the Lorebooks Enabled switch. Embeddings replace word matching; they are never combined. Off, or on error/timeout, it falls back to offline word matching. Results, Skip, Match, Depth, Role and Template stay in /memory. Left / Right switches it.",
        Field::MemoryUseLorebook => "On: vector memory shares the Lorebooks URL, API key and model. Those rows are set to the Lorebooks values and locked; Timeout stays separate. Off: the copied values stay editable as a separate vector memory connection. Left / Right switches it.",
        Field::MemoryUrl => "Vector memory embeddings server URL (base or full /v1/embeddings endpoint). Locked while Use Lorebook conn. is on; untick it to edit. Enter edits it.",
        Field::MemoryApiKey => "Optional bearer token for a hosted vector memory embeddings endpoint. Locked while Use Lorebook conn. is on; untick it to edit. Enter edits it.",
        Field::MemoryModel => "Embedding model name for vector memory. Locked while Use Lorebook conn. is on; untick it to edit. Enter edits it.",
        Field::MemoryTimeoutMs => "How long one vector memory embeddings request may take, in milliseconds (100 to 120000). Always independent of the Lorebooks timeout, even when Use Lorebook conn. is on. Left / Right steps by 500, Enter types a number.",
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "[x] on"
    } else {
        "[ ] off"
    }
}

fn one_line(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', " \u{21b5} ")
}

fn query_mode_label(m: embeddings::QueryMode) -> &'static str {
    match m {
        embeddings::QueryMode::Latest => "Latest message",
        embeddings::QueryMode::Recent => "Recent window",
    }
}

fn prefix_mode_label(m: embeddings::PrefixMode) -> &'static str {
    match m {
        embeddings::PrefixMode::Auto => "Auto",
        embeddings::PrefixMode::Off => "Off",
        embeddings::PrefixMode::Custom => "Custom",
    }
}

fn input_type_label(m: embeddings::InputTypeMode) -> &'static str {
    match m {
        embeddings::InputTypeMode::Auto => "Auto",
        embeddings::InputTypeMode::On => "On",
        embeddings::InputTypeMode::Off => "Off",
    }
}

fn field_value(emb: &EmbeddingConfig, f: Field) -> (String, bool) {
    let (qpre, epre) = embeddings::effective_prefixes(emb);
    match f {
        Field::Enabled => (on_off(emb.enabled).to_string(), false),
        Field::MemoryEnabled => (on_off(emb.memory_enabled).to_string(), false),
        Field::MemoryUseLorebook => (on_off(emb.memory_use_lorebook).to_string(), false),
        Field::Url => {
            if emb.url.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(&emb.url), false)
            }
        }
        Field::ApiKey => {
            if emb.api_key.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                ("*".repeat(emb.api_key.chars().count().min(16)), false)
            }
        }
        Field::Model => {
            if emb.model.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(&emb.model), false)
            }
        }
        Field::Query => (arrows(query_mode_label(emb.query_mode)), false),
        Field::Prefixes => (arrows(prefix_mode_label(emb.prefix_mode)), false),
        Field::QueryPrefix => {
            let v = if qpre.is_empty() {
                "(none)".to_string()
            } else {
                one_line(&qpre)
            };
            match emb.prefix_mode {
                embeddings::PrefixMode::Custom => (v, qpre.is_empty()),
                embeddings::PrefixMode::Off => ("(off)".to_string(), true),
                embeddings::PrefixMode::Auto => (format!("auto: {v}"), false),
            }
        }
        Field::EntryPrefix => {
            let v = if epre.is_empty() {
                "(none)".to_string()
            } else {
                one_line(&epre)
            };
            match emb.prefix_mode {
                embeddings::PrefixMode::Custom => (v, epre.is_empty()),
                embeddings::PrefixMode::Off => ("(off)".to_string(), true),
                embeddings::PrefixMode::Auto => (format!("auto: {v}"), false),
            }
        }
        Field::InputType => (arrows(input_type_label(emb.input_type)), false),
        Field::MinScore => (arrows(&format!("{}%", emb.min_score)), false),
        Field::Margin => (arrows(&format!("{}%", emb.margin)), false),
        Field::Results => (arrows(&format!("{} per book", emb.results)), false),
        Field::TimeoutMs => (arrows(&format!("{} ms", emb.timeout_ms)), false),
        Field::MemoryUrl => {
            let v = emb.memory_connection_url();
            if v.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(v), false)
            }
        }
        Field::MemoryApiKey => {
            let key = emb.memory_connection_api_key();
            if key.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                ("*".repeat(key.chars().count().min(16)), false)
            }
        }
        Field::MemoryModel => {
            let v = emb.memory_connection_model();
            if v.trim().is_empty() {
                ("(not set)".to_string(), true)
            } else {
                (one_line(v), false)
            }
        }
        Field::MemoryTimeoutMs => (
            arrows(&format!("{} ms", emb.memory_connection_timeout_ms())),
            false,
        ),
    }
}

fn field_line(emb: &EmbeddingConfig, f: Field, selected: bool, width: usize) -> Line<'static> {
    const LABEL_W: usize = 22;
    let (v, empty) = field_value(emb, f);
    let locked = field_locked(emb, f);
    let label_txt = format!("{:<w$}", clip(field_label(f), LABEL_W), w = LABEL_W);
    let v = clip(&v, width.saturating_sub(LABEL_W + 4));
    let mut label_style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    if locked {
        label_style = label_style.fg(theme::muted());
    }
    let value_style = if empty || locked {
        Style::default().fg(theme::muted())
    } else {
        Style::default()
    };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(label_txt, label_style),
        Span::styled(" ", Style::default()),
        Span::styled(v, value_style),
    ])
}

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 30 || area.height < 9 {
        f.render_widget(Paragraph::new("too small"), area);
        return;
    }
    let help_h = if area.height >= 14 { 2 } else { 1 };
    let chunks = Layout::vertical([
        Constraint::Length(1), // header: title + section tabs
        Constraint::Length(1), // breathing room under the header
        Constraint::Min(3),    // body
        Constraint::Length(help_h),
        Constraint::Length(1), // breathing room above the footer
        Constraint::Length(1), // footer
    ])
    .split(area);

    let bold = Style::default()
        .fg(theme::fg())
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(theme::muted());
    let mut title = vec![Span::styled(" Embeddings", bold)];
    let right = Span::styled(t.header_status(), dim);

    // ---- section tabs, inline in the header row
    let mut x = chunks[0].x + " Embeddings".chars().count() as u16 + 2;
    title.push(Span::raw("  "));
    for (i, scope) in SCOPES.iter().enumerate() {
        if i > 0 {
            title.push(Span::raw("   "));
            x += 3;
        }
        let label = SCOPE_LABELS[i];
        let w = label.chars().count() as u16;
        t.tab_rects[i] = Rect::new(x, chunks[0].y, w, 1);
        let style = if *scope == t.scope {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else {
            dim
        };
        title.push(Span::styled(label, style));
        x += w;
    }
    render_status_line(f, chunks[0], title, Some(right));

    // ---- body
    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    t.rows_rect = inner;
    let h = inner.height as usize;
    let w = inner.width as usize;
    let fields = t.fields();
    keep_row_visible(t.follow, &mut t.scroll, t.sel, t.sel, fields.len(), h);
    let end = (t.scroll + h).min(fields.len());
    for (i, &fld) in fields.iter().enumerate().take(end).skip(t.scroll) {
        let row_rect = Rect::new(inner.x, inner.y + (i - t.scroll) as u16, inner.width, 1);
        let mut button = Button::row(field_line(&t.emb, fld, i == t.sel, w))
            .selected(i == t.sel)
            .hovered(is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }
    if t.scope == Scope::Memory {
        let info_y = inner.y + fields.len() as u16 + 1;
        if info_y < inner.y + inner.height {
            let lines = vec![
                Line::from(Span::styled(
                    "  On: recall compares messages by meaning through the selected HTTP connection, replacing word matching.",
                    dim,
                )),
                Line::from(Span::styled(
                    "  Off, unavailable or failing: it falls back to offline word matching (never both at once).",
                    dim,
                )),
                Line::from(Span::styled(
                    "  Use Lorebook conn. sets URL, API key and model to the Lorebooks values; those rows are locked.",
                    dim,
                )),
                Line::from(Span::styled(
                    "  Timeout stays separate for vector memory. Untick to edit the copied connection separately; memory tuning stays in /memory.",
                    dim,
                )),
            ];
            let info = Rect::new(
                inner.x,
                info_y,
                inner.width,
                (inner.y + inner.height).saturating_sub(info_y),
            );
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), info);
        }
    }

    // ---- help line
    f.render_widget(
        Paragraph::new(format!(" {}", t.help()))
            .wrap(Wrap { trim: true })
            .style(dim),
        chunks[3],
    );

    // ---- footer: message or key hints
    let footer = chunks[5];
    if t.testing.is_some() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " testing endpoint...",
                Style::default().fg(theme::accent()),
            )),
            footer,
        );
    } else if let Some((msg, err)) = &t.status {
        let color = if *err {
            theme::error()
        } else {
            theme::success()
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", clip(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            footer,
        );
    } else {
        let hints = match t.scope {
            Scope::Lorebooks => {
                " \u{2191}\u{2193} select  Enter edit/toggle  \u{2190}\u{2192} change  t test  Tab/1-2 section  q quit"
            }
            Scope::Memory => {
                " \u{2191}\u{2193} select  Enter edit/toggle  \u{2190}\u{2192} change  Tab/1-2 section  q quit"
            }
        };
        f.render_widget(
            Paragraph::new(Span::styled(clip(hints, area.width as usize), dim)),
            footer,
        );
    }

    // ---- text window
    if let Some((m, field)) = &mut t.edit {
        let title = field_label(*field);
        draw_multi(f, area, title, m);
    }

    if let Some(test) = &t.calibration {
        draw_calibration(f, area, test);
    }
}

fn draw_calibration(f: &mut Frame, area: Rect, test: &embeddings::EmbeddingTestResult) {
    let width = area.width.saturating_sub(8).clamp(30, 78);
    let inner_w = width.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let accent = Style::default()
        .fg(theme::accent())
        .add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme::muted());
    lines.push(Line::from(Span::styled(
        format!(
            "ok · {} dimensions · {} ms · {} active entries",
            test.dimensions, test.elapsed_ms, test.entries
        ),
        accent,
    )));
    lines.push(Line::from(format!(
        "Query: {}",
        clip(&one_line(&test.query), inner_w.saturating_sub(7))
    )));
    let threshold = if test.margin > 0 {
        format!(
            "Threshold: relative margin {}% (Min score ignored)",
            test.margin
        )
    } else {
        format!("Threshold: Min score {}%", test.threshold)
    };
    lines.push(Line::from(threshold));
    if let Some(cutoff) = test.cutoff {
        let top = test.scores.first().map(|s| s.score).unwrap_or(0.0);
        lines.push(Line::from(Span::styled(
            format!(
                "Best: {:.1}% · cutoff: {:.1}% (* would match)",
                top * 100.0,
                cutoff * 100.0
            ),
            muted,
        )));
    } else if test.entries > 0 {
        lines.push(Line::from(Span::styled(
            "No entry clears the current threshold (* would match)".to_string(),
            muted,
        )));
    }
    lines.push(Line::from(""));
    if test.scores.is_empty() {
        lines.push(Line::from(Span::styled(
            "No active lorebook entries to score.".to_string(),
            muted,
        )));
    } else {
        lines.push(Line::from(Span::styled("Top matches:".to_string(), muted)));
        for (i, entry) in test.scores.iter().enumerate() {
            let qualifies = test
                .cutoff
                .is_some_and(|cutoff| entry.score >= cutoff && entry.score > 0.0);
            let mark = if qualifies { "*" } else { " " };
            let title = clip(&one_line(&entry.title), inner_w.saturating_sub(24));
            lines.push(Line::from(format!(
                "{mark} {}. {:<w$} {:>6.1}%",
                i + 1,
                title,
                entry.score * 100.0,
                w = inner_w.saturating_sub(18).max(8)
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Esc / Enter close · t retest".to_string(),
        muted,
    )));
    let height = (lines.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(5);
    let rect = centered(area, width, height);
    modal_backdrop(f, area);
    let inner = screen_panel(f, rect, "Embedding test", true);
    f.render_widget(Paragraph::new(lines), inner);
}

/// The `/embedding` manager as a screen state: owned by the main loop, which
/// draws it and routes events to it.
pub(crate) struct EmbeddingScreen {
    t: Tui,
    services: Arc<crate::services::Services>,
    inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
    probe: Option<EmbeddingProbe>,
}

impl EmbeddingScreen {
    pub fn new(
        cfg: &Input,
        services: Arc<crate::services::Services>,
        inbox: tokio::sync::mpsc::Sender<crate::services::UiMsg>,
        probe: EmbeddingProbe,
    ) -> EmbeddingScreen {
        let t = Tui::new(cfg, &services.root());
        EmbeddingScreen {
            t,
            services,
            inbox,
            probe: Some(probe),
        }
    }

    fn spawn_test(&self, req: u64, cfg: EmbeddingConfig) {
        let services = self.services.clone();
        let inbox = self.inbox.clone();
        let probe = self.probe.clone();
        self.services.spawn_service(async move {
            let res = embeddings::calibrate(&services, &cfg, probe.as_ref()).await;
            let _ = inbox
                .send(crate::services::UiMsg::EmbeddingTest(req, res))
                .await;
        });
    }

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.t.on_key(k);
                if let Some((req, cfg)) = self.t.pending_test.take() {
                    self.spawn_test(req, cfg);
                }
            }
            Event::Mouse(m) => self.t.on_mouse(m),
            Event::Paste(s) => self.t.on_paste(&s),
            _ => {}
        }
    }

    pub fn on_test(&mut self, req: u64, res: Result<embeddings::EmbeddingTestResult, String>) {
        self.t.on_test(req, res);
    }

    pub fn draw(&mut self, f: &mut Frame) {
        draw(f, &mut self.t);
    }

    pub fn is_done(&self) -> bool {
        self.t.quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Tui {
        Tui::with_config(&Input::default(), EmbeddingConfig::default())
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn screen_text(t: &mut Tui) -> String {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, t)).unwrap();
        (0..30)
            .map(|y| {
                (0..100)
                    .map(|x| term.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn opens_on_lorebooks_and_shows_both_sections() {
        let mut t = open();
        let text = screen_text(&mut t);
        assert!(text.contains("Embeddings"), "{text}");
        assert!(text.contains("Lorebooks"), "{text}");
        assert!(text.contains("Vector memory"), "{text}");
        assert!(text.contains("URL"), "{text}");
        assert!(text.contains("Model"), "{text}");
        assert!(text.contains("Query"), "{text}");
        assert!(text.contains("Prefixes"), "{text}");
        assert!(text.contains("Input type"), "{text}");
        assert!(text.contains("Min score"), "{text}");
        assert!(text.contains("Relative margin"), "{text}");
    }

    #[test]
    fn header_and_footer_have_blank_separator_rows() {
        let mut t = open();
        let text = screen_text(&mut t);
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[0].contains("Embeddings"), "{text}");
        assert!(rows[0].contains("1 Lorebooks"), "{text}");
        assert!(rows[0].contains("2 Vector memory"), "{text}");
        assert!(rows[1].trim().is_empty(), "gap under header: {text}");
        assert!(rows[2].contains("Enabled"), "{text}");
        let footer = rows.len() - 1;
        assert!(!rows[footer].trim().is_empty(), "{text}");
        assert!(
            rows[footer - 1].trim().is_empty(),
            "gap above footer: {text}"
        );
    }

    #[test]
    fn tab_switches_to_vector_memory_and_toggles_embedding_use() {
        let mut t = open();
        t.on_key(key(KeyCode::Tab));
        assert_eq!(t.scope, Scope::Memory);
        assert_eq!(t.field(), Some(Field::MemoryEnabled));
        let text = screen_text(&mut t);
        assert!(text.contains("Use embeddings"), "{text}");
        assert!(text.contains("Use Lorebook conn."), "{text}");
        assert!(text.contains("Timeout stays separate"), "{text}");
        assert!(text.contains("/memory"), "{text}");
        assert!(
            text.contains("falls back to offline word matching"),
            "{text}"
        );
        assert!(t.emb.memory_enabled);
        t.on_key(key(KeyCode::Right));
        assert!(!t.emb.memory_enabled);
        t.on_key(key(KeyCode::Left));
        assert!(t.emb.memory_enabled);
        t.on_key(key(KeyCode::Tab));
        assert_eq!(t.scope, Scope::Lorebooks);
        assert!(t.field().is_some());
    }

    #[test]
    fn memory_connection_tick_mirrors_lorebook_values_and_locks_rows() {
        let emb = EmbeddingConfig {
            url: "http://lorebook.test/v1".into(),
            api_key: "lorebook-key".into(),
            model: "lorebook-model".into(),
            timeout_ms: 5000,
            memory_use_lorebook: true,
            memory_url: "http://memory.test/v1".into(),
            memory_api_key: "memory-key".into(),
            memory_model: "memory-model".into(),
            memory_timeout_ms: 2500,
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        // URL, API key and model are set to the Lorebook connection while
        // ticked; timeout stays its own value.
        assert_eq!(t.emb.memory_url, "http://lorebook.test/v1");
        assert_eq!(t.emb.memory_api_key, "lorebook-key");
        assert_eq!(t.emb.memory_model, "lorebook-model");
        assert_eq!(t.emb.memory_timeout_ms, 2500);
        t.on_key(key(KeyCode::Char('2')));
        let text = screen_text(&mut t);
        assert!(text.contains("lorebook.test/v1"), "{text}");
        assert!(text.contains("lorebook-model"), "{text}");
        assert!(text.contains("2500 ms"), "{text}");
        assert!(!text.contains("(locked)"), "{text}");
        assert!(!text.contains("memory.test"), "{text}");

        // Locked connection rows ignore arrows, clicks and Enter editing.
        t.sel = 2; // memory URL
        t.on_key(key(KeyCode::Right));
        t.on_key(key(KeyCode::Enter));
        assert!(t.edit.is_none());
        assert_eq!(
            t.status,
            Some(("using the Lorebooks connection (locked)".to_string(), false))
        );
        assert_eq!(t.emb.memory_url, "http://lorebook.test/v1");
        // Timeout stays editable even while the Lorebook connection is used.
        t.sel = 5;
        t.on_key(key(KeyCode::Right));
        assert_eq!(t.emb.memory_timeout_ms, 3000);
        assert_eq!(t.emb.timeout_ms, 5000);

        // Unticking keeps the copied Lorebook values and unlocks them.
        t.sel = 1;
        t.on_key(key(KeyCode::Right));
        assert!(!t.emb.memory_use_lorebook);
        let text = screen_text(&mut t);
        assert!(text.contains("lorebook.test/v1"), "{text}");
        assert!(text.contains("lorebook-model"), "{text}");
        assert!(text.contains("3000 ms"), "{text}");
        t.sel = 2;
        t.on_key(key(KeyCode::Enter));
        assert!(t.edit.is_some());
        assert_eq!(t.edit.as_ref().map(|(_, f)| *f), Some(Field::MemoryUrl));
    }

    #[test]
    fn memory_header_uses_its_own_connection_not_the_lorebook_enabled_tick() {
        let emb = EmbeddingConfig {
            enabled: false,
            memory_enabled: true,
            url: "http://embed.test/v1".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('2')));
        let text = screen_text(&mut t);
        assert!(text.contains("embeddings on"), "{text}");
        assert!(!text.contains("setup incomplete"), "{text}");
    }

    #[test]
    fn screen_saves_to_its_storage_root_and_never_the_global_file() {
        let dir =
            std::env::temp_dir().join(format!("tarpi-embedtui-save-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = crate::config::StorageRoot::for_root(dir.clone());
        let mut t = Tui::new(&Input::default(), &root);
        t.on_key(key(KeyCode::Right));
        assert!(t.emb.enabled);
        let saved = std::fs::read_to_string(dir.join("embeddings.yaml")).unwrap();
        assert!(saved.contains("enabled: true"), "{saved}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn number_keys_switch_sections() {
        let mut t = open();
        t.on_key(key(KeyCode::Char('2')));
        assert_eq!(t.scope, Scope::Memory);
        t.on_key(key(KeyCode::Char('1')));
        assert_eq!(t.scope, Scope::Lorebooks);
        t.on_key(key(KeyCode::Char('1')));
        assert_eq!(t.scope, Scope::Lorebooks);
        // Unmodified only: Ctrl+1 / Ctrl+2 are not section keys.
        t.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::CONTROL));
        assert_eq!(t.scope, Scope::Lorebooks);
    }

    #[test]
    fn clicking_the_tabs_switches_sections() {
        let mut t = open();
        let _ = screen_text(&mut t);
        let click = |x: u16, y: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let memory = t.tab_rects[1];
        t.on_mouse(click(memory.x, memory.y));
        assert_eq!(t.scope, Scope::Memory);
        let lore = t.tab_rects[0];
        t.on_mouse(click(lore.x, lore.y));
        assert_eq!(t.scope, Scope::Lorebooks);
    }

    fn calibration_result() -> embeddings::EmbeddingTestResult {
        embeddings::EmbeddingTestResult {
            dimensions: 2048,
            elapsed_ms: 1370,
            query: "sister".into(),
            threshold: 20,
            margin: 0,
            cutoff: Some(0.20),
            entries: 4,
            scores: vec![
                embeddings::EmbeddingScore {
                    title: "Luna".into(),
                    score: 0.259,
                },
                embeddings::EmbeddingScore {
                    title: "Jake".into(),
                    score: 0.08,
                },
                embeddings::EmbeddingScore {
                    title: "Tsuki".into(),
                    score: 0.068,
                },
            ],
        }
    }

    #[test]
    fn t_requests_a_test_shows_calibration_and_errors() {
        let emb = EmbeddingConfig {
            url: "https://example.test/v1".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Char('t')));
        let (req, cfg) = t.pending_test.take().expect("test request");
        assert_eq!(req, 1);
        assert_eq!(cfg.model, "embed-model");
        assert_eq!(t.testing, Some(1));
        assert!(t.status.is_none());
        t.on_test(req, Ok(calibration_result()));
        assert_eq!(
            t.status,
            Some(("test ok: 2048 dimensions in 1370 ms".to_string(), false))
        );
        assert!(t.testing.is_none());
        assert!(t.calibration.is_some());
        let text = screen_text(&mut t);
        assert!(text.contains("Embedding test"), "{text}");
        assert!(text.contains("Threshold: Min score 20%"), "{text}");
        assert!(text.contains("Luna"), "{text}");
        assert!(text.contains("25.9%"), "{text}");
        assert!(text.contains("* 1. Luna"), "{text}");
        // A stale reply is ignored, even while the modal is open.
        t.on_test(999, Err("old request".to_string()));
        assert_eq!(
            t.status,
            Some(("test ok: 2048 dimensions in 1370 ms".to_string(), false))
        );
        assert!(t.calibration.is_some());
        // Esc closes the calibration modal without quitting the screen.
        t.on_key(key(KeyCode::Esc));
        assert!(t.calibration.is_none());
        assert!(!t.quit);
        // A failed key/endpoint reply is shown as an error and opens no modal.
        t.on_key(key(KeyCode::Char('t')));
        let (req, _) = t.pending_test.take().expect("second test request");
        t.on_test(req, Err("embedding endpoint returned 401: bad key".into()));
        assert_eq!(
            t.status,
            Some((
                "test failed: embedding endpoint returned 401: bad key".to_string(),
                true,
            ))
        );
        assert!(t.calibration.is_none());
        // Missing URL/model does not launch a request.
        let mut empty = open();
        empty.on_key(key(KeyCode::Char('t')));
        assert!(empty.pending_test.is_none());
        assert_eq!(
            empty.status,
            Some(("test needs URL and model set".to_string(), true))
        );
    }

    #[test]
    fn calibration_modal_shows_relative_margin_threshold() {
        let mut t = open();
        t.calibration = Some({
            let mut result = calibration_result();
            result.margin = 5;
            result.cutoff = Some(0.209);
            result
        });
        let text = screen_text(&mut t);
        assert!(
            text.contains("Threshold: relative margin 5% (Min score ignored)"),
            "{text}"
        );
        assert!(text.contains("Best: 25.9%"), "{text}");
    }

    #[test]
    fn test_key_is_ignored_on_vector_memory_page() {
        let emb = EmbeddingConfig {
            url: "https://example.test/v1".into(),
            model: "embed-model".into(),
            ..EmbeddingConfig::default()
        };
        let mut t = Tui::with_config(&Input::default(), emb);
        t.on_key(key(KeyCode::Tab));
        t.on_key(key(KeyCode::Char('t')));
        assert!(t.pending_test.is_none());
        assert!(t.testing.is_none());
    }

    #[test]
    fn numeric_and_option_values_validate_and_step() {
        let base = EmbeddingConfig::default();
        assert_eq!(
            updated(Field::MinScore, " 55 ", &base).unwrap().min_score,
            55
        );
        assert!(updated(Field::MinScore, "101", &base).is_err());
        assert!(updated(Field::Results, "-1", &base).is_err());
        assert!(updated(Field::Margin, "101", &base).is_err());
        assert_eq!(updated(Field::Margin, "25", &base).unwrap().margin, 25);
        assert!(updated(Field::TimeoutMs, "50", &base).is_err());
        assert_eq!(
            updated(Field::TimeoutMs, "120000", &base)
                .unwrap()
                .timeout_ms,
            120_000
        );
        let stepped_up = stepped(Field::MinScore, &base, 1);
        assert_eq!(stepped_up.min_score, 40);
        let margin = stepped(Field::Margin, &base, 1);
        assert_eq!(margin.margin, 5);
        assert_eq!(stepped(Field::Margin, &margin, -1).margin, 0);
        let toggled = stepped(Field::Enabled, &base, 1);
        assert!(toggled.enabled);
        assert!(!stepped(Field::MemoryEnabled, &base, 1).memory_enabled);
        assert_eq!(
            stepped(Field::Query, &base, 1).query_mode,
            embeddings::QueryMode::Recent
        );
        assert_eq!(
            stepped(Field::Prefixes, &base, 1).prefix_mode,
            embeddings::PrefixMode::Off
        );
        assert_eq!(
            stepped(Field::InputType, &base, 1).input_type,
            embeddings::InputTypeMode::On
        );
        let custom = updated(Field::QueryPrefix, "Q: ", &base).unwrap();
        assert_eq!(custom.prefix_mode, embeddings::PrefixMode::Custom);
        assert_eq!(custom.query_prefix, "Q: ");
        assert_eq!(keep_number("12ab3"), "123");
    }
}
