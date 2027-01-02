//! `/presets`: a full-screen manager for RP presets, opened from inside a chat
//! like `/api`, `/formatting` and `/lore` (not a modal over the chat). The list
//! chooses/activates, creates, edits and deletes presets; editing opens the
//! tabbed preset session (form, blocks, variables, lint) as full-screen field
//! pages like `/lore`, with its own full-screen block page, all owned by this
//! screen. Text fields open the shared `MultiEdit` window.

use crate::app::{PresetScreen, PresetScreenKind};
use crate::cardedit::{NAMES_BEHAVIOR, ON_OFF};
use crate::conn::Provider;
use crate::fmttui::{
    draw_multi, multi_edit_key, multi_edit_tap_text, EditEnd, MultiEdit, NumericKind,
};
use crate::input::{Input, Mode};
use crate::preset;
use crate::services::Services;
use crate::theme;
use crate::tui::{keep_row_visible, list_jump, ListJump};
use crate::ui::{
    arrows, cols_of, fit_cols, inline_preview, is_hovered, norm_text, render_status_line, Button,
    Component,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::sync::Arc;

const NEW_PRESET_KEY: &str = "\u{0}new_preset";

#[derive(Clone)]
struct Item {
    key: String,
    label: String,
    detail: String,
    current: bool,
    deletable: bool,
    editable: bool,
}

fn choice_word(words: &[(&str, &str)], key: &str) -> String {
    words
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| (*v).to_string())
        .unwrap_or_else(|| key.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PresetField {
    Name,
    ApplySamplers,
    WiFormat,
    ScenarioFormat,
    PersonalityFormat,
    NewChatPrompt,
    NewExampleChatPrompt,
    ContinueNudgePrompt,
    ContinuePostfix,
    ImpersonationPrompt,
    AssistantPrefill,
    SendIfEmpty,
    NamesBehavior,
    SquashSystemMessages,
    ContinuePrefill,
    AssistantImpersonation,
}

const PRESET_FIELDS: [PresetField; 16] = [
    PresetField::Name,
    PresetField::ApplySamplers,
    PresetField::WiFormat,
    PresetField::ScenarioFormat,
    PresetField::PersonalityFormat,
    PresetField::NewChatPrompt,
    PresetField::NewExampleChatPrompt,
    PresetField::ContinueNudgePrompt,
    PresetField::ContinuePostfix,
    PresetField::ImpersonationPrompt,
    PresetField::AssistantPrefill,
    PresetField::SendIfEmpty,
    PresetField::NamesBehavior,
    PresetField::SquashSystemMessages,
    PresetField::ContinuePrefill,
    PresetField::AssistantImpersonation,
];

const PRESET_LABEL_W: usize = 34;
const BLOCK_LABEL_W: usize = 18;

impl PresetField {
    fn label(self) -> &'static str {
        match self {
            PresetField::Name => "Name",
            PresetField::ApplySamplers => "Apply samplers on activation",
            PresetField::WiFormat => "World-info format ({0} = entries)",
            PresetField::ScenarioFormat => "Scenario format",
            PresetField::PersonalityFormat => "Personality format",
            PresetField::NewChatPrompt => "New-chat prompt",
            PresetField::NewExampleChatPrompt => "New-example prompt",
            PresetField::ContinueNudgePrompt => "Continue prompt",
            PresetField::ContinuePostfix => "Continue postfix",
            PresetField::ImpersonationPrompt => "Impersonation prompt",
            PresetField::AssistantPrefill => "Assistant prefill",
            PresetField::SendIfEmpty => "Send if empty",
            PresetField::NamesBehavior => "Names in chat messages",
            PresetField::SquashSystemMessages => "Squash system messages",
            PresetField::ContinuePrefill => "Continue prefill",
            PresetField::AssistantImpersonation => "Assistant impersonation",
        }
    }

    fn is_pick(self) -> bool {
        matches!(
            self,
            PresetField::ApplySamplers
                | PresetField::NamesBehavior
                | PresetField::SquashSystemMessages
                | PresetField::ContinuePrefill
        )
    }

    fn single(self) -> bool {
        matches!(self, PresetField::Name)
    }

    /// The built-in `none` preset keeps its fixed name.
    fn locked(self, p: &preset::Preset) -> bool {
        self == PresetField::Name && p.id == preset::NONE_ID
    }

    fn raw(self, p: &preset::Preset) -> String {
        match self {
            PresetField::Name => norm_text(&p.name),
            PresetField::ApplySamplers => if p.apply_samplers { "on" } else { "off" }.to_string(),
            PresetField::WiFormat => norm_text(&p.wi_format),
            PresetField::ScenarioFormat => norm_text(&p.scenario_format),
            PresetField::PersonalityFormat => norm_text(&p.personality_format),
            PresetField::NewChatPrompt => norm_text(&p.new_chat_prompt),
            PresetField::NewExampleChatPrompt => norm_text(&p.new_example_chat_prompt),
            PresetField::ContinueNudgePrompt => norm_text(&p.continue_nudge_prompt),
            PresetField::ContinuePostfix => norm_text(&p.continue_postfix),
            PresetField::ImpersonationPrompt => norm_text(&p.impersonation_prompt),
            PresetField::AssistantPrefill => norm_text(&p.assistant_prefill),
            PresetField::SendIfEmpty => norm_text(&p.send_if_empty),
            PresetField::NamesBehavior => p.names_behavior.to_string(),
            PresetField::SquashSystemMessages => if p.squash_system_messages {
                "on"
            } else {
                "off"
            }
            .to_string(),
            PresetField::ContinuePrefill => {
                if p.continue_prefill { "on" } else { "off" }.to_string()
            }
            PresetField::AssistantImpersonation => norm_text(&p.assistant_impersonation),
        }
    }

    fn display(self, p: &preset::Preset) -> String {
        match self {
            PresetField::ApplySamplers => arrows(&choice_word(
                ON_OFF,
                if p.apply_samplers { "on" } else { "off" },
            )),
            PresetField::NamesBehavior => {
                arrows(&choice_word(NAMES_BEHAVIOR, &p.names_behavior.to_string()))
            }
            PresetField::SquashSystemMessages => arrows(&choice_word(
                ON_OFF,
                if p.squash_system_messages {
                    "on"
                } else {
                    "off"
                },
            )),
            PresetField::ContinuePrefill => arrows(&choice_word(
                ON_OFF,
                if p.continue_prefill { "on" } else { "off" },
            )),
            _ => inline_preview(&self.raw(p)),
        }
    }

    fn set(self, p: &mut preset::Preset, text: &str) -> Result<(), String> {
        // Preserve text exactly: continue_postfix " " / "\n" and prompt
        // whitespace are meaningful (ST values are not trimmed).
        let t = text.to_string();
        match self {
            PresetField::Name => {
                if p.id == preset::NONE_ID {
                    if t.trim() != "none" {
                        return Err("the built-in none preset cannot be renamed".to_string());
                    }
                    p.set_name("none");
                } else {
                    p.set_name(t);
                }
            }
            PresetField::ApplySamplers => p.apply_samplers = t.trim() == "on",
            PresetField::WiFormat => p.wi_format = t,
            PresetField::ScenarioFormat => p.scenario_format = t,
            PresetField::PersonalityFormat => p.personality_format = t,
            PresetField::NewChatPrompt => p.new_chat_prompt = t,
            PresetField::NewExampleChatPrompt => p.new_example_chat_prompt = t,
            PresetField::ContinueNudgePrompt => p.continue_nudge_prompt = t,
            PresetField::ContinuePostfix => p.continue_postfix = t,
            PresetField::ImpersonationPrompt => p.impersonation_prompt = t,
            PresetField::AssistantPrefill => p.assistant_prefill = t,
            PresetField::SendIfEmpty => p.send_if_empty = t,
            PresetField::NamesBehavior => {
                let v = t.trim();
                if !matches!(v, "-1" | "0" | "1" | "2") {
                    return Err(format!(
                        "names in chat messages must be -1, 0, 1 or 2 (not '{v}')"
                    ));
                }
                p.names_behavior = v.parse().unwrap_or(0);
            }
            PresetField::SquashSystemMessages => p.squash_system_messages = t.trim() == "on",
            PresetField::ContinuePrefill => p.continue_prefill = t.trim() == "on",
            PresetField::AssistantImpersonation => p.assistant_impersonation = t,
        }
        Ok(())
    }

    fn step(self, p: &mut preset::Preset, dir: i64) -> bool {
        match self {
            PresetField::ApplySamplers => {
                p.apply_samplers = !p.apply_samplers;
                true
            }
            PresetField::NamesBehavior => {
                let cur = p.names_behavior.clamp(-1, 2);
                let idx = cur + 1; // -1..=2 -> 0..=3
                let next = (idx + dir.signum()).rem_euclid(4) - 1;
                p.names_behavior = next;
                true
            }
            PresetField::SquashSystemMessages => {
                p.squash_system_messages = !p.squash_system_messages;
                true
            }
            PresetField::ContinuePrefill => {
                p.continue_prefill = !p.continue_prefill;
                true
            }
            _ => false,
        }
    }
}

fn form_rows(p: &preset::Preset) -> Vec<String> {
    PRESET_FIELDS
        .iter()
        .map(|f| format!("{:<PRESET_LABEL_W$} {}", f.label(), f.display(p)))
        .collect()
}

const BLOCK_ROLES: [&str; 3] = ["system", "user", "assistant"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockField {
    Name,
    Content,
    Role,
    Position,
    Depth,
    Order,
    Triggers,
}

const BLOCK_FIELDS: [BlockField; 7] = [
    BlockField::Name,
    BlockField::Content,
    BlockField::Role,
    BlockField::Position,
    BlockField::Depth,
    BlockField::Order,
    BlockField::Triggers,
];

impl BlockField {
    fn label(self) -> &'static str {
        match self {
            BlockField::Name => "Name",
            BlockField::Content => "Content",
            BlockField::Role => "Role",
            BlockField::Position => "Position",
            BlockField::Depth => "Depth",
            BlockField::Order => "Injection order",
            BlockField::Triggers => "Triggers",
        }
    }

    fn is_pick(self) -> bool {
        matches!(self, BlockField::Role | BlockField::Position)
    }

    fn single(self) -> bool {
        matches!(
            self,
            BlockField::Name | BlockField::Depth | BlockField::Order | BlockField::Triggers
        )
    }

    fn raw(self, b: &preset::PromptBlock) -> String {
        match self {
            BlockField::Name => norm_text(&b.name),
            BlockField::Content => norm_text(&b.content),
            BlockField::Role => b.role.clone(),
            BlockField::Position => if b.injection_position == 1 {
                "depth"
            } else {
                "order"
            }
            .to_string(),
            BlockField::Depth => b.injection_depth.max(0).to_string(),
            BlockField::Order => b.injection_order.to_string(),
            BlockField::Triggers => b.injection_trigger.join(", "),
        }
    }

    fn display(self, b: &preset::PromptBlock) -> String {
        match self {
            BlockField::Name => inline_preview(&b.name),
            BlockField::Content => {
                let t = norm_text(&b.content);
                if t.trim().is_empty() {
                    "(empty)".to_string()
                } else {
                    let lines = t.lines().count().max(1);
                    let chars = t.chars().count();
                    format!("{lines} lines \u{b7} {chars} chars \u{b7} preview below")
                }
            }
            BlockField::Role => {
                let r = b.role.trim();
                arrows(if r.is_empty() { "system" } else { r })
            }
            BlockField::Position => arrows(if b.injection_position == 1 {
                "At depth"
            } else {
                "In order"
            }),
            BlockField::Depth => b.injection_depth.max(0).to_string(),
            BlockField::Order => b.injection_order.to_string(),
            BlockField::Triggers => {
                if b.injection_trigger.is_empty() {
                    "all modes".to_string()
                } else {
                    b.injection_trigger.join(", ")
                }
            }
        }
    }

    fn set(self, b: &mut preset::PromptBlock, text: &str) -> Result<(), String> {
        match self {
            BlockField::Name => b.name = text.trim().to_string(),
            BlockField::Content => b.content = text.to_string(),
            BlockField::Depth => {
                let t = text.trim();
                if !t.is_empty() {
                    let n: i64 = t
                        .parse()
                        .map_err(|_| format!("depth is not a number: '{t}'"))?;
                    b.injection_depth = n.clamp(0, preset::MAX_INJECTION_DEPTH as i64);
                }
            }
            BlockField::Order => {
                let t = text.trim();
                if !t.is_empty() {
                    let n: i64 = t
                        .parse()
                        .map_err(|_| format!("order is not a number: '{t}'"))?;
                    b.injection_order = n;
                }
            }
            BlockField::Triggers => {
                let trimmed = text.trim();
                if trimmed.is_empty()
                    || trimmed.eq_ignore_ascii_case("all")
                    || trimmed.eq_ignore_ascii_case("any")
                {
                    b.injection_trigger.clear();
                } else {
                    let mut list: Vec<String> = Vec::new();
                    for part in trimmed.split(',') {
                        let t = part.trim().to_ascii_lowercase();
                        if t.is_empty() {
                            continue;
                        }
                        if !preset::INJECTION_TRIGGERS.contains(&t.as_str()) {
                            return Err(format!(
                                "unknown trigger '{t}' (expected {})",
                                preset::INJECTION_TRIGGERS.join(", ")
                            ));
                        }
                        if !list.contains(&t) {
                            list.push(t);
                        }
                    }
                    b.injection_trigger = list;
                }
            }
            BlockField::Role | BlockField::Position => {
                return Err("pick rows are changed with the arrow keys".to_string());
            }
        }
        Ok(())
    }

    fn step(self, b: &mut preset::PromptBlock, dir: i64) -> bool {
        match self {
            BlockField::Role => {
                let cur = match b.role.trim() {
                    "user" => 1,
                    "assistant" => 2,
                    _ => 0,
                };
                let next = (cur + dir.signum()).rem_euclid(3) as usize;
                b.role = BLOCK_ROLES[next].to_string();
                true
            }
            BlockField::Position => {
                b.injection_position = if b.injection_position == 1 { 0 } else { 1 };
                true
            }
            _ => false,
        }
    }
}

fn block_rows(b: &preset::PromptBlock) -> Vec<String> {
    BLOCK_FIELDS
        .iter()
        .map(|f| format!("{:<BLOCK_LABEL_W$} {}", f.label(), f.display(b)))
        .collect()
}

struct BlockEdit {
    identifier: String,
    draft: preset::PromptBlock,
    saved: preset::PromptBlock,
    sel: usize,
    scroll: usize,
    note: Option<(String, bool)>,
    discard_armed: bool,
    rows_rect: Rect,
}

#[derive(Clone, Copy)]
enum EditTarget {
    Preset(PresetField),
    Block(BlockField),
}

impl EditTarget {
    fn title(self) -> &'static str {
        match self {
            EditTarget::Preset(f) => f.label(),
            EditTarget::Block(f) => f.label(),
        }
    }
}

