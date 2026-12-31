//! App-side hook integration helpers: the gateway, composer/command/message
//! filters, key action dispatch, and event gateway conversions.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use serde_json::{json, Value};
use tarpi_plugin_protocol::{HookOutcome, InputDecision, InputEvent};

use crate::app::App;

enum SubmitFilter {
    Continue(String),
    Cancel(String),
    Handled(Value),
}

fn with_session<R>(
    app: &mut App,
    f: impl FnOnce(&mut crate::plugins::session::PluginSession, &mut App) -> R,
) -> Option<R> {
    let rt = app.runtime.services.plugin_runtime()?;
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard, app))
}

fn has_hook(app: &mut App, hook: &str) -> bool {
    app.runtime
        .services
        .plugin_runtime()
        .is_some_and(|rt| {
            rt.lock()
                .unwrap_or_else(|e| e.into_inner())
                .runtime
                .has_hook(hook)
        })
}

/// `composer.submit.before` filter. Frontend plugins see the draft before
/// command parsing and before the message is pushed.
pub fn submit_before(app: &mut App, text: &str) -> (bool, String, Option<Value>) {
    let Some(filter) = with_session(app, |session, app| {
        let hr = session.run_hook_on_app(
            app,
            "composer.submit.before",
            json!({"text": text, "surface": "chat"}),
        );
        match hr.outcome {
            HookOutcome::Cancel { reason } => SubmitFilter::Cancel(reason),
            HookOutcome::Handled { result } => SubmitFilter::Handled(result),
            HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
                let new_text = payload
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| hr.payload.get("text").and_then(|v| v.as_str()).map(str::to_string))
                    .unwrap_or_else(|| text.to_string());
                SubmitFilter::Continue(new_text)
            }
            _ => SubmitFilter::Continue(text.to_string()),
        }
    }) else {
        return (true, text.to_string(), None);
    };
    match filter {
        SubmitFilter::Continue(t) => (true, t, None),
        SubmitFilter::Cancel(reason) => (false, reason, None),
        SubmitFilter::Handled(result) => (false, String::new(), Some(result)),
    }
}

pub fn submit_after(app: &mut App, text: &str) {
    let _ = with_session(app, |session, app| {
        let _ = session.run_hook_on_app(
            app,
            "composer.submit.after",
            json!({"text": text, "ok": true}),
        );
    });
}

pub struct CommandFilter {
    pub allowed: bool,
    pub command: String,
    pub args: String,
    pub text: String,
    pub reason: Option<String>,
    pub handled: Option<Value>,
}

pub fn command_before(app: &mut App, command: &str, args: &str, text: &str) -> CommandFilter {
    let payload = json!({"command": command, "args": args, "text": text});
    let Some(outcome) = with_session(app, |session, app| {
        session.run_hook_on_app(app, "command.before", payload)
    }) else {
        return CommandFilter {
            allowed: true,
            command: command.to_string(),
            args: args.to_string(),
            text: text.to_string(),
            reason: None,
            handled: None,
        };
    };
    match outcome.outcome {
        HookOutcome::Cancel { reason } => CommandFilter {
            allowed: false,
            command: command.to_string(),
            args: args.to_string(),
            text: text.to_string(),
            reason: Some(reason),
            handled: None,
        },
        HookOutcome::Handled { result } => CommandFilter {
            allowed: false,
            command: command.to_string(),
            args: args.to_string(),
            text: text.to_string(),
            reason: None,
            handled: Some(result),
        },
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            let p = if payload.is_object() { payload } else { outcome.payload };
            CommandFilter {
                allowed: true,
                command: p
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or(command)
                    .trim_start_matches('/')
                    .to_lowercase(),
                args: p
                    .get("args")
                    .and_then(|v| v.as_str())
                    .unwrap_or(args)
                    .to_string(),
                text: p
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or(text)
                    .to_string(),
                reason: None,
                handled: None,
            }
        }
        _ => CommandFilter {
            allowed: true,
            command: command.to_string(),
            args: args.to_string(),
            text: text.to_string(),
            reason: None,
            handled: None,
        },
    }
}

pub fn command_after(app: &mut App, command: &str, args: &str, result: Option<&Value>) {
    let _ = with_session(app, |session, app| {
        let _ = session.run_hook_on_app(
            app,
            "command.after",
            json!({"command": command, "args": args, "result": result.cloned().unwrap_or(Value::Null)}),
        );
    });
}

