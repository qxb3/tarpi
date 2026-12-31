//! Host terminal session for interactive plugin CLI commands. The plugin
//! provides its UI through its normal registered screens/modals; this loop
//! owns raw mode, alternate screen, input routing, ticks, modal stacking,
//! and terminal restoration. Esc is always a host-side escape hatch after
//! the plugin has had a chance to handle the event.

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tarpi_plugin_protocol::SurfaceRequest;

use crate::character::Character;
use crate::chat::ChatState;
use crate::plugins::plugin_cli::CliOutcome;
use crate::plugins::screen::PluginSurfaceScreen;
use crate::services::Services;

pub async fn run(
    services: Arc<Services>,
    command: String,
    plugin_id: String,
    surface_id: String,
    title: String,
    key_hints: Vec<String>,
) -> Result<i32, String> {
    // A minimal host App exists so plugin host commands queued by surface
    // events can be drained safely (same path as the main TUI).
    let chat = ChatState::new_empty("tarpi", "Tarpi", "cli");
    let (gen_tx, _gen_rx) = tokio::sync::mpsc::channel(8);
    let mut app = crate::app::App::new(
        Character::default(),
        chat,
        gen_tx,
        services.clone(),
        3.2,
    );
    let mut screen = PluginSurfaceScreen::new(
        services.clone(),
        plugin_id.clone(),
        surface_id.clone(),
        title,
        key_hints,
        false,
        false,
    );
    let mut modals: Vec<PluginSurfaceScreen> = Vec::new();
    if let Some(rt) = services.plugin_runtime() {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.set_mode("cli-interactive", None, false);
        let ctx = g.runtime.context();
        let _ = g.runtime.run_hook(
            "cli.dispatch.before",
            json!({"command": command, "plugin_id": plugin_id, "surface": surface_id}),
            &ctx,
        );
    }
    let mut term = crate::setup_terminal(false).map_err(|e| format!("terminal: {e}"))?;
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let outcome: Result<(), String> = async {
        loop {
            poll_pending(&services, &mut screen, &mut modals);
            // Draw frame.
            let mut redraw = false;
            term.draw(|f| {
                let area = f.area();
                f.render_widget(ratatui::widgets::Clear, area);
                if let Some(m) = modals.last_mut() {
                    m.draw(f);
                } else {
                    screen.draw(f);
                }
            })
            .map_err(|e| format!("draw: {e}"))?;
            if screen.is_done() || modals.last().is_some_and(|m| m.is_done()) {
                break;
            }
            tokio::select! {
                _ = tick.tick() => {
                    if let Some(m) = modals.last_mut() {
                        m.on_tick();
                    } else {
                        screen.on_tick();
                    }
                    redraw = true;
                }
                ev = events.next() => {
                    match ev {
                        Some(Ok(ev)) => {
                            match &ev {
                                Event::Resize(..) => redraw = true,
                                Event::Key(KeyEvent { kind: KeyEventKind::Release, .. }) => {}
                                _ => {}
                            }
                            if let Some(m) = modals.last_mut() {
                                m.on_event(ev.clone(), &mut app);
                                if m.is_done() {
                                    let result = m.result.clone();
                                    modals.pop();
                                    if !result.is_null() {
                                        eprintln!("plugin modal closed: {result}");
                                    }
                                }
                            } else {
                                // Plugin gets first look at every event.
                                let was_esc = matches!(
                                    &ev,
                                    Event::Key(KeyEvent { code: KeyCode::Esc, kind: KeyEventKind::Press, .. })
                                );
                                screen.on_event(ev, &mut app);
                                if screen.is_done() {
                                    break;
                                }
                                if was_esc {
                                    // Host recovery: Esc always closes the
                                    // interactive CLI session if the plugin
                                    // did not already close it.
                                    break;
                                }
                            }
                            poll_pending(&services, &mut screen, &mut modals);
                            redraw = true;
                        }
                        Some(Err(e)) => return Err(format!("terminal input: {e}")),
                        None => break,
                    }
                }
            }
            let _ = redraw;
        }
        Ok(())
    }
    .await;
    crate::restore_terminal();
    let _ = term.show_cursor();
    // Flush host commands queued by the final event.
    if let Some(rt) = services.plugin_runtime() {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        g.drain_commands(&mut app);
        let ctx = g.runtime.context();
        let _ = g.runtime.run_hook(
            "cli.dispatch.after",
            json!({"command": command, "plugin_id": plugin_id, "ok": outcome.is_ok()}),
            &ctx,
        );
    }
    outcome?;
    Ok(0)
}

fn poll_pending(
    services: &Arc<Services>,
    screen: &mut PluginSurfaceScreen,
    modals: &mut Vec<PluginSurfaceScreen>,
) {
    let Some(rt) = services.plugin_runtime() else {
        return;
    };
    let (pending_screen, pending_modal, screen_reg, modal_reg) = {
        let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
        let ps = g.take_pending_screen();
        let pm = g.take_pending_modal();
        let sr = ps.as_ref().and_then(|(pid, sid)| {
            g.runtime
                .slot(pid)
                .and_then(|slot| {
                    slot.registrations.entries.iter().find_map(|r| match r {
                        tarpi_plugin_protocol::Registration::Screen(s) if &s.id == sid => {
                            Some((s.id.clone(), s.title.clone(), s.key_hints.clone()))
                        }
                        _ => None,
                    })
                })
        }).map(|r| (ps.clone().unwrap().0, r));
        let mr = pm.as_ref().and_then(|(pid, mid)| {
            g.runtime
                .slot(pid)
                .and_then(|slot| {
                    slot.registrations.entries.iter().find_map(|r| match r {
                        tarpi_plugin_protocol::Registration::Modal(m) if &m.id == mid => {
                            Some((m.id.clone(), m.title.clone(), m.fullscreen))
                        }
                        _ => None,
                    })
                })
        }).map(|r| (pm.clone().unwrap().0, r));
        (ps, pm, sr, mr)
    };
    let _ = (pending_screen, pending_modal);
    if let Some((plugin_id, (id, title, hints))) = screen_reg {
        *screen = PluginSurfaceScreen::new(
            services.clone(),
            plugin_id,
            id,
            title,
            hints,
            false,
            false,
        );
    }
    if let Some((plugin_id, (id, title, fullscreen))) = modal_reg {
        modals.push(PluginSurfaceScreen::new(
            services.clone(),
            plugin_id,
            id,
            title,
            vec![],
            true,
            fullscreen,
        ));
    }
}

pub fn handle_outcome_sync(outcome: CliOutcome) -> Result<i32, String> {
    match outcome {
        CliOutcome::Exit(code) => Ok(code),
        CliOutcome::Interactive { .. } => {
            Err("interactive plugin command requires a host TUI session".into())
        }
    }
}

pub async fn finish(outcome: CliOutcome, services: Arc<Services>) -> Result<i32, String> {
    match outcome {
        CliOutcome::Exit(code) => Ok(code),
        CliOutcome::Interactive {
            plugin_id,
            command,
            response,
            surface_id,
            title,
            key_hints,
        } => {
            run(
                services,
                command,
                plugin_id,
                surface_id,
                title,
                key_hints,
            )
            .await?;
            Ok(response.exit_code)
        }
    }
}