struct TextBox {
    m: MultiEdit,
    target: EditTarget,
}

/// What the screen hands back to the chat when it closes.
#[derive(Clone, Default)]
pub struct PresetExit {
    /// A preset chosen for activation (the chat applies it when the screen
    /// closes).
    pub activated: Option<String>,
    /// The active preset was edited; reload it for the next reply.
    pub edited_active: bool,
    /// A last message from the screen, shown back in the chat.
    pub note: Option<(String, bool)>,
}

struct Tui {
    services: Arc<Services>,
    cfg: Input,
    provider: Option<&'static dyn Provider>,
    items: Vec<Item>,
    sel: usize,
    /// A first `g` was typed on a list, waiting for `gg`.
    pending_g: bool,
    scroll: usize,
    page: usize,
    rows_rect: Rect,
    active_id: Option<String>,
    note: Option<(String, bool)>,
    confirm: Option<String>,
    edit: Option<PresetScreen>,
    saved_preset: Option<preset::Preset>,
    preset_discard_armed: bool,
    edit_rows_rect: Rect,
    block_edit: Option<BlockEdit>,
    text_edit: Option<TextBox>,
    quit: bool,
    activated: Option<String>,
    edited_active: bool,
    /// The pointer position from the last mouse event, for hover highlights.
    hover: Option<Position>,
    /// Active chat character `(effective id, name)`, if any.
    character: Option<(i64, String)>,
}

impl Tui {
    fn is_active_id(&self, id: &str) -> bool {
        match self.active_id.as_deref() {
            None | Some(preset::NONE_ID) => id == preset::NONE_ID,
            Some(a) => a == id,
        }
    }

    fn rebuild_list(&mut self) {
        let root = self.services.root();
        let active = root.presets_dir().and_then(|d| preset::active_id_in(&d));
        let mut items = vec![Item {
            key: NEW_PRESET_KEY.to_string(),
            label: "+ new preset".to_string(),
            detail: String::new(),
            current: false,
            deletable: false,
            editable: false,
        }];
        if let Some(dir) = root.presets_dir() {
            if let Some(none) = preset::load_in(&dir, preset::NONE_ID) {
                let enabled = none.ordered_blocks().iter().filter(|(_, e)| *e).count();
                items.push(Item {
                    label: none.name.clone(),
                    detail: format!(
                        "{} blocks \u{b7} {} on \u{b7} built-in",
                        none.prompts.len(),
                        enabled
                    ),
                    current: active.is_none() || active.as_deref() == Some(preset::NONE_ID),
                    deletable: false,
                    editable: true,
                    key: preset::NONE_ID.to_string(),
                });
            }
        }
        for p in preset::list_cached_in(&root).iter() {
            let enabled = p.ordered_blocks().iter().filter(|(_, e)| *e).count();
            let errors = preset::lint_errors(&preset::lint(p));
            items.push(Item {
                label: p.name.clone(),
                detail: format!(
                    "{} blocks \u{b7} {} on{}",
                    p.prompts.len(),
                    enabled,
                    if errors > 0 {
                        format!(" \u{b7} {errors} lint error(s)")
                    } else {
                        String::new()
                    }
                ),
                current: active.as_deref() == Some(p.id.as_str()),
                deletable: true,
                editable: true,
                key: p.id.clone(),
            });
        }
        self.active_id = active;
        self.items = items;
        let len = self.items.len();
        if len == 0 {
            self.sel = 0;
        } else if self.sel >= len {
            self.sel = len - 1;
        }
    }