pub fn message_before(app: &mut App, message: Value) -> Option<Value> {
    let payload = json!({"message": message.clone()});
    let Some(hr) = with_session(app, |session, app| {
        session.run_hook_on_app(app, "message.before", payload)
    }) else {
        return Some(message);
    };
    match hr.outcome {
        HookOutcome::Cancel { .. } | HookOutcome::Consume => None,
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            if let Some(m) = payload.get("message") {
                Some(m.clone())
            } else if payload.is_object() && payload.get("mes").is_some() {
                Some(payload)
            } else {
                Some(message)
            }
        }
        _ => Some(message),
    }
}

pub fn message_after(app: &mut App, message: &Value) {
    let _ = with_session(app, |session, app| {
        let _ = session.run_hook_on_app(
            app,
            "message.after",
            json!({"message": message.clone()}),
        );
    });
}

/// Run a registered plugin slash command, returning its result.
pub fn run_plugin_slash_command(
    app: &mut App,
    command: &str,
    raw_args: &str,
    full_text: &str,
) -> Option<Result<Value, tarpi_plugin_protocol::PluginError>> {
    let rt = app.runtime.services.plugin_runtime()?;
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    let (idx, canonical) = guard.runtime.find_command(command)?;
    let owner = guard
        .runtime
        .slot_at(idx)
        .map(|s| s.entry.id.clone())
        .unwrap_or_default();
    let args = json!({"raw": raw_args, "text": full_text});
    let result = guard.run_plugin_command(&owner, &canonical, args);
    guard.drain_commands(app);
    Some(result)
}

/// Dispatch namespaced key actions for a key event. Returns true when a
/// plugin action consumed the key.
pub fn dispatch_key_actions(app: &mut App, k: &KeyEvent) -> bool {
    let rt = match app.runtime.services.plugin_runtime() {
        Some(rt) => rt,
        None => return false,
    };
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    if guard.runtime.active_plugin_count() == 0 {
        return false;
    }
    let actions = guard.runtime.key_actions();
    if actions.is_empty() {
        return false;
    }
    let surface = crate::plugins::session::active_surface(app);
    let overrides = crate::plugins::keybindings::load(app.runtime.services.plugins.dir());
    let builtin_bound = crate::keybinds::ACTIONS
        .iter()
        .any(|d| app.keybinds().matches(d.action, k));
    let mut chosen: Option<(String, String)> = None;
    for (id, reg) in actions {
        let context_ok = match reg.context.as_str() {
            "global" => true,
            "chat" => surface.is_none(),
            other => other
                .strip_prefix("screen:")
                .map(|s| surface.as_deref() == Some(s))
                .or_else(|| {
                    other
                        .strip_prefix("modal:")
                        .map(|s| surface.as_deref() == Some(s))
                })
                .unwrap_or(false),
        };
        if !context_ok {
            continue;
        }
        let is_override = overrides.contains_key(&id);
        if !is_override && builtin_bound {
            // Built-in actions win over plugin defaults; an explicit user
            // override may bind a key even if a built-in uses it.
            continue;
        }
        let keys = overrides.get(&id).cloned().unwrap_or_else(|| reg.default_keys.clone());
        if keys.iter().any(|kstr| key_matches(k, kstr)) {
            let short = id
                .rsplit_once(':')
                .map(|(_, a)| a.to_string())
                .unwrap_or_else(|| id.clone());
            chosen = Some((id, short));
            break;
        }
    }
    let Some((id, short)) = chosen else {
        return false;
    };
    // action.before hook
    let hr = {
        if guard.runtime.has_hook("action.before") {
            crate::plugins::session::publish_app_snapshot(&guard.bridge, app, &guard.runtime);
        }
        let ctx = guard.runtime.context();
        guard.runtime.run_hook(
            "action.before",
            json!({"action": id, "surface": surface}),
            &ctx,
        )
    };
    match hr.outcome {
        HookOutcome::Cancel { reason } => {
            app.show_status(reason, true);
            guard.drain_commands(app);
            return true;
        }
        HookOutcome::Handled { result } => {
            app.show_status(format!("action {id}: {}", short_result(&result)), false);
            guard.drain_commands(app);
            return true;
        }
        HookOutcome::Consume => {
            guard.drain_commands(app);
            return true;
        }
        _ => {}
    }
    let Some((idx, _)) = guard.runtime.find_key_action(&id) else {
        return false;
    };
    let owner = guard
        .runtime
        .slot_at(idx)
        .map(|s| s.entry.id.clone())
        .unwrap_or_default();
    let outcome = guard.runtime.dispatch_key_action(&owner, &short);
    match outcome {
        Ok(HookOutcome::Handled { result }) => {
            app.show_status(format!("{id}: {}", short_result(&result)), false);
            guard.drain_commands(app);
            true
        }
        Ok(HookOutcome::Consume) => {
            guard.drain_commands(app);
            true
        }
        Ok(HookOutcome::Cancel { reason }) => {
            app.show_status(reason, true);
            guard.drain_commands(app);
            true
        }
        Ok(_) => false,
        Err(e) => {
            if e.code != tarpi_plugin_protocol::error_code::PLUGIN_ERROR {
                app.show_status(format!("plugin action {id}: {}", e.message), true);
            }
            true
        }
    }
}

