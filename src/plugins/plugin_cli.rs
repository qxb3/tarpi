//! Top-level plugin CLI command dispatch. Core pre-scans argv after gating;
//! registered plugin commands are parsed against their declared schema and
//! run on a worker lane with stdout/stderr/exit-code capture.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use tarpi_plugin_protocol::{
    CallContext, CliCommandRegistration, CliInvokeRequest, CliInvokeResponse,
};
use crate::services::Services;

fn strip_global(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| *a != "--disable-plugins" && !a.starts_with("--disable-plugins="))
        .cloned()
        .collect()
}

pub fn candidate_command(args: &[String]) -> Option<(String, Vec<String>)> {
    let args = strip_global(args);
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--help" || a == "-h" || a == "--version" || a == "-V" {
            return None;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some((a.clone(), args[i + 1..].to_vec()));
    }
    None
}

pub fn try_dispatch(
    services: &std::sync::Arc<Services>,
    raw_args: &[String],
) -> Option<Result<i32, String>> {
    let (candidate, rest) = candidate_command(raw_args)?;
    // Built-in top-level commands never resolve to plugin providers.
    if matches!(
        candidate.as_str(),
        "plugin" | "serve" | "s" | "connect" | "c" | "git-sync" | "sync" | "import-st"
    ) {
        return None;
    }
    let rt = services.plugin_runtime()?;
    let (plugin_id, reg) = {
        let g = rt.lock().unwrap_or_else(|e| e.into_inner());
        let (idx, canonical) = g.runtime.find_cli_command(&candidate)?;
        let slot = g.runtime.slot_at(idx)?;
        let plugin_id = slot.entry.id.clone();
        let reg = slot.registrations.entries.iter().find_map(|r| match r {
            tarpi_plugin_protocol::Registration::CliCommand(c) if c.name == canonical => {
                Some(c.clone())
            }
            _ => None,
        })?;
        (plugin_id, reg)
    };
    Some(run_plugin_cli(services, &plugin_id, &candidate, &reg, &rest))
}

fn usage(reg: &CliCommandRegistration, command: &str) -> String {
    if !reg.help.trim().is_empty() {
        return reg.help.clone();
    }
    let mut s = format!("{command}: {}\n\nUSAGE:\n    tarpi {command}", reg.summary);
    if !reg.subcommands.is_empty() {
        s.push_str(&format!(" <{}>", reg.subcommands.join("|")));
    }
    let positionals: Vec<_> = reg.args.iter().filter(|a| a.positional).collect();
    for a in positionals {
        if a.required {
            s.push_str(&format!(" <{}>", a.name));
        } else {
            s.push_str(&format!(" [{}]", a.name));
        }
    }
    if !reg.args.is_empty() {
        s.push_str("\n\nARGS:\n");
        for a in &reg.args {
            s.push_str(&format!("    {:<16} {}\n", a.name, a.help));
        }
    }
    if reg.passthrough {
        s.push_str("\n    --               pass remaining arguments to the command\n");
    }
    s
}