    fn select_key(&mut self, key: &str) -> bool {
        if let Some(i) = self.items.iter().position(|i| i.key == key) {
            self.sel = i;
            true
        } else {
            false
        }
    }

    fn select_current(&mut self) {
        let cur = self.items.iter().position(|i| i.current);
        crate::tui::select_current_index(self.items.len(), &mut self.sel, cur);
    }

    fn selected_item(&self) -> Option<&Item> {
        self.items.get(self.sel)
    }

    fn move_by(&mut self, d: isize) {
        crate::tui::move_selection(self.items.len(), &mut self.sel, d);
    }
}

/// The `/presets` manager as a screen state: owned by the main loop, which
/// draws it and routes terminal events to it; generation and ticks keep
/// flowing behind it.
pub(crate) struct PresetsScreen {
    t: Tui,
    /// A mouse press landed in a text input (phone keyboard handoff).
    tap_keyboard: bool,
}

impl PresetsScreen {
    pub fn new(
        services: Arc<Services>,
        cfg: &Input,
        provider: Option<&'static dyn Provider>,
        character: Option<(i64, String)>,
    ) -> PresetsScreen {
        let mut input = Input::default();
        input.copy_config(cfg);
        let mut t = Tui {
            services,
            cfg: input,
            provider,
            items: Vec::new(),
            sel: 0,
            pending_g: false,
            scroll: 0,
            page: 10,
            rows_rect: Rect::default(),
            active_id: None,
            note: None,
            confirm: None,
            edit: None,
            saved_preset: None,
            preset_discard_armed: false,
            edit_rows_rect: Rect::default(),
            block_edit: None,
            text_edit: None,
            quit: false,
            activated: None,
            edited_active: false,
            hover: None,
            character,
        };
        t.rebuild_list();
        t.select_current();
        PresetsScreen {
            t,
            tap_keyboard: false,
        }
    }

    pub fn exit(&self) -> PresetExit {
        PresetExit {
            activated: self.t.activated.clone(),
            edited_active: self.t.edited_active,
            note: self.t.note.clone(),
        }
    }

    pub fn is_done(&self) -> bool {
        self.t.quit
    }

    /// Whether a mouse press hit a text input since the last check.
    pub fn take_tap_keyboard(&mut self) -> bool {
        std::mem::take(&mut self.tap_keyboard)
    }

    pub fn draw(&mut self, f: &mut Frame) {
        draw(f, &mut self.t);
    }

