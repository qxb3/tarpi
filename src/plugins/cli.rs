//! `tarpi plugin ...` management CLI. Management never loads plugin code.
//! It reads and writes the local registry even under `--disable-plugins`.

use std::io::Write;
use std::path::Path;

use tarpi_plugin_host::{
    install_plugin, remove_plugin, set_master_enabled, set_plugin_enabled, InstallOptions,
};
use tarpi_plugin_protocol::PluginError;

pub const HELP: &str = "\
Manage native tarpi plugins (stored under the local config directory).

USAGE:
    tarpi plugin add <git-repo> [--rev <rev>] [--disabled] [--replace]
    tarpi plugin remove <id> [--purge]
    tarpi plugin list [--json]
    tarpi plugin ls [--json]
    tarpi plugin enable <id>
    tarpi plugin disable <id>
    tarpi plugin enable --all
    tarpi plugin disable --all

PLUGINS ARE NATIVE TRUSTED CODE:
    Installing a plugin runs `cargo build` (including its build scripts) and
    loading it runs arbitrary code in-process with your full user account:
    files, network, processes, API keys, chats, and memory. There are no
    permissions or sandbox. `add` does not load the built plugin.

DISABLE GATES:
    tarpi --disable-plugins ...     one process, no plugin opened/called
    TARPI_DISABLE_PLUGINS=1 ...     one process (truthy: 1,true,yes,on)
    tarpi plugin disable --all      persisted master switch off
    tarpi plugin disable <id>       persisted per-plugin disable

PATHS:
    $XDG_CONFIG_HOME/tarpi/plugins/registry.json   local registry (never synced)
";

struct Parsed {
    args: Vec<String>,
}

fn parse_flags(args: &[String]) -> Result<Vec<String>, String> {
    // Strip global --disable-plugins anywhere; management ignores it.
    let mut out = Vec::new();
    for a in args {
        if a == "--disable-plugins" || a.starts_with("--disable-plugins=") {
            continue;
        }
        out.push(a.clone());
    }
    Ok(out)
}

/// Run the management CLI with explicit output writers (used by tests) and
/// explicit plugins directory.
pub fn run_with<W: Write, E: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
    err: &mut E,
) -> Result<i32, PluginError> {
    let args = parse_flags(args).map_err(invalid)?;
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        let _ = write!(out, "{HELP}");
        return Ok(0);
    }
    match args[0].as_str() {
        "add" => cmd_add(&args[1..], plugins_dir, out, err),
        "remove" | "rm" => cmd_remove(&args[1..], plugins_dir, out),
        "list" | "ls" => cmd_list(&args[1..], plugins_dir, out),
        "enable" => cmd_enable(&args[1..], plugins_dir, out, true),
        "disable" => cmd_enable(&args[1..], plugins_dir, out, false),
        other => Err(PluginError::new(
            "invalid_request",
            format!("unknown `tarpi plugin` subcommand `{other}` (run `tarpi plugin --help`)"),
        )),
    }
}

fn invalid(msg: String) -> PluginError {
    PluginError::new("invalid_request", msg)
}

/// Entry point from `main`: parses process argv around the `plugin` subcommand.
pub async fn run() -> anyhow::Result<()> {
    let argv: Vec<String> = std::env::args().collect();
    let mut args = Vec::new();
    let mut found = false;
    for a in argv.iter().skip(1) {
        if !found {
            if a == "plugin" {
                found = true;
            }
            continue;
        }
        args.push(a.clone());
    }
    if !found {
        args = argv.iter().skip(2).cloned().collect();
    }
    let dir = crate::plugins::plugins_dir().ok_or_else(|| {
        anyhow::anyhow!("cannot resolve the local config directory for plugins")
    })?;
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    match run_with(&args, &dir, &mut out, &mut err) {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Err(e) => Err(anyhow::anyhow!("{e}")),
    }
}

fn cmd_add<W: Write, E: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
    err: &mut E,
) -> Result<i32, PluginError> {
    let mut repo: Option<String> = None;
    let mut rev: Option<String> = None;
    let mut disabled = false;
    let mut replace = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                let _ = write!(
                    out,
                    "USAGE: tarpi plugin add <git-repo> [--rev <rev>] [--disabled] [--replace]\n"
                );
                return Ok(0);
            }
            "--rev" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    return Err(invalid("--rev requires a value".into()));
                };
                rev = Some(v.clone());
            }
            "--disabled" => disabled = true,
            "--replace" => replace = true,
            s if s.starts_with('-') => {
                return Err(invalid(format!("unknown option `{s}` for `plugin add`")))
            }
            s => {
                if repo.is_some() {
                    return Err(invalid("plugin add accepts exactly one repository".into()));
                }
                repo = Some(s.to_string());
            }
        }
        i += 1;
    }
    let repo = repo.ok_or_else(|| {
        invalid("USAGE: tarpi plugin add <git-repo> [--rev <rev>] [--disabled] [--replace]".into())
    })?;
    let opts = InstallOptions {
        repo,
        rev,
        disabled,
        replace,
    };
    let mut progress = |line: &str| {
        let _ = writeln!(err, "tarpi plugin add: {line}");
    };
    let outcome = install_plugin(plugins_dir, &opts, &mut progress)?;
    let _ = writeln!(
        out,
        "{} {} {} commit {}",
        outcome.kind.label(),
        outcome.id,
        outcome.version,
        outcome.commit
    );
    Ok(0)
}