fn short_result(v: &Value) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= 80 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn key_matches(k: &KeyEvent, chord: &str) -> bool {
    let Ok(c) = crate::keybinds::KeyChord::parse(chord) else {
        return false;
    };
    let code_ok = match (c.key, &k.code) {
        (crate::keybinds::Key::Char(a), KeyCode::Char(b)) => {
            a.eq_ignore_ascii_case(b) || a == *b
        }
        (crate::keybinds::Key::Enter, KeyCode::Enter) => true,
        (crate::keybinds::Key::Esc, KeyCode::Esc) => true,
        (crate::keybinds::Key::Tab, KeyCode::Tab) => true,
        (crate::keybinds::Key::BackTab, KeyCode::BackTab) => true,
        (crate::keybinds::Key::Up, KeyCode::Up) => true,
        (crate::keybinds::Key::Down, KeyCode::Down) => true,
        (crate::keybinds::Key::Left, KeyCode::Left) => true,
        (crate::keybinds::Key::Right, KeyCode::Right) => true,
        (crate::keybinds::Key::Home, KeyCode::Home) => true,
        (crate::keybinds::Key::End, KeyCode::End) => true,
        (crate::keybinds::Key::PageUp, KeyCode::PageUp) => true,
        (crate::keybinds::Key::PageDown, KeyCode::PageDown) => true,
        (crate::keybinds::Key::Backspace, KeyCode::Backspace) => true,
        (crate::keybinds::Key::Delete, KeyCode::Delete) => true,
        (crate::keybinds::Key::Insert, KeyCode::Insert) => true,
        (crate::keybinds::Key::F(a), KeyCode::F(b)) => a == *b,
        _ => false,
    };
    code_ok && k.modifiers == c.mods
}

// ---------------------------------------------------------- event gateway

pub struct GatewayResult {
    pub event: Option<Event>,
    pub bubble_event: Option<InputEvent>,
}

/// Convert a terminal event to protocol input, run capture hooks, and return
/// the event to hand to the host (None when consumed) plus the bubble event
/// to notify after host dispatch.
pub fn gateway_input(app: &mut App, ev: Event) -> GatewayResult {
    // Fast path: only convert and dispatch when an active plugin actually
    // registered a hook for this event family.
    let Some(candidate_hook) = hook_for_terminal_event(&ev, false) else {
        return GatewayResult {
            event: Some(ev),
            bubble_event: None,
        };
    };
    let needs_hook = app
        .runtime
        .services
        .plugin_runtime()
        .is_some_and(|rt| {
            let g = rt.lock().unwrap_or_else(|e| e.into_inner());
            g.runtime.has_hook(candidate_hook)
        });
    if !needs_hook {
        return GatewayResult {
            event: Some(ev),
            bubble_event: None,
        };
    }
    let proto = terminal_to_protocol(&ev);
    let Some(proto) = proto else {
        return GatewayResult {
            event: Some(ev),
            bubble_event: None,
        };
    };
    let hook = hook_for_event(&proto, false);
    let decision = with_session(app, |session, app| {
        session.run_input_hooks(&proto, &hook, app)
    })
    .unwrap_or(InputDecision::Pass);
    match decision {
        InputDecision::Pass => {
            if matches!(proto, InputEvent::Mouse { .. }) {
                let consumed = with_session(app, |session, app| {
                    let hit = crate::plugins::ui::dispatch_hit(session, &proto);
                    if hit {
                        session.drain_commands(app);
                    }
                    hit
                })
                .unwrap_or(false);
                if consumed {
                    return GatewayResult {
                        event: None,
                        bubble_event: None,
                    };
                }
            }
            GatewayResult {
                event: Some(ev),
                bubble_event: Some(proto),
            }
        }
        InputDecision::Consume => GatewayResult {
            event: None,
            bubble_event: None,
        },
        InputDecision::Replace { event } => {
            let replaced = protocol_to_terminal(&event);
            GatewayResult {
                event: replaced,
                bubble_event: Some(event),
            }
        }
    }
}