    /// Handle one terminal event; returns text the loop should copy to the
    /// clipboard (from vim yanks in an editor).
    pub async fn on_event(&mut self, ev: Event) -> Option<String> {
        self.tap_keyboard = false;
        if let Event::Mouse(m) = &ev {
            let tap = if let Some(tb) = &self.t.text_edit {
                multi_edit_tap_text(&tb.m, m)
            } else if let Some(screen) = &self.t.edit {
                screen.filtering
                    && matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                    && screen.filter_rect.contains(Position::new(m.column, m.row))
            } else {
                false
            };
            if tap {
                self.tap_keyboard = true;
            }
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k).await,
            Event::Mouse(m) => self.on_mouse(m).await,
            Event::Paste(s) => {
                if let Some(tb) = self.t.text_edit.as_mut() {
                    if tb.m.input.mode == Mode::Command {
                        return None;
                    }
                    let text = s.replace("\r\n", "\n").replace('\r', "\n");
                    if tb.m.single {
                        let one: String = text
                            .chars()
                            .map(|c| if c == '\n' { ' ' } else { c })
                            .filter(|c| !c.is_control())
                            .collect();
                        tb.m.input.paste_text(&one);
                        tb.m.sanitize_numeric();
                    } else {
                        tb.m.input.paste_text(&text);
                    }
                }
                None
            }
            _ => None,
        }
    }

    async fn on_key(&mut self, k: KeyEvent) -> Option<String> {
        if self.t.quit {
            return None;
        }
        if self.t.text_edit.is_some() {
            return self.text_key(k);
        }
        if self.t.block_edit.is_some() {
            return self.block_page_key(k).await;
        }
        if self.t.edit.is_some() {
            if self
                .t
                .edit
                .as_ref()
                .is_some_and(|e| e.kind == PresetScreenKind::Form)
            {
                return self.form_page_key(k).await;
            }
            return self.pages_key(k).await;
        }
        self.list_key(k).await
    }

    async fn on_mouse(&mut self, m: MouseEvent) -> Option<String> {
        if self.t.quit {
            return None;
        }
        self.t.hover = Some(Position::new(m.column, m.row));
        if matches!(m.kind, MouseEventKind::Moved) {
            return None;
        }
        if let Some(tb) = self.t.text_edit.as_mut() {
            crate::fmttui::multi_edit_mouse(&mut tb.m, m);
            return tb.m.clipboard.take();
        }
        if let Some(be) = self.t.block_edit.as_mut() {
            match m.kind {
                MouseEventKind::ScrollUp => be.sel = be.sel.saturating_sub(1),
                MouseEventKind::ScrollDown => {
                    be.sel = (be.sel + 1).min(BLOCK_FIELDS.len() - 1);
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    let pos = Position::new(m.column, m.row);
                    if be.rows_rect.contains(pos) {
                        let idx = be.scroll + (m.row - be.rows_rect.y) as usize;
                        if idx < BLOCK_FIELDS.len() {
                            be.sel = idx;
                            be.note = None;
                        }
                    }
                }
                _ => {}
            }
            return None;
        }
        if let Some(edit) = self.t.edit.as_mut() {
            match m.kind {
                MouseEventKind::ScrollUp => {
                    edit.sel = edit.sel.saturating_sub(3);
                }
                MouseEventKind::ScrollDown => {
                    edit.sel = edit.sel.saturating_add(3);
                }
                MouseEventKind::Down(MouseButton::Left)
                    if edit.kind == PresetScreenKind::Form
                        && self
                            .t
                            .edit_rows_rect
                            .contains(Position::new(m.column, m.row)) =>
                {
                    let idx = edit.scroll + (m.row - self.t.edit_rows_rect.y) as usize;
                    if idx < PRESET_FIELDS.len() {
                        edit.sel = idx;
                        edit.note = None;
                    }
                }
                _ => {}
            }
            return None;
        }
        match m.kind {
            MouseEventKind::ScrollUp => self.t.move_by(-3),
            MouseEventKind::ScrollDown => self.t.move_by(3),
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = Position::new(m.column, m.row);
                if self.t.rows_rect.contains(pos) {
                    let idx = self.t.scroll + (m.row - self.t.rows_rect.y) as usize;
                    if idx < self.t.items.len() {
                        self.t.sel = idx;
                        self.t.confirm = None;
                        self.list_choose().await;
                    }
                }
            }
            _ => {}
        }
        None
    }

    // ------------------------------------------------------------------ list

    async fn list_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if let Some(key) = self.t.confirm.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                self.delete_preset(&key).await;
            }
            return None;
        }
        self.t.note = None;
        match list_jump(&mut self.t.pending_g, &k, self.t.cfg.vim_enabled()) {
            ListJump::Pending => return None,
            ListJump::First => {
                self.t.sel = 0;
                return None;
            }
            ListJump::Last => {
                self.t.sel = self.t.items.len().saturating_sub(1);
                return None;
            }
            ListJump::None => {}
        }
        let page = self.t.page.max(1) as isize;
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => self.t.quit = true,
            KeyCode::Char('c') if ctrl => self.t.quit = true,
            KeyCode::Enter => self.list_choose().await,
            KeyCode::Up => self.t.move_by(-1),
            KeyCode::Down => self.t.move_by(1),
            KeyCode::Char('p') if ctrl => self.t.move_by(-1),
            KeyCode::Char('n') if ctrl => self.t.move_by(1),
            KeyCode::Char('k') if !ctrl && !alt => self.t.move_by(-1),
            KeyCode::Char('j') if !ctrl && !alt => self.t.move_by(1),
            KeyCode::PageUp => self.t.move_by(-page),
            KeyCode::PageDown => self.t.move_by(page),
            KeyCode::Home => self.t.sel = 0,
            KeyCode::End => self.t.sel = self.t.items.len().saturating_sub(1),
            KeyCode::Char('d') if !ctrl && !alt => {
                if let Some(item) = self.t.selected_item() {
                    if item.deletable {
                        self.t.confirm = Some(item.key.clone());
                    }
                }
            }
            KeyCode::Char('e') if !ctrl && !alt => {
                if let Some(item) = self.t.selected_item() {
                    if item.editable {
                        let id = item.key.clone();
                        self.open_edit(&id);
                    }
                }
            }
            _ => {}
        }
        None
    }

    async fn list_choose(&mut self) {
        let Some(item) = self.t.selected_item().cloned() else {
            return;
        };
        if item.key == NEW_PRESET_KEY {
            self.open_new_form();
        } else {
            self.t.activated = Some(item.key);
            self.t.quit = true;
        }
    }

    async fn delete_preset(&mut self, id: &str) {
        if id == preset::NONE_ID {
            self.t.note = Some((
                "the built-in none preset cannot be deleted".to_string(),
                true,
            ));
            return;
        }
        if self.t.active_id.as_deref() == Some(id) {
            self.t.note = Some((
                "that preset is in use \u{2014} switch to another one (or none) first".to_string(),
                true,
            ));
            return;
        }
        let old_sel = self.t.sel;
        match preset::remove_async(&self.t.services, id).await {
            Ok(()) => {
                self.t.rebuild_list();
                self.t.sel = old_sel.min(self.t.items.len().saturating_sub(1));
                self.t.note = Some((format!("deleted preset {id}"), false));
            }
            Err(e) => {
                self.t.note = Some((format!("{:#}", e), true));
            }
        }
    }

    // ------------------------------------------------------------------ edit

    fn open_edit(&mut self, id: &str) {
        let root = self.t.services.root();
        let Some(dir) = root.presets_dir() else {
            self.t.note = Some(("no config directory on this system".to_string(), true));
            return;
        };
        let Some(p) = preset::load_in(&dir, id) else {
            self.t.note = Some((format!("no preset '{id}'"), true));
            return;
        };
        let mut screen = PresetScreen::new(PresetScreenKind::Form);
        screen.preset_id = Some(id.to_string());
        screen.character_id = self.t.character.as_ref().map(|(id, _)| *id);
        screen.character_name = self.t.character.as_ref().map(|(_, name)| name.clone());
        screen.order_group = p.chosen_order_index_for(screen.character_id).unwrap_or(0);
        screen.preset = Some(p.clone());
        self.t.saved_preset = Some(p);
        self.t.preset_discard_armed = false;
        self.t.edit_rows_rect = Rect::default();
        self.t.edit = Some(screen);
        self.t.block_edit = None;
        self.t.text_edit = None;
        self.t.confirm = None;
        self.t.note = None;
    }

    fn open_new_form(&mut self) {
        let p = preset::Preset::starter();
        let mut screen = PresetScreen::new(PresetScreenKind::Form);
        screen.preset_id = None;
        screen.character_id = self.t.character.as_ref().map(|(id, _)| *id);
        screen.character_name = self.t.character.as_ref().map(|(_, name)| name.clone());
        screen.order_group = p.chosen_order_index_for(screen.character_id).unwrap_or(0);
        screen.preset = Some(p.clone());
        self.t.saved_preset = Some(p);
        self.t.preset_discard_armed = false;
        self.t.edit_rows_rect = Rect::default();
        self.t.edit = Some(screen);
        self.t.block_edit = None;
        self.t.text_edit = None;
        self.t.confirm = None;
        self.t.note = None;
    }

    fn preset_dirty(&self) -> bool {
        match (
            self.t.edit.as_ref().and_then(|e| e.preset.as_ref()),
            self.t.saved_preset.as_ref(),
        ) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        }
    }

    async fn switch_tab(&mut self, index: usize) -> bool {
        let Some(mut screen) = self.t.edit.take() else {
            return false;
        };
        let target = PresetScreenKind::at_tab(index);
        if screen.kind == target {
            self.t.edit = Some(screen);
            return true;
        }
        if screen.kind == PresetScreenKind::Form && self.preset_dirty() {
            self.t.edit = Some(screen);
            self.save_form().await;
            if self.preset_dirty() {
                return false;
            }
            let Some(s) = self.t.edit.take() else {
                return false;
            };
            screen = s;
        }
        screen.kind = target;
        screen.sel = 0;
        screen.scroll = 0;
        screen.filter.clear();
        screen.filtering = false;
        screen.confirm_delete = None;
        screen.note = None;
        self.t.edit = Some(screen);
        true
    }

    fn move_form_sel(&mut self, d: isize) {
        let Some(edit) = self.t.edit.as_mut() else {
            return;
        };
        let n = PRESET_FIELDS.len() as isize;
        edit.sel = (edit.sel as isize + d).clamp(0, n - 1) as usize;
        edit.scroll = edit.scroll.min(edit.sel);
    }

    fn set_form_sel(&mut self, i: usize) {
        if let Some(edit) = self.t.edit.as_mut() {
            edit.sel = i.min(PRESET_FIELDS.len() - 1);
            edit.scroll = edit.scroll.min(edit.sel);
        }
    }

    fn adjust_form_pick(&mut self, d: i64) {
        let Some(edit) = self.t.edit.as_mut() else {
            return;
        };
        let f = PRESET_FIELDS[edit.sel.min(PRESET_FIELDS.len() - 1)];
        if let Some(p) = edit.preset.as_mut() {
            f.step(p, d);
        }
    }

    async fn form_page_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match list_jump(&mut self.t.pending_g, &k, self.t.cfg.vim_enabled()) {
            ListJump::Pending => return None,
            ListJump::First => {
                self.set_form_sel(0);
                return None;
            }
            ListJump::Last => {
                self.set_form_sel(PRESET_FIELDS.len() - 1);
                return None;
            }
            ListJump::None => {}
        }
        if ctrl {
            return match k.code {
                KeyCode::Char('c') => {
                    self.t.quit = true;
                    None
                }
                KeyCode::Char('s') => {
                    self.save_form().await;
                    None
                }
                _ => None,
            };
        }
        if alt {
            return None;
        }
        if let Some(edit) = self.t.edit.as_mut() {
            edit.note = None;
        }
        let was_armed = std::mem::replace(&mut self.t.preset_discard_armed, false);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if self.preset_dirty() && !was_armed {
                    self.t.preset_discard_armed = true;
                    if let Some(edit) = self.t.edit.as_mut() {
                        edit.note = Some((
                            "unsaved changes: Esc again discards, Ctrl+S saves".to_string(),
                            true,
                        ));
                    }
                    return None;
                }
                let dirty = self.preset_dirty();
                self.close_edit_to_list(dirty);
                None
            }
            KeyCode::Tab => {
                self.switch_tab(1).await;
                None
            }
            KeyCode::BackTab => {
                self.switch_tab(3).await;
                None
            }
            KeyCode::Char(c @ '1'..='4') => {
                self.switch_tab(c as usize - '1' as usize).await;
                None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_form_sel(-1);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_form_sel(1);
                None
            }
            KeyCode::PageUp => {
                let page = self.t.edit.as_ref().map(|e| e.page.max(1)).unwrap_or(10) as isize;
                self.move_form_sel(-page);
                None
            }
            KeyCode::PageDown => {
                let page = self.t.edit.as_ref().map(|e| e.page.max(1)).unwrap_or(10) as isize;
                self.move_form_sel(page);
                None
            }
            KeyCode::Home => {
                self.set_form_sel(0);
                None
            }
            KeyCode::End => {
                self.set_form_sel(PRESET_FIELDS.len() - 1);
                None
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.adjust_form_pick(-1);
                None
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.adjust_form_pick(1);
                None
            }
            KeyCode::Char('s') => {
                self.save_form().await;
                None
            }
            KeyCode::Enter => {
                let f = self
                    .t
                    .edit
                    .as_ref()
                    .map(|e| PRESET_FIELDS[e.sel.min(PRESET_FIELDS.len() - 1)])?;
                let locked = self
                    .t
                    .edit
                    .as_ref()
                    .and_then(|e| e.preset.as_ref())
                    .is_some_and(|p| f.locked(p));
                if locked {
                    if let Some(edit) = self.t.edit.as_mut() {
                        edit.note = Some((
                            "the built-in none preset cannot be renamed".to_string(),
                            true,
                        ));
                    }
                } else if f.is_pick() {
                    self.adjust_form_pick(1);
                } else {
                    self.start_text_edit(EditTarget::Preset(f));
                }
                None
            }
            _ => None,
        }
    }

    async fn block_page_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let jump = list_jump(&mut self.t.pending_g, &k, self.t.cfg.vim_enabled());
        if jump == ListJump::Pending {
            return None;
        }
        if matches!(jump, ListJump::First | ListJump::Last) {
            if let Some(be) = self.t.block_edit.as_mut() {
                be.sel = if jump == ListJump::First {
                    0
                } else {
                    BLOCK_FIELDS.len().saturating_sub(1)
                };
                be.note = None;
            }
            return None;
        }
        if ctrl {
            return match k.code {
                KeyCode::Char('c') => {
                    self.t.quit = true;
                    None
                }
                KeyCode::Char('s') => {
                    self.save_block().await;
                    None
                }
                _ => None,
            };
        }
        if alt {
            return None;
        }
        let mut edit_field: Option<BlockField> = None;
        let mut save = false;
        let mut close = false;
        let mut discarded = false;
        {
            let be = self.t.block_edit.as_mut()?;
            be.note = None;
            let was_armed = std::mem::replace(&mut be.discard_armed, false);
            let n = BLOCK_FIELDS.len();
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    if be.draft != be.saved && !was_armed {
                        be.discard_armed = true;
                        be.note = Some((
                            "unsaved changes: Esc again discards, Ctrl+S saves".to_string(),
                            true,
                        ));
                    } else {
                        discarded = be.draft != be.saved;
                        close = true;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => be.sel = be.sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => be.sel = (be.sel + 1).min(n - 1),
                KeyCode::PageUp => be.sel = be.sel.saturating_sub(6),
                KeyCode::PageDown => be.sel = (be.sel + 6).min(n - 1),
                KeyCode::Home => be.sel = 0,
                KeyCode::End => be.sel = n - 1,
                KeyCode::Left | KeyCode::Char('h') => {
                    let f = BLOCK_FIELDS[be.sel.min(n - 1)];
                    if f.is_pick() {
                        f.step(&mut be.draft, -1);
                    }
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    let f = BLOCK_FIELDS[be.sel.min(n - 1)];
                    if f.is_pick() {
                        f.step(&mut be.draft, 1);
                    }
                }
                KeyCode::Enter => {
                    let f = BLOCK_FIELDS[be.sel.min(n - 1)];
                    if f.is_pick() {
                        f.step(&mut be.draft, 1);
                    } else {
                        edit_field = Some(f);
                    }
                }
                KeyCode::Char('s') => save = true,
                _ => {}
            }
        }
        if close {
            self.close_block_form(discarded);
            return None;
        }
        if save {
            self.save_block().await;
            return None;
        }
        if let Some(f) = edit_field {
            self.start_text_edit(EditTarget::Block(f));
        }
        None
    }

    fn start_text_edit(&mut self, target: EditTarget) {
        let (text, single) = match target {
            EditTarget::Preset(f) => {
                let Some(p) = self.t.edit.as_ref().and_then(|e| e.preset.as_ref()) else {
                    return;
                };
                if f.locked(p) {
                    if let Some(edit) = self.t.edit.as_mut() {
                        edit.note = Some((
                            "the built-in none preset cannot be renamed".to_string(),
                            true,
                        ));
                    }
                    return;
                }
                (f.raw(p), f.single())
            }
            EditTarget::Block(f) => {
                let Some(be) = self.t.block_edit.as_ref() else {
                    return;
                };
                (f.raw(&be.draft), f.single())
            }
        };
        let mut m = MultiEdit::open(&self.t.cfg, text.clone(), single);
        // Block injection depth is a whole number, 0 or more; injection
        // order may go negative. Both are digits only (plus order's `-`).
        m.set_numeric(match target {
            EditTarget::Block(BlockField::Depth) => Some(NumericKind::UnsignedInt),
            EditTarget::Block(BlockField::Order) => Some(NumericKind::SignedInt),
            _ => None,
        });
        m.hint = Some(if single {
            "Enter accept  Esc cancel"
        } else {
            "Ctrl+S accept  :w accept  Esc leaves INSERT, then cancels"
        });
        if single && text.is_empty() {
            m.input.enter_insert();
        }
        if let Some(edit) = self.t.edit.as_mut() {
            edit.note = None;
        }
        if let Some(be) = self.t.block_edit.as_mut() {
            be.note = None;
        }
        self.t.text_edit = Some(TextBox { m, target });
    }

    fn text_key(&mut self, k: KeyEvent) -> Option<String> {
        let mut tb = self.t.text_edit.take()?;
        let end = multi_edit_key(&mut tb.m, k);
        let clip = tb.m.clipboard.take();
        let target = tb.target;
        match end {
            EditEnd::Keep => {
                self.t.text_edit = Some(tb);
            }
            EditEnd::Cancel => {
                self.t.text_edit = None;
            }
            EditEnd::Accept(text) => match self.apply_text_target(target, &text) {
                Ok(()) => {}
                Err(e) => {
                    tb.m.note = Some((e, true));
                    self.t.text_edit = Some(tb);
                }
            },
        }
        clip
    }

    fn apply_text_target(&mut self, target: EditTarget, text: &str) -> Result<(), String> {
        match target {
            EditTarget::Preset(f) => {
                let edit = self
                    .t
                    .edit
                    .as_mut()
                    .ok_or_else(|| "no preset open".to_string())?;
                let p = edit
                    .preset
                    .as_mut()
                    .ok_or_else(|| "no preset open".to_string())?;
                f.set(p, text)?;
                if let Some(edit) = self.t.edit.as_mut() {
                    edit.note = None;
                }
                self.t.preset_discard_armed = false;
            }
            EditTarget::Block(f) => {
                let be = self
                    .t
                    .block_edit
                    .as_mut()
                    .ok_or_else(|| "no block open".to_string())?;
                f.set(&mut be.draft, text)?;
                if let Some(be) = self.t.block_edit.as_mut() {
                    be.note = None;
                    be.discard_armed = false;
                }
            }
        }
        Ok(())
    }

    fn close_edit_to_list(&mut self, dirty: bool) {
        let keep_id = self.t.edit.as_ref().and_then(|e| e.preset_id.clone());
        self.t.edit = None;
        self.t.block_edit = None;
        self.t.text_edit = None;
        self.t.saved_preset = None;
        self.t.preset_discard_armed = false;
        self.t.rebuild_list();
        if let Some(id) = keep_id {
            if !self.t.select_key(&id) {
                self.t.select_current();
            }
        } else {
            self.t.select_current();
        }
        if dirty {
            self.t.note = Some(("preset: changes discarded".to_string(), false));
        }
    }

    fn close_block_form(&mut self, dirty: bool) {
        self.t.block_edit = None;
        if let Some(edit) = self.t.edit.as_mut() {
            edit.note = if dirty {
                Some(("preset block: changes discarded".to_string(), false))
            } else {
                None
            };
        }
    }

    async fn save_form(&mut self) {
        let Some(mut edit) = self.t.edit.take() else {
            return;
        };
        let Some(mut p) = edit.preset.take() else {
            self.t.edit = Some(edit);
            return;
        };
        let builtin = edit.preset_id.as_deref() == Some(preset::NONE_ID)
            || p.id == preset::NONE_ID;
        let name = if builtin {
            "none".to_string()
        } else {
            p.name.trim().to_string()
        };
        if name.is_empty() {
            edit.note = Some(("give the preset a name".to_string(), true));
            edit.sel = 0;
            edit.scroll = 0;
            edit.preset = Some(p);
            self.t.edit = Some(edit);
            return;
        }
        p.set_name(name.clone());
        let root = self.t.services.root();
        let Some(dir) = root.presets_dir() else {
            edit.note = Some(("no config directory on this system".to_string(), true));
            edit.preset = Some(p);
            self.t.edit = Some(edit);
            return;
        };
        let updated_id: String;
        let saved: preset::Preset;
        match edit.preset_id.clone() {
            Some(id) => {
                p.id = id.clone();
                if let Err(e) = preset::save_async(&self.t.services, &p).await {
                    edit.note = Some((format!("{:#}", e), true));
                    edit.preset = Some(p);
                    self.t.edit = Some(edit);
                    return;
                }
                updated_id = id;
                saved = p;
            }
            None => {
                let saved_id = match preset::import_in(&dir, p.clone(), false) {
                    Ok(crate::persona::Imported::Added(id))
                    | Ok(crate::persona::Imported::Updated(id)) => id,
                    Ok(crate::persona::Imported::Skipped(_)) => {
                        edit.note =
                            Some(("an identical preset is already saved".to_string(), true));
                        edit.preset = Some(p);
                        self.t.edit = Some(edit);
                        return;
                    }
                    Err(e) => {
                        edit.note = Some((format!("{:#}", e), true));
                        edit.preset = Some(p);
                        self.t.edit = Some(edit);
                        return;
                    }
                };
                updated_id = saved_id.clone();
                saved = preset::load_in(&dir, &saved_id).unwrap_or_else(|| {
                    let mut q = p;
                    q.id = saved_id;
                    q
                });
            }
        }
        edit.preset_id = Some(updated_id.clone());
        edit.preset = Some(saved.clone());
        edit.note = Some((format!("saved preset {name}"), false));
        self.t.saved_preset = Some(saved);
        self.t.preset_discard_armed = false;
        if self.t.is_active_id(&updated_id) {
            self.t.edited_active = true;
        }
        self.t.edit = Some(edit);
    }

    async fn save_block(&mut self) {
        let Some(mut edit) = self.t.edit.take() else {
            return;
        };
        let Some(mut be) = self.t.block_edit.take() else {
            self.t.edit = Some(edit);
            return;
        };
        let role = be.draft.role.trim().to_string();
        if !matches!(role.as_str(), "system" | "user" | "assistant") {
            be.note = Some((
                format!("unknown role '{role}' (expected system, user or assistant)"),
                true,
            ));
            self.t.block_edit = Some(be);
            self.t.edit = Some(edit);
            return;
        }
        let backup = edit.preset.clone();
        let found = match edit.preset.as_mut() {
            Some(p) => match p.block_mut(&be.identifier) {
                Some(block) => {
                    block.name = be.draft.name.trim().to_string();
                    block.content = be.draft.content.clone();
                    block.role = role;
                    block.injection_position = if be.draft.injection_position == 1 {
                        1
                    } else {
                        0
                    };
                    block.injection_depth = be
                        .draft
                        .injection_depth
                        .clamp(0, preset::MAX_INJECTION_DEPTH as i64);
                    block.injection_order = be.draft.injection_order;
                    block.injection_trigger = be.draft.injection_trigger.clone();
                    true
                }
                None => false,
            },
            None => false,
        };
        if !found {
            be.note = Some(("that block is gone".to_string(), true));
            self.t.block_edit = Some(be);
            self.t.edit = Some(edit);
            return;
        }
        if let Some(p) = edit.preset.as_ref() {
            if let Err(e) = preset::save_async(&self.t.services, p).await {
                edit.preset = backup;
                be.note = Some((format!("{:#}", e), true));
                self.t.block_edit = Some(be);
                self.t.edit = Some(edit);
                return;
            }
        }
        if let Some(id) = edit.preset_id.clone() {
            if self.t.is_active_id(&id) {
                self.t.edited_active = true;
            }
        }
        be.saved = be.draft.clone();
        be.note = Some(("saved block".to_string(), false));
        be.discard_armed = false;
        self.t.saved_preset = edit.preset.clone();
        self.t.block_edit = Some(be);
        self.t.edit = Some(edit);
    }

    async fn save_screen_preset(&mut self, screen: &PresetScreen) -> Result<(), String> {
        let Some(p) = screen.preset.as_ref() else {
            return Err("no preset open".to_string());
        };
        preset::save_async(&self.t.services, p)
            .await
            .map_err(|e| format!("{:#}", e))?;
        if let Some(id) = screen.preset_id.as_deref() {
            if self.t.is_active_id(id) {
                self.t.edited_active = true;
            }
        }
        Ok(())
    }

    async fn mutate_screen_preset(
        &mut self,
        screen: &mut PresetScreen,
        f: impl FnOnce(&mut preset::Preset),
    ) -> Result<(), String> {
        let backup = screen.preset.clone();
        let Some(p) = screen.preset.as_mut() else {
            return Err("no preset open".to_string());
        };
        f(p);
        match self.save_screen_preset(screen).await {
            Ok(()) => {
                self.t.saved_preset = screen.preset.clone();
                Ok(())
            }
            Err(e) => {
                screen.preset = backup;
                Err(e)
            }
        }
    }

    async fn open_block_form(&mut self, identifier: &str) {
        let block = {
            let Some(edit) = self.t.edit.as_mut() else {
                return;
            };
            let Some(p) = edit.preset.as_ref() else {
                return;
            };
            let Some(block) = p.block(identifier) else {
                return;
            };
            let edit_allowed = matches!(
                identifier,
                "charDescription"
                    | "charPersonality"
                    | "scenario"
                    | "personaDescription"
                    | "worldInfoBefore"
                    | "worldInfoAfter"
            ) || !block.marker;
            if !edit_allowed {
                edit.note = Some((
                    "a marker: filled from the card, persona and chat".to_string(),
                    false,
                ));
                return;
            }
            edit.note = None;
            block.clone()
        };
        self.t.block_edit = Some(BlockEdit {
            identifier: identifier.to_string(),
            draft: block.clone(),
            saved: block,
            sel: 0,
            scroll: 0,
            note: None,
            discard_armed: false,
            rows_rect: Rect::default(),
        });
    }

    fn block_rows(screen: &PresetScreen) -> Vec<String> {
        let Some(p) = screen.preset.as_ref() else {
            return Vec::new();
        };
        let filter = screen.filter.to_lowercase();
        let ordered = p.ordered_blocks_in_group(Some(screen.order_group));
        let in_order: std::collections::HashSet<&str> =
            ordered.iter().map(|(b, _)| b.identifier.as_str()).collect();
        let mut rows: Vec<&preset::PromptBlock> = ordered.iter().map(|(b, _)| *b).collect();
        for b in &p.prompts {
            if !in_order.contains(b.identifier.as_str()) {
                rows.push(b);
            }
        }
        rows.iter()
            .filter(|b| {
                filter.is_empty()
                    || b.name.to_lowercase().contains(&filter)
                    || b.identifier.to_lowercase().contains(&filter)
            })
            .map(|b| b.identifier.clone())
            .collect()
    }

    fn selected_block_id(&self, screen: &PresetScreen) -> Option<String> {
        Self::block_rows(screen).get(screen.sel).cloned()
    }

    async fn pages_key(&mut self, k: KeyEvent) -> Option<String> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let mut screen = self.t.edit.take()?;
        screen.note = None;
        let page = screen.page.max(1);

        if screen.confirm_delete.is_some() && !screen.filtering {
            let id = screen.confirm_delete.take().unwrap();
            let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'));
            if yes {
                let mut deleted = false;
                let res = self
                    .mutate_screen_preset(&mut screen, |p| {
                        deleted = p.delete_block(&id);
                    })
                    .await;
                match res {
                    Ok(()) if deleted => {
                        screen.note = Some(("block deleted".to_string(), false));
                    }
                    Ok(()) => {
                        screen.note = Some(("that block cannot be deleted".to_string(), true))
                    }
                    Err(e) => screen.note = Some((e, true)),
                }
            }
            self.t.edit = Some(screen);
            return None;
        }

        if screen.filtering {
            match k.code {
                KeyCode::Char(c) if !ctrl && !alt => screen.filter.push(c),
                KeyCode::Backspace => {
                    screen.filter.pop();
                }
                KeyCode::Enter | KeyCode::Esc => screen.filtering = false,
                KeyCode::Down => screen.sel = screen.sel.saturating_add(1),
                KeyCode::Up => screen.sel = screen.sel.saturating_sub(1),
                _ => {}
            }
            self.t.edit = Some(screen);
            return None;
        }

        let jump = list_jump(&mut self.t.pending_g, &k, self.t.cfg.vim_enabled());
        if jump == ListJump::Pending {
            self.t.edit = Some(screen);
            return None;
        }
        // The edit session's pages: Tab / Shift+Tab, ← / → (or h / l) and
        // 1–4 switch pages, like `/prompt`.
        let tab_to: Option<usize> = match k.code {
            KeyCode::Tab | KeyCode::Right if !ctrl => Some((screen.kind.tab_index() + 1) % 4),
            KeyCode::BackTab | KeyCode::Left if !ctrl => Some((screen.kind.tab_index() + 3) % 4),
            KeyCode::Char('l') if !ctrl && !alt => Some((screen.kind.tab_index() + 1) % 4),
            KeyCode::Char('h') if !ctrl && !alt => Some((screen.kind.tab_index() + 3) % 4),
            KeyCode::Char(c @ '1'..='4') if !ctrl && !alt => Some(c as usize - '1' as usize),
            _ => None,
        };
        if let Some(idx) = tab_to {
            self.t.edit = Some(screen);
            self.switch_tab(idx).await;
            return None;
        }

        let mut close_to_form = false;
        let rows_len = match screen.kind {
            PresetScreenKind::Form => 0,
            PresetScreenKind::Blocks => {
                let n = Self::block_rows(&screen).len();
                match jump {
                    ListJump::First => screen.sel = 0,
                    ListJump::Last => screen.sel = usize::MAX,
                    ListJump::Pending | ListJump::None => {}
                }
                if matches!(jump, ListJump::First | ListJump::Last) {
                    // selection is clamped and scrolled below
                } else {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_form = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home if !ctrl => screen.sel = 0,
                    KeyCode::End if !ctrl => screen.sel = usize::MAX,
                    KeyCode::Char('c') if !ctrl && !alt => {
                        if let Some((cid, cname)) = self.t.character.clone() {
                            let mut idx = None;
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    idx = Some(p.add_order_group(cid));
                                })
                                .await
                            {
                                Ok(()) => {
                                    if let Some(i) = idx {
                                        screen.order_group = i;
                                        screen.sel = 0;
                                        screen.scroll = 0;
                                        screen.note = Some((
                                            format!("order: character {cname} ({cid})"),
                                            false,
                                        ));
                                    }
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        } else {
                            screen.note = Some(("no character in this chat".to_string(), true));
                        }
                    }
                    KeyCode::Char('[') | KeyCode::Char(']') if !ctrl && !alt => {
                        let n = screen
                            .preset
                            .as_ref()
                            .map(|p| p.prompt_order.len())
                            .unwrap_or(0);
                        if n > 0 {
                            let dir = if k.code == KeyCode::Char(']') { 1 } else { -1 };
                            screen.order_group =
                                (screen.order_group as i64 + dir).rem_euclid(n as i64) as usize;
                            screen.sel = 0;
                            screen.scroll = 0;
                            if let Some(p) = screen.preset.as_ref() {
                                let label = p
                                    .prompt_order
                                    .get(screen.order_group)
                                    .map(|g| g.label())
                                    .unwrap_or_default();
                                screen.note = Some((format!("order: {label}"), false));
                            }
                        }
                    }
                    KeyCode::Char('/') if !ctrl && !alt => screen.filtering = true,
                    KeyCode::Char(' ') | KeyCode::Enter if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            // Not in the order at all counts as off: Space enables it.
                            let now = screen
                                .preset
                                .as_ref()
                                .and_then(|p| {
                                    p.ordered_blocks_in_group(Some(screen.order_group))
                                        .iter()
                                        .find(|(b, _)| b.identifier == id)
                                        .map(|(_, e)| *e)
                                })
                                .unwrap_or(false);
                            let group = Some(screen.order_group);
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.set_block_enabled_in_group(group, &id, !now);
                                })
                                .await
                            {
                                Ok(()) => {
                                    screen.note = Some((
                                        if now { "block off" } else { "block on" }.to_string(),
                                        false,
                                    ));
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Char('e') if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            self.t.edit = Some(screen);
                            self.open_block_form(&id).await;
                            return None;
                        }
                    }
                    KeyCode::Up if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            let group = Some(screen.order_group);
                            let mut moved = false;
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    moved = p.move_block_in_group(group, &id, -1);
                                })
                                .await
                            {
                                Ok(()) if moved => screen.sel = screen.sel.saturating_sub(1),
                                Ok(()) => {
                                    screen.note = Some((
                                        "already at the start of this order".to_string(),
                                        false,
                                    ))
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Down if ctrl || alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            let group = Some(screen.order_group);
                            let mut moved = false;
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    moved = p.move_block_in_group(group, &id, 1);
                                })
                                .await
                            {
                                Ok(()) if moved => screen.sel = screen.sel.saturating_add(1),
                                Ok(()) => {
                                    screen.note = Some((
                                        "already at the end of this order".to_string(),
                                        false,
                                    ))
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    KeyCode::Char('a') if !ctrl && !alt => {
                        let mut new_id: Option<String> = None;
                        let group = Some(screen.order_group);
                        let res = self
                            .mutate_screen_preset(&mut screen, |p| {
                                new_id =
                                    Some(p.add_block_in_group(group, "New rule", "", "system"));
                            })
                            .await;
                        match res {
                            Ok(()) => {
                                if let Some(new_id) = new_id {
                                    self.t.edit = Some(screen);
                                    self.open_block_form(&new_id).await;
                                    return None;
                                }
                            }
                            Err(e) => screen.note = Some((e, true)),
                        }
                    }
                    KeyCode::Char('d') if !ctrl && !alt => {
                        if let Some(id) = self.selected_block_id(&screen) {
                            let is_system = screen
                                .preset
                                .as_ref()
                                .and_then(|p| p.block(&id))
                                .map(|b| b.system_prompt)
                                .unwrap_or(true);
                            if is_system {
                                screen.note =
                                    Some(("system prompts cannot be deleted".to_string(), true));
                            } else {
                                screen.confirm_delete = Some(id);
                            }
                        }
                    }
                    _ => {}
                }
                }
                n
            }
            PresetScreenKind::Vars => {
                let names: Vec<String> = screen
                    .preset
                    .as_ref()
                    .map(|p| {
                        p.dry_run_vars_for(screen.character_id)
                            .0
                            .iter()
                            .map(|(n, _)| n.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if matches!(jump, ListJump::First) {
                    screen.sel = 0;
                } else if matches!(jump, ListJump::Last) {
                    screen.sel = usize::MAX;
                } else {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_form = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home if !ctrl => screen.sel = 0,
                    KeyCode::End if !ctrl => screen.sel = usize::MAX,
                    KeyCode::Enter | KeyCode::Char(' ') if !ctrl && !alt => {
                        if let Some(name) = names.get(screen.sel).cloned() {
                            let cid = screen.character_id;
                            match self
                                .mutate_screen_preset(&mut screen, |p| {
                                    p.toggle_variable_for(&name, cid);
                                })
                                .await
                            {
                                Ok(()) => {
                                    screen.note = Some((format!("{name} flipped"), false));
                                }
                                Err(e) => screen.note = Some((e, true)),
                            }
                        }
                    }
                    _ => {}
                }
                }
                names.len()
            }
            PresetScreenKind::Lint => {
                if matches!(jump, ListJump::First) {
                    screen.sel = 0;
                } else if matches!(jump, ListJump::Last) {
                    screen.sel = usize::MAX;
                } else {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') if !ctrl && !alt => close_to_form = true,
                    KeyCode::Down | KeyCode::Char('j') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') if !ctrl && !alt => {
                        screen.sel = screen.sel.saturating_sub(1)
                    }
                    KeyCode::PageDown => screen.sel = screen.sel.saturating_add(page),
                    KeyCode::PageUp => screen.sel = screen.sel.saturating_sub(page),
                    KeyCode::Home if !ctrl => screen.sel = 0,
                    KeyCode::End if !ctrl => screen.sel = usize::MAX,
                    _ => {}
                }
                }
                screen
                    .preset
                    .as_ref()
                    .map(|p| preset::lint_full_for(p, self.t.provider, screen.character_id).len())
                    .unwrap_or(0)
            }
        };
        if rows_len > 0 && screen.sel >= rows_len {
            screen.sel = rows_len - 1;
        }
        if screen.sel < screen.scroll {
            screen.scroll = screen.sel;
        }
        if screen.sel >= screen.scroll + page {
            screen.scroll = screen.sel + 1 - page;
        }
        self.t.edit = Some(screen);
        if close_to_form {
            self.switch_tab(PresetScreenKind::Form.tab_index()).await;
        }
        None
    }
}