fn run_plugin_cli(
    services: &std::sync::Arc<Services>,
    plugin_id: &str,
    command: &str,
    reg: &CliCommandRegistration,
    rest: &[String],
) -> Result<i32, String> {
    // `--help` prints generated help (or provider help text).
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", usage(reg, command));
        if !reg.subcommands.is_empty() {
            println!("\nSUBCOMMANDS:\n    {}", reg.subcommands.join(", "));
        }
        return Ok(0);
    }
    let mut args_map = BTreeMap::new();
    let mut flags_map = BTreeMap::new();
    let mut positional: Vec<String> = Vec::new();
    let mut passthrough: Vec<String> = Vec::new();
    let mut subcommand: Option<String> = None;
    // Defaults for declared args.
    for a in &reg.args {
        if let Some(d) = &a.default {
            if a.takes_value || a.long.is_some() || a.short.is_some() {
                if a.positional {
                    args_map.insert(a.name.clone(), d.clone());
                } else {
                    flags_map.insert(a.name.clone(), d.clone());
                }
            }
        }
    }
    let specs = &reg.args;
    let mut i = 0;
    let mut after_dashdash = false;
    while i < rest.len() {
        let a = &rest[i];
        if after_dashdash {
            passthrough.push(a.clone());
            i += 1;
            continue;
        }
        if a == "--" {
            if !reg.passthrough {
                return Err(format!("{command}: `--` passthrough is not enabled"));
            }
            after_dashdash = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline_val) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let Some(spec) = specs
                .iter()
                .find(|s| s.long.as_deref() == Some(name) && !s.positional)
            else {
                return Err(format!("{command}: unknown option `--{name}`"));
            };
            if spec.takes_value {
                let val = if let Some(v) = inline_val {
                    v
                } else {
                    i += 1;
                    rest.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{command}: --{name} requires a value"))?
                };
                if spec.multiple {
                    flags_map
                        .entry(spec.name.clone())
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .map(|arr| arr.push(Value::String(val)));
                } else {
                    flags_map.insert(spec.name.clone(), Value::String(val));
                }
            } else {
                flags_map.insert(spec.name.clone(), Value::Bool(true));
            }
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            let short = a.chars().nth(1).unwrap_or(' ');
            let Some(spec) = specs
                .iter()
                .find(|s| s.short == Some(short) && !s.positional)
            else {
                return Err(format!("{command}: unknown option `-{short}`"));
            };
            if spec.takes_value {
                let val = if a.len() > 2 {
                    a[2..].to_string()
                } else {
                    i += 1;
                    rest.get(i)
                        .cloned()
                        .ok_or_else(|| format!("{command}: -{short} requires a value"))?
                };
                flags_map.insert(spec.name.clone(), Value::String(val));
            } else {
                flags_map.insert(spec.name.clone(), Value::Bool(true));
            }
            i += 1;
            continue;
        }
        if subcommand.is_none()
            && reg.subcommands.iter().any(|s| s == a)
            && positional.is_empty()
        {
            subcommand = Some(a.clone());
            i += 1;
            continue;
        }
        positional.push(a.clone());
        i += 1;
    }
    let mut pos_index = 0usize;
    for spec in specs.iter().filter(|s| s.positional) {
        if let Some(v) = positional.get(pos_index) {
            args_map.insert(spec.name.clone(), Value::String(v.clone()));
            pos_index += 1;
        } else if args_map.get(&spec.name).is_none() {
            if spec.required {
                return Err(format!("{command}: missing required argument `{}`", spec.name));
            }
        }
    }
    if pos_index < positional.len() {
        return Err(format!(
            "{command}: unexpected argument `{}`",
            positional[pos_index]
        ));
    }
    for spec in specs {
        if spec.required && !spec.positional {
            let present = if spec.takes_value {
                flags_map.contains_key(&spec.name)
            } else {
                flags_map.get(&spec.name).and_then(|v| v.as_bool()).unwrap_or(false)
            };
            if !present {
                return Err(format!("{command}: missing required option `--{}{}`", spec.long.clone().unwrap_or_else(|| spec.name.clone()), if spec.takes_value { " <value>" } else { "" }));
            }
        }
    }
    let req = CliInvokeRequest {
        command: command.to_string(),
        subcommand,
        args: args_map,
        flags: flags_map,
        positional,
        passthrough,
        context: CallContext {
            plugin_id: plugin_id.to_string(),
            mode: "cli".into(),
            surface: None,
            headless: true,
        },
    };
    let rt = services.plugin_runtime().ok_or_else(|| "plugin runtime unavailable".to_string())?;
    let mut g = rt.lock().unwrap_or_else(|e| e.into_inner());
    let val = g
        .runtime
        .worker_call(
            plugin_id,
            "cli.invoke",
            serde_json::to_value(&req).map_err(|e| e.to_string())?,
            Some(60_000),
        )
        .map_err(|e| format!("{command}: {}", e.message))?;
    let resp: CliInvokeResponse =
        serde_json::from_value(val).map_err(|e| format!("{command}: malformed CLI response: {e}"))?;
    if !resp.stdout.is_empty() {
        print!("{}", resp.stdout);
    }
    if !resp.stderr.is_empty() {
        eprint!("{}", resp.stderr);
    }
    if resp.launch_tui || reg.interactive {
        // Interactive plugin commands run through the normal chat/TUI host;
        // the headless result is still printed above.
    }
    Ok(resp.exit_code)
}

#[allow(dead_code)]
fn _unused(_m: Map<String, Value>) {
    let _ = _m;
}