/// Notify bubble observers after the host handled an event (and did not
/// consume it at the capture stage).
pub fn gateway_bubble(app: &mut App, ev: &InputEvent) {
    let hook = hook_for_event(ev, true);
    let has = app
        .runtime
        .services
        .plugin_runtime()
        .is_some_and(|rt| {
            rt.lock()
                .unwrap_or_else(|e| e.into_inner())
                .runtime
                .has_hook(hook)
        });
    if !has {
        return;
    }
    let _ = with_session(app, |session, app| {
        let _ = session.run_input_hooks(ev, hook, app);
    });
}

fn hook_for_event(ev: &InputEvent, bubble: bool) -> &'static str {
    match ev {
        InputEvent::Key { .. } => {
            if bubble {
                "input.key.bubble"
            } else {
                "input.key.capture"
            }
        }
        InputEvent::Mouse { kind, .. } => match kind.as_str() {
            "moved" | "hover" => "input.hover",
            "drag" => "input.drag",
            "up" => "input.release",
            _ => {
                if bubble {
                    "input.mouse.bubble"
                } else {
                    "input.mouse.capture"
                }
            }
        },
        InputEvent::Paste { .. } => {
            if bubble {
                "input.paste.bubble"
            } else {
                "input.paste.capture"
            }
        }
        InputEvent::Resize { .. } => "input.resize",
        InputEvent::Focus { .. } => "input.focus",
    }
}

fn hook_for_terminal_event(ev: &Event, bubble: bool) -> Option<&'static str> {
    match ev {
        Event::Key(_) => Some(if bubble { "input.key.bubble" } else { "input.key.capture" }),
        Event::Mouse(m) => Some(match m.kind {
            MouseEventKind::Moved => "input.hover",
            MouseEventKind::Drag(_) => "input.drag",
            MouseEventKind::Up(_) => "input.release",
            _ => {
                if bubble {
                    "input.mouse.bubble"
                } else {
                    "input.mouse.capture"
                }
            }
        }),
        Event::Paste(_) => Some(if bubble { "input.paste.bubble" } else { "input.paste.capture" }),
        Event::Resize(_, _) => Some("input.resize"),
        Event::FocusGained | Event::FocusLost => Some("input.focus"),
    }
}

pub fn terminal_to_protocol(ev: &Event) -> Option<InputEvent> {
    match ev {
        Event::Key(k) => {
            let code = match k.code {
                KeyCode::Char(_c) => "Char".to_string(),
                KeyCode::Enter => "Enter".into(),
                KeyCode::Esc => "Esc".into(),
                KeyCode::Tab => "Tab".into(),
                KeyCode::BackTab => "BackTab".into(),
                KeyCode::Up => "Up".into(),
                KeyCode::Down => "Down".into(),
                KeyCode::Left => "Left".into(),
                KeyCode::Right => "Right".into(),
                KeyCode::Home => "Home".into(),
                KeyCode::End => "End".into(),
                KeyCode::PageUp => "PageUp".into(),
                KeyCode::PageDown => "PageDown".into(),
                KeyCode::Backspace => "Backspace".into(),
                KeyCode::Delete => "Delete".into(),
                KeyCode::Insert => "Insert".into(),
                KeyCode::F(n) => format!("F{n}"),
                _ => return None,
            };
            Some(InputEvent::Key {
                code,
                char: match k.code {
                    KeyCode::Char(c) => Some(c),
                    _ => None,
                },
                modifiers: mods_to_vec(k.modifiers),
                kind: match k.kind {
                    KeyEventKind::Press => "Press".into(),
                    KeyEventKind::Repeat => "Repeat".into(),
                    KeyEventKind::Release => "Release".into(),
                },
            })
        }
        Event::Mouse(m) => Some(InputEvent::Mouse {
            kind: match m.kind {
                MouseEventKind::Down(_) => "down".into(),
                MouseEventKind::Up(_) => "up".into(),
                MouseEventKind::Drag(_) => "drag".into(),
                MouseEventKind::Moved => "moved".into(),
                MouseEventKind::ScrollDown => "scroll_down".into(),
                MouseEventKind::ScrollUp => "scroll_up".into(),
                MouseEventKind::ScrollLeft => "scroll_left".into(),
                MouseEventKind::ScrollRight => "scroll_right".into(),
            },
            x: m.column,
            y: m.row,
            button: match m.kind {
                MouseEventKind::Down(b) | MouseEventKind::Up(b) | MouseEventKind::Drag(b) => {
                    Some(button_name(b).to_string())
                }
                _ => None,
            },
            modifiers: mods_to_vec(m.modifiers),
        }),
        Event::Paste(text) => Some(InputEvent::Paste { text: text.clone() }),
        Event::Resize(w, h) => Some(InputEvent::Resize {
            width: *w,
            height: *h,
        }),
        Event::FocusGained => Some(InputEvent::Focus { focused: true }),
        Event::FocusLost => Some(InputEvent::Focus { focused: false }),
    }
}