// ------------------------------------------------------------------- draw

fn draw(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    if area.width < 12 || area.height < 5 {
        let theme = theme::current();
        f.render_widget(
            Paragraph::new("too small").style(Style::default().fg(theme.muted)),
            area,
        );
        return;
    }
    let hover = t.hover;
    if let Some(edit) = t.edit.as_mut() {
        if let Some(be) = t.block_edit.as_mut() {
            draw_block_page(f, area, edit, be, hover);
        } else {
            let rows = edit.preset.as_ref().map(form_rows).unwrap_or_default();
            let provider = t.provider.map(|p| p as &dyn Provider);
            let r = crate::ui::draw_preset_screen(f, area, edit, None, provider, &rows, hover);
            edit.page = r.page;
            edit.sel = r.sel;
            edit.scroll = r.scroll;
            edit.filter_rect = r.filter_rect;
            t.edit_rows_rect = r.rows_rect;
        }
        if let Some(tb) = t.text_edit.as_mut() {
            let title = tb.target.title();
            // Multi-line fields (prompt formats, block content) edit
            // full-screen; one-line fields keep the modal window.
            if tb.m.single {
                draw_multi(f, area, title, &mut tb.m);
            } else {
                crate::fmttui::draw_multi_full(f, area, title, &mut tb.m);
            }
        }
        return;
    }
    draw_list(f, t);
}