fn cmd_remove<W: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
) -> Result<i32, PluginError> {
    let mut id: Option<String> = None;
    let mut purge = false;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => {
                let _ = write!(out, "USAGE: tarpi plugin remove <id> [--purge]\n");
                return Ok(0);
            }
            "--purge" => purge = true,
            s if s.starts_with('-') => {
                return Err(invalid(format!("unknown option `{s}` for `plugin remove`")))
            }
            s => {
                if id.is_some() {
                    return Err(invalid("plugin remove accepts exactly one id".into()));
                }
                id = Some(s.to_string());
            }
        }
    }
    let id = id.ok_or_else(|| invalid("USAGE: tarpi plugin remove <id> [--purge]".into()))?;
    let entry = remove_plugin(plugins_dir, &id, purge)?;
    let _ = writeln!(
        out,
        "removed {} {}{}",
        entry.id,
        entry.version,
        if purge { " (data purged)" } else { " (data kept)" }
    );
    Ok(0)
}

fn cmd_list<W: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
) -> Result<i32, PluginError> {
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => {
                let _ = write!(out, "USAGE: tarpi plugin list [--json]\n");
                return Ok(0);
            }
            "--json" => json = true,
            s => return Err(invalid(format!("unknown argument `{s}` for `plugin list`"))),
        }
    }
    let reg = tarpi_plugin_host::load_registry(plugins_dir)?;
    let entries = tarpi_plugin_host::list_with_health(plugins_dir)?;
    if json {
        let arr: Vec<serde_json::Value> = entries
            .iter()
            .map(|(e, h)| {
                serde_json::json!({
                    "id": e.id,
                    "version": e.version,
                    "enabled": e.enabled,
                    "abi": e.abi,
                    "commit": e.commit,
                    "short_commit": e.short_commit(),
                    "source": e.source,
                    "health": h.label(),
                    "install_dir": e.install_dir,
                    "artifact_sha256": e.artifact_sha256,
                    "assets": e.assets.iter().map(|a| serde_json::json!({"path": a.path, "sha256": a.sha256, "size": a.size})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let doc = serde_json::json!({
            "master_enabled": reg.enabled,
            "plugins": arr,
        });
        let _ = writeln!(out, "{}", serde_json::to_string_pretty(&doc).unwrap());
        return Ok(0);
    }
    let _ = writeln!(out, "master switch: {}", if reg.enabled { "enabled" } else { "disabled" });
    if entries.is_empty() {
        let _ = writeln!(out, "no plugins installed");
        return Ok(0);
    }
    let _ = writeln!(out, "{:<36} {:<10} {:<8} {:<4} {:<12} {:<20} HEALTH", "ID", "VERSION", "ENABLED", "ABI", "COMMIT", "SOURCE");
    for (e, h) in entries {
        let _ = writeln!(
            out,
            "{:<36} {:<10} {:<8} {:<4} {:<12} {:<20} {}",
            e.id,
            e.version,
            if e.enabled { "yes" } else { "no" },
            e.abi,
            e.short_commit(),
            e.source,
            h.label()
        );
    }
    Ok(0)
}

fn cmd_enable<W: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
    enable: bool,
) -> Result<i32, PluginError> {
    let mut all = false;
    let mut id: Option<String> = None;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => {
                let _ = write!(
                    out,
                    "USAGE: tarpi plugin {} <id> | --all\n",
                    if enable { "enable" } else { "disable" }
                );
                return Ok(0);
            }
            "--all" => all = true,
            s if s.starts_with('-') => {
                return Err(invalid(format!(
                    "unknown option `{s}` for `plugin {}`",
                    if enable { "enable" } else { "disable" }
                )))
            }
            s => {
                if id.is_some() {
                    return Err(invalid("expected a single plugin id or --all".into()));
                }
                id = Some(s.to_string());
            }
        }
    }
    match (all, id) {
        (true, Some(_)) => Err(invalid("use either <id> or --all, not both".into())),
        (false, None) => Err(invalid(format!(
            "USAGE: tarpi plugin {} <id> | --all",
            if enable { "enable" } else { "disable" }
        ))),
        (true, None) => {
            set_master_enabled(plugins_dir, enable)?;
            let _ = writeln!(
                out,
                "plugins master switch {}",
                if enable { "enabled" } else { "disabled" }
            );
            Ok(0)
        }
        (false, Some(id)) => {
            let e = set_plugin_enabled(plugins_dir, &id, enable)?;
            let _ = writeln!(
                out,
                "{} {} {}",
                if enable { "enabled" } else { "disabled" },
                e.id,
                e.version
            );
            Ok(0)
        }
    }
}

impl Parsed {
    #[allow(dead_code)]
    fn args(self) -> Vec<String> {
        self.args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lists_commands_and_trust_warning() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with(&[], Path::new("/nonexistent"), &mut out, &mut err).unwrap();
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("plugin add"));
        assert!(text.contains("plugin disable --all"));
        assert!(text.contains("TRUSTED"));
    }

    #[test]
    fn unknown_subcommand_and_missing_args_fail_clearly() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let e = run_with(
            &["bogus".into()],
            Path::new("/tmp/nonexistent-tarpi-plugins"),
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert!(e.message.contains("unknown"));
        let e = run_with(
            &["add".into()],
            Path::new("/tmp/nonexistent-tarpi-plugins"),
            &mut out,
            &mut err,
        )
        .unwrap_err();
        assert!(e.message.contains("USAGE"));
    }

    #[test]
    fn management_with_disable_plugins_flag_still_parses() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        // Empty temp dir -> registry defaults to empty, list succeeds.
        let dir = std::env::temp_dir().join(format!("tarpi-plugin-cli-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let code = run_with(
            &[
                "--disable-plugins".into(),
                "list".into(),
                "--json".into(),
            ],
            &dir,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(v["master_enabled"].as_bool().unwrap());
        assert!(v["plugins"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