fn mods_to_vec(m: KeyModifiers) -> Vec<String> {
    let mut out = Vec::new();
    if m.contains(KeyModifiers::CONTROL) {
        out.push("CTRL".into());
    }
    if m.contains(KeyModifiers::ALT) {
        out.push("ALT".into());
    }
    if m.contains(KeyModifiers::SHIFT) {
        out.push("SHIFT".into());
    }
    out
}

fn vec_to_mods(v: &[String]) -> KeyModifiers {
    let mut m = KeyModifiers::NONE;
    for s in v {
        match s.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => m |= KeyModifiers::CONTROL,
            "ALT" => m |= KeyModifiers::ALT,
            "SHIFT" => m |= KeyModifiers::SHIFT,
            _ => {}
        }
    }
    m
}

fn button_name(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

pub fn protocol_to_terminal(ev: &InputEvent) -> Option<Event> {
    match ev {
        InputEvent::Key {
            code,
            char,
            modifiers,
            kind,
        } => {
            let key_code = match code.as_str() {
                "Char" => KeyCode::Char(char.unwrap_or(' ')),
                "Enter" => KeyCode::Enter,
                "Esc" => KeyCode::Esc,
                "Tab" => KeyCode::Tab,
                "BackTab" => KeyCode::BackTab,
                "Up" => KeyCode::Up,
                "Down" => KeyCode::Down,
                "Left" => KeyCode::Left,
                "Right" => KeyCode::Right,
                "Home" => KeyCode::Home,
                "End" => KeyCode::End,
                "PageUp" => KeyCode::PageUp,
                "PageDown" => KeyCode::PageDown,
                "Backspace" => KeyCode::Backspace,
                "Delete" => KeyCode::Delete,
                "Insert" => KeyCode::Insert,
                s if s.starts_with('F') => KeyCode::F(s[1..].parse().ok()?),
                _ => return None,
            };
            let kind = match kind.as_str() {
                "Repeat" => KeyEventKind::Repeat,
                "Release" => KeyEventKind::Release,
                _ => KeyEventKind::Press,
            };
            Some(Event::Key(KeyEvent::new_with_kind(
                key_code,
                vec_to_mods(modifiers),
                kind,
            )))
        }
        InputEvent::Mouse {
            kind,
            x,
            y,
            button,
            modifiers,
        } => {
            let button = match button.as_deref() {
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                _ => MouseButton::Left,
            };
            let kind = match kind.as_str() {
                "down" => MouseEventKind::Down(button),
                "up" => MouseEventKind::Up(button),
                "drag" => MouseEventKind::Drag(button),
                "moved" => MouseEventKind::Moved,
                "scroll_down" => MouseEventKind::ScrollDown,
                "scroll_up" => MouseEventKind::ScrollUp,
                "scroll_left" => MouseEventKind::ScrollLeft,
                "scroll_right" => MouseEventKind::ScrollRight,
                _ => return None,
            };
            Some(Event::Mouse(MouseEvent {
                kind,
                column: *x,
                row: *y,
                modifiers: vec_to_mods(modifiers),
            }))
        }
        InputEvent::Paste { text } => Some(Event::Paste(text.clone())),
        InputEvent::Resize { width, height } => Some(Event::Resize(*width, *height)),
        InputEvent::Focus { focused } => Some(if *focused {
            Event::FocusGained
        } else {
            Event::FocusLost
        }),
    }
}

// ------------------------------------------------ generation/prompt hooks

pub fn prompt_build_before(app: &mut App, inputs: &mut crate::textgen::PromptInputs) {
    let payload = json!({
        "gen_type": inputs.gen_type,
        "nudge": inputs.nudge,
        "user_name": inputs.user_name,
        "persona": inputs.persona,
        "history_len": inputs.history.len(),
        "character": inputs.ch.name,
        "impersonate": inputs.impersonate,
        "empty_send": inputs.empty_send,
    });
    let Some(hr) = with_session(app, |session, app| {
        session.run_hook_on_app(app, "prompt.build.before", payload)
    }) else {
        return;
    };
    match hr.outcome {
        HookOutcome::Cancel { reason } => {
            logs_cancel("prompt.build.before", &reason);
        }
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            if let Some(n) = payload.get("nudge") {
                inputs.nudge = if n.is_null() {
                    None
                } else {
                    n.as_str().map(str::to_string)
                };
            }
            if let Some(u) = payload.get("user_name").and_then(|v| v.as_str()) {
                inputs.user_name = u.to_string();
            }
            if let Some(p) = payload.get("persona").and_then(|v| v.as_str()) {
                inputs.persona = p.to_string();
            }
        }
        _ => {}
    }
}