fn draw_block_page(
    f: &mut Frame,
    area: Rect,
    edit: &PresetScreen,
    be: &mut BlockEdit,
    hover: Option<Position>,
) {
    let theme = theme::current();
    let preview_h = if area.height >= 18 { 4u16 } else { 0 };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(preview_h),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    let preset_name = edit.preset.as_ref().map(|p| p.name.as_str()).unwrap_or("");
    let shown = if preset_name.trim().is_empty() {
        "(new preset)"
    } else {
        preset_name
    };
    let block_title = if be.draft.name.trim().is_empty() {
        be.identifier.as_str()
    } else {
        be.draft.name.as_str()
    };
    let title = vec![
        Span::styled(
            " Presets",
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" / {shown}"), Style::default().fg(theme.muted)),
        Span::styled(
            format!(" / {block_title}"),
            Style::default().fg(theme.muted),
        ),
    ];
    render_status_line(
        f,
        chunks[0],
        title,
        Some(Span::styled(
            "preset block ",
            Style::default().fg(theme.muted),
        )),
    );

    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    be.rows_rect = inner;
    let rows = block_rows(&be.draft);
    let inner_h = inner.height as usize;
    let count = rows.len();
    be.sel = be.sel.min(count.saturating_sub(1));
    keep_row_visible(true, &mut be.scroll, be.sel, be.sel, count, inner_h);
    let end = (be.scroll + inner_h).min(count);
    let w = inner.width as usize;
    for (i, row) in rows
        .iter()
        .enumerate()
        .skip(be.scroll)
        .take(end.saturating_sub(be.scroll))
    {
        let text = fit_cols(&format!("  {row}"), w);
        let style = if i == be.sel {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let y = inner.y + (i - be.scroll) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let mut button = Button::row(Line::from(Span::styled(text, style)))
            .selected(i == be.sel)
            .hovered(is_hovered(row_rect, hover));
        button.render(f, row_rect);
    }

    if preview_h > 0 {
        let pv = Rect::new(
            chunks[3].x + 1,
            chunks[3].y,
            chunks[3].width.saturating_sub(2),
            chunks[3].height,
        );
        let empty = be.draft.content.trim().is_empty();
        let text = if empty {
            "(no content)".to_string()
        } else {
            be.draft.content.clone()
        };
        let style = Style::default().fg(if empty { theme.muted } else { theme.soft });
        let lines = if empty {
            vec![Line::from(Span::styled(text, style))]
        } else {
            crate::ui::text_preview_rows(&text, pv.width as usize, style, &[])
        };
        f.render_widget(Paragraph::new(lines), pv);
    }

    let footer = chunks[5];
    if let Some((msg, err)) = &be.note {
        let color = if *err { theme.error } else { theme.success };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            footer,
        );
    } else {
        let hints = " \u{2191}\u{2193} select \u{b7} Enter edit \u{b7} \u{2190}\u{2192} change \u{b7} Ctrl+S save \u{b7} Esc back";
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(hints, area.width as usize),
                Style::default().fg(theme.muted),
            )),
            footer,
        );
    }
}

fn draw_list(f: &mut Frame, t: &mut Tui) {
    let area = f.area();
    let theme = theme::current();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);

    let title = vec![Span::styled(
        " Presets",
        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
    )];
    let presets = t.items.iter().filter(|i| i.key != NEW_PRESET_KEY).count();
    let right_text = format!("{} preset{} ", presets, if presets == 1 { "" } else { "s" });
    render_status_line(
        f,
        chunks[0],
        title,
        Some(Span::styled(right_text, Style::default().fg(theme.muted))),
    );

    let inner = Rect::new(
        chunks[2].x + 1,
        chunks[2].y,
        chunks[2].width.saturating_sub(2),
        chunks[2].height,
    );
    t.rows_rect = inner;
    let h = inner.height as usize;
    t.page = h.max(1);
    let count = t.items.len();
    let sel = t.sel.min(count.saturating_sub(1));
    keep_row_visible(true, &mut t.scroll, sel, sel, count, h);
    let end = (t.scroll + h).min(count);
    let w = inner.width as usize;
    for i in t.scroll..end {
        let item = &t.items[i];
        let selected = i == sel;
        let star = if item.current { "* " } else { "" };
        let left = format!("  {star}{}", item.label);
        let left = fit_cols(&left, w);
        let used = cols_of(&left);
        let detail = if !item.detail.is_empty() && used + 4 < w {
            fit_cols(&format!("  {}", item.detail), w - used)
        } else {
            String::new()
        };
        let base = if selected {
            theme.menu_selected()
        } else {
            Style::default().fg(theme.fg)
        };
        let dim = Style::default().fg(theme.muted);
        let pad = " ".repeat(w.saturating_sub(used + cols_of(&detail)));
        let line = Line::from(vec![
            Span::styled(left, base),
            Span::styled(detail, dim),
            Span::raw(pad),
        ]);
        let y = inner.y + (i - t.scroll) as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let mut button = Button::row(line)
            .selected(selected)
            .hovered(is_hovered(row_rect, t.hover));
        button.render(f, row_rect);
    }

    let footer = chunks[4];
    if let Some(key) = &t.confirm {
        let shown = t
            .items
            .iter()
            .find(|i| i.key == *key)
            .map(|i| i.label.clone())
            .unwrap_or_else(|| key.clone());
        let text = format!(" Delete '{shown}'? y = yes, any other key = no ");
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(&text, area.width as usize),
                Style::default().fg(theme.error),
            )),
            footer,
        );
    } else if let Some((msg, err)) = &t.note {
        let color = if *err { theme.error } else { theme.success };
        f.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", fit_cols(msg, area.width.saturating_sub(2) as usize)),
                Style::default().fg(color),
            )),
            footer,
        );
    } else {
        let mut hints = String::from(" \u{2191}/\u{2193} move \u{b7} Enter choose");
        if let Some(item) = t.items.get(sel) {
            if item.editable {
                hints.push_str(" \u{b7} e edit");
            }
            if item.deletable {
                hints.push_str(" \u{b7} d delete");
            }
        }
        hints.push_str(" \u{b7} Esc close");
        f.render_widget(
            Paragraph::new(Span::styled(
                fit_cols(&hints, area.width as usize),
                Style::default().fg(theme.muted),
            )),
            footer,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_fields_preserve_whitespace_and_accept_st_values() {
        let mut p = preset::Preset::default();
        PresetField::ContinuePostfix.set(&mut p, " ").unwrap();
        assert_eq!(p.continue_postfix, " ");
        PresetField::ContinuePostfix.set(&mut p, "\n\n").unwrap();
        assert_eq!(p.continue_postfix, "\n\n");
        PresetField::ImpersonationPrompt
            .set(&mut p, " lead ")
            .unwrap();
        assert_eq!(p.impersonation_prompt, " lead ");
        PresetField::AssistantImpersonation
            .set(&mut p, " ai ")
            .unwrap();
        assert_eq!(p.assistant_impersonation, " ai ");

        // names_behavior accepts ST's NONE (-1) as well as 0/1/2 and steps
        // through all four values.
        for v in ["-1", "0", "1", "2"] {
            PresetField::NamesBehavior.set(&mut p, v).unwrap();
            assert_eq!(p.names_behavior.to_string(), v);
        }
        assert!(PresetField::NamesBehavior.set(&mut p, "3").is_err());
        p.names_behavior = -1;
        assert!(PresetField::NamesBehavior.step(&mut p, 1));
        assert_eq!(p.names_behavior, 0);
        assert!(PresetField::NamesBehavior.step(&mut p, -1));
        assert_eq!(p.names_behavior, -1);

        assert!(PRESET_FIELDS.contains(&PresetField::AssistantImpersonation));
    }

    #[test]
    fn block_trigger_row_parses_and_validates_trigger_names() {
        let mut b = preset::PromptBlock::default();
        assert_eq!(BlockField::Triggers.display(&b), "all modes");
        BlockField::Triggers
            .set(
                &mut b,
                "normal, continue, swipe, regenerate, impersonate, quiet",
            )
            .unwrap();
        assert_eq!(
            b.injection_trigger,
            vec![
                "normal",
                "continue",
                "swipe",
                "regenerate",
                "impersonate",
                "quiet"
            ]
        );
        assert_eq!(
            BlockField::Triggers.display(&b),
            "normal, continue, swipe, regenerate, impersonate, quiet"
        );
        BlockField::Triggers.set(&mut b, "all").unwrap();
        assert!(b.injection_trigger.is_empty());
        assert!(BlockField::Triggers.set(&mut b, "normal, bogus").is_err());
        assert!(b.injection_trigger.is_empty());
        assert!(BLOCK_FIELDS.contains(&BlockField::Triggers));
    }

    #[test]
    fn block_content_whitespace_and_depth_cap() {
        let mut b = preset::PromptBlock::default();
        BlockField::Content.set(&mut b, "  keep\n\n").unwrap();
        assert_eq!(b.content, "  keep\n\n");
        BlockField::Depth.set(&mut b, "999999").unwrap();
        assert_eq!(b.injection_depth, preset::MAX_INJECTION_DEPTH as i64);
        BlockField::Depth.set(&mut b, "-5").unwrap();
        assert_eq!(b.injection_depth, 0);
        assert!(BlockField::Depth.set(&mut b, "nope").is_err());
    }

    #[test]
    fn vars_tab_is_labelled_as_preset_text_variables() {
        assert!(PresetScreenKind::TABS[2].contains("preset vars"));
    }

    #[test]
    fn builtin_none_name_is_locked() {
        let mut none = preset::none_preset();
        assert!(PresetField::Name.locked(&none));
        assert!(!PresetField::WiFormat.locked(&none));
        assert!(PresetField::Name.set(&mut none, "renamed").is_err());
        assert_eq!(none.name, "none");
        PresetField::Name.set(&mut none, " none ").unwrap();
        assert_eq!(none.name, "none");

        let mut other = preset::Preset::starter();
        other.id = "custom".to_string();
        assert!(!PresetField::Name.locked(&other));
        PresetField::Name.set(&mut other, "Renamed").unwrap();
        assert_eq!(other.name, "Renamed");
    }
}