fn logs_cancel(hook: &str, reason: &str) {
    let _ = (hook, reason);
}

/// Apply the prompt section filters and `prompt.final` to a built prompt.
/// Returns `Err(reason)` when a hook cancels the build.
pub fn apply_prompt_final(
    app: &mut App,
    tp: &mut crate::textgen::TgPrompt,
) -> Result<(), String> {
    let rt = match app.runtime.services.plugin_runtime() {
        Some(rt) => rt,
        None => return Ok(()),
    };
    let hooks = [
        "prompt.section.system",
        "prompt.section.persona",
        "prompt.section.world_info",
        "prompt.section.examples",
        "prompt.section.chat_history",
        "prompt.section.tools",
        "prompt.section.post_history",
        "prompt.lore.select",
        "prompt.history.select",
        "prompt.format",
        "prompt.final",
    ];
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    for hook in hooks {
        if !guard.runtime.has_hook(hook) {
            continue;
        }
        crate::plugins::session::publish_app_snapshot(&guard.bridge, app, &guard.runtime);
        let ctx = guard.runtime.context();
        let hr = guard.runtime.run_hook(
            hook,
            json!({"section": hook, "prompt": tp.prompt, "messages": tp.messages.len()}),
            &ctx,
        );
        match hr.outcome {
            HookOutcome::Cancel { reason } => {
                guard.drain_commands(app);
                return Err(reason);
            }
            HookOutcome::Handled { result } => {
                if let Some(s) = result.get("prompt").and_then(|v| v.as_str()) {
                    tp.prompt = s.to_string();
                }
                guard.drain_commands(app);
            }
            HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
                if let Some(s) = payload
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .or_else(|| payload.get("text").and_then(|v| v.as_str()))
                {
                    tp.prompt = s.to_string();
                }
                guard.drain_commands(app);
            }
            _ => {}
        }
    }
    drop(guard);
    Ok(())
}

pub struct GenerationIntent {
    pub kind: String,
    pub nudge: Option<String>,
    pub allow_tools: bool,
    pub empty_send: bool,
    pub impersonate: bool,
}

pub fn generation_before(
    app: &mut App,
    intent: &mut GenerationIntent,
    connect: Option<&crate::conn::Connection>,
) -> Result<(), String> {
    app.runtime.plugin_job_seq = app.runtime.plugin_job_seq.wrapping_add(1);
    let job_token = format!("job-{}", app.runtime.plugin_job_seq);
    app.runtime.plugin_job_token = job_token.clone();
    app.runtime.plugin_gen_outcome = None;
    let payload = json!({
        "kind": intent.kind,
        "nudge": intent.nudge,
        "allow_tools": intent.allow_tools,
        "empty_send": intent.empty_send,
        "impersonate": intent.impersonate,
        "connection": connect.map(|c| json!({"name": c.name, "kind": c.kind, "model": c.resolved().get("model").cloned().unwrap_or(Value::Null)})),
        "job_token": job_token,
    });
    let Some(hr) = with_session(app, |session, app| {
        session.run_hook_on_app(app, "generation.before", payload)
    }) else {
        return Ok(());
    };
    match hr.outcome {
        HookOutcome::Cancel { reason } => Err(reason),
        HookOutcome::Handled { result } => {
            if let Some(r) = result.get("cancel").and_then(|v| v.as_str()) {
                return Err(r.to_string());
            }
            if let Some(k) = result.get("kind").and_then(|v| v.as_str()) {
                intent.kind = k.to_string();
            }
            Ok(())
        }
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            if let Some(k) = payload.get("kind").and_then(|v| v.as_str()) {
                intent.kind = k.to_string();
            }
            if let Some(n) = payload.get("nudge") {
                intent.nudge = if n.is_null() {
                    None
                } else {
                    n.as_str().map(str::to_string)
                };
            }
            if let Some(b) = payload.get("allow_tools").and_then(|v| v.as_bool()) {
                intent.allow_tools = b;
            }
            if let Some(b) = payload.get("empty_send").and_then(|v| v.as_bool()) {
                intent.empty_send = b;
            }
            if let Some(b) = payload.get("impersonate").and_then(|v| v.as_bool()) {
                intent.impersonate = b;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn generation_request_before(
    app: &mut App,
    direct: &mut crate::conn::DirectRequest,
) -> Result<(), String> {
    if !has_hook(app, "generation.request.before") {
        return Ok(());
    }
    let payload = json!({
        "kind": direct.conn.kind,
        "connection": direct.conn.name,
        "url": direct.conn.url,
        "body": direct.body,
        "stream": direct.stream,
        "stop": direct.stop,
        "tools_offered": direct.tools_offered,
    });
    let Some(hr) = with_session(app, |session, app| {
        session.run_hook_on_app(app, "generation.request.before", payload)
    }) else {
        return Ok(());
    };
    match hr.outcome {
        HookOutcome::Cancel { reason } => Err(reason),
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            if let Some(b) = payload.get("body") {
                direct.body = b.clone();
            }
            if let Some(u) = payload.get("url").and_then(|v| v.as_str()) {
                direct.conn.url = u.to_string();
            }
            if let Some(s) = payload.get("stream").and_then(|v| v.as_bool()) {
                direct.stream = s;
            }
            if let Some(stop) = payload.get("stop").and_then(|v| v.as_array()) {
                direct.stop = stop
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
            }
            if let Some(t) = payload.get("tools_offered").and_then(|v| v.as_bool()) {
                direct.tools_offered = t;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn filter_stream_delta(
    app: &mut App,
    hook: &str,
    text: &str,
    job_id: u64,
) -> Option<String> {
    let Some(rt) = app.runtime.services.plugin_runtime() else {
        return Some(text.to_string());
    };
    {
        let guard = rt.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.runtime.has_hook(hook) {
            return Some(text.to_string());
        }
    }
    let hr = with_session(app, |session, app| {
        session.run_hook_on_app(
            app,
            hook,
            json!({"text": text, "job_id": job_id.to_string()}),
        )
    })?;
    match hr.outcome {
        HookOutcome::Cancel { .. } | HookOutcome::Consume => None,
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            if let Some(t) = payload
                .get("text")
                .and_then(|v| v.as_str())
                .or_else(|| payload.as_str())
            {
                Some(t.to_string())
            } else {
                Some(text.to_string())
            }
        }
        HookOutcome::Drop { .. } => None,
        _ => Some(text.to_string()),
    }
}

/// Filter assembled response text/reasoning before tool execution and commit.
pub fn generation_response_before_finish(
    app: &mut App,
    text: &mut String,
    reasoning: &mut String,
    tool_calls: &[crate::tools::ToolCall],
    outcome_label: &str,
) {
    let rt = match app.runtime.services.plugin_runtime() {
        Some(rt) => rt,
        None => return,
    };
    {
        let guard = rt.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.runtime.has_hook("generation.response.before_finish")
            && !guard.runtime.has_hook("generation.finish")
        {
            return;
        }
    }
    let tools: Vec<Value> = tool_calls.iter().map(|c| c.to_wire_value()).collect();
    for hook in ["generation.response.before_finish", "generation.finish"] {
        let Some(hr) = with_session(app, |session, app| {
            session.run_hook_on_app(
                app,
                hook,
                json!({
                    "text": text,
                    "reasoning": reasoning,
                    "tool_calls": tools,
                    "outcome": outcome_label,
                }),
            )
        }) else {
            continue;
        };
        if let HookOutcome::Changed { payload } | HookOutcome::Replace { payload } = hr.outcome {
            if let Some(t) = payload.get("text").and_then(|v| v.as_str()) {
                *text = t.to_string();
            }
            if let Some(r) = payload.get("reasoning").and_then(|v| v.as_str()) {
                *reasoning = r.to_string();
            }
        }
    }
}

pub fn generation_notify(app: &mut App, hook: &str, payload: Value) {
    let _ = with_session(app, |session, app| {
        let _ = session.run_hook_on_app(app, hook, payload);
    });
}

// ------------------------------------------------------------- tool hooks

pub enum ToolBefore {
    Call(crate::tools::ToolCall),
    Result(crate::tools::ToolResult),
}

pub(crate) fn with_session_public<R>(
    services: &std::sync::Arc<crate::services::Services>,
    f: impl FnOnce(&mut crate::plugins::session::PluginSession) -> R,
) -> Option<R> {
    let rt = services.plugin_runtime()?;
    let mut guard = rt.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(&mut guard))
}

fn call_json(call: &crate::tools::ToolCall) -> Value {
    let args = call
        .parsed_arguments()
        .unwrap_or_else(|_| Value::String(call.arguments.clone()));
    json!({
        "id": call.id,
        "name": call.name,
        "arguments": args,
        "arguments_raw": call.arguments,
    })
}

fn call_from_payload(
    original: &crate::tools::ToolCall,
    payload: &Value,
) -> crate::tools::ToolCall {
    let mut call = original.clone();
    let obj = payload.get("call").unwrap_or(payload);
    if let Some(id) = obj.get("id").and_then(|v| v.as_str()) {
        call.id = id.to_string();
    }
    if let Some(name) = obj.get("name").and_then(|v| v.as_str()) {
        call.name = name.to_string();
    }
    if let Some(args) = obj.get("arguments").or_else(|| obj.get("arguments_raw")) {
        call.arguments = match args {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
    }
    call
}

pub fn tool_call_before(
    app: &mut App,
    call: &crate::tools::ToolCall,
    context: &Value,
) -> ToolBefore {
    let hr = {
        let Some(rt) = app.runtime.services.plugin_runtime() else {
            return ToolBefore::Call(call.clone());
        };
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        if !g.runtime.has_hook("tool.call.before") {
            return ToolBefore::Call(call.clone());
        }
        let payload = json!({"call": call_json(call), "context": context});
        g.run_hook_on_app(app, "tool.call.before", payload)
    };
    match hr.outcome {
        HookOutcome::Cancel { reason } => ToolBefore::Result(crate::tools::ToolResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: reason,
            is_error: true,
        }),
        HookOutcome::Handled { result } => {
            let content = result
                .get("content")
                .cloned()
                .unwrap_or_else(|| result.clone());
            let is_error = result
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            ToolBefore::Result(crate::tools::ToolResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: match content {
                    Value::String(s) => s,
                    other => other.to_string(),
                },
                is_error,
            })
        }
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            ToolBefore::Call(call_from_payload(call, &payload))
        }
        _ => ToolBefore::Call(call.clone()),
    }
}

pub fn tool_result_filter(
    app: &mut App,
    call: &crate::tools::ToolCall,
    content: String,
    is_error: bool,
) -> (String, bool) {
    let rt = match app.runtime.services.plugin_runtime() {
        Some(rt) => rt,
        None => return (content, is_error),
    };
    {
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        if !g.runtime.has_hook("tool.result") {
            return (content, is_error);
        }
    }
    let payload = json!({
        "call": call_json(call),
        "result": {"content": content, "is_error": is_error},
    });
    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let hr = g.run_hook_on_app(app, "tool.result", payload);
    match hr.outcome {
        HookOutcome::Changed { payload } | HookOutcome::Replace { payload } => {
            let result = payload.get("result").unwrap_or(&payload);
            let content = result
                .get("content")
                .cloned()
                .map(|v| match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                })
                .unwrap_or(content);
            let is_error = result
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(is_error);
            (content, is_error)
        }
        HookOutcome::Handled { result } => {
            let content = result
                .get("content")
                .cloned()
                .map(|v| match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                })
                .unwrap_or(content);
            let is_error = result
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(is_error);
            (content, is_error)
        }
        HookOutcome::Cancel { reason } => (reason, true),
        _ => (content, is_error),
    }
}

pub fn tool_call_after(
    app: &mut App,
    call: &crate::tools::ToolCall,
    content: &str,
    is_error: bool,
) {
    if !has_hook(app, "tool.call.after") {
        return;
    }
    let _ = with_session(app, |session, app| {
        let _ = session.run_hook_on_app(
            app,
            "tool.call.after",
            json!({
                "call": call_json(call),
                "result": {"content": content, "is_error": is_error},
            }),
        );
    });
}

/// Headless-mode hook dispatch (serve request, connect start, import-st).
pub fn headless_hook(
    services: &std::sync::Arc<crate::services::Services>,
    hook: &str,
    payload: Value,
    headless: bool,
) -> HookOutcome {
    let Some(rt) = services.plugin_runtime() else {
        return HookOutcome::Pass;
    };
    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
    if !g.runtime.has_hook(hook) {
        return HookOutcome::Pass;
    }
    g.runtime.set_context_mode("headless", None, headless);
    let ctx = g.runtime.context();
    g.runtime.run_hook(hook, payload, &ctx).outcome
}
