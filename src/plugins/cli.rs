//! `tarpi plugin ...` management CLI. Management never loads plugin code.
//! It reads and writes the local registry even under `--disable-plugins`.

use std::io::{IsTerminal, Read, Write};
use std::path::Path;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tarpi_plugin_host::{
    clone_plugin_repo, display_source, install_cloned_plugin, install_cloned_plugin_prebuilt,
    install_offline_prebuilt_archive, load_registry, local_prebuilt_archive, normalize_source,
    remove_plugin, resolve_repo_spec, set_master_enabled, set_plugin_enabled, GroupMember,
    InstallEvent, InstallOptions, InstallOutcome, RepoManifestInfo,
};
use tarpi_plugin_protocol::{InstalledPlugin, PluginError};

pub const HELP: &str = "\
Manage native tarpi plugins (stored under the local config directory).

Plugins are identified by their repository: a full URL or GitHub `owner/repo`.

USAGE:
    tarpi plugin add <repo>[:<member>] [--rev <rev>] [--disabled] [--replace] [--all] [--quiet]
    tarpi plugin add <archive.tar.gz> --prebuilt [--disabled] [--replace] [--quiet]
    tarpi plugin add <repo>[:<member>] --prebuilt [--rev <rev>] [--disabled] [--replace] [--all] [--quiet]
    tarpi plugin remove <repo> [--purge]
    tarpi plugin list [--json]
    tarpi plugin ls [--json]
    tarpi plugin enable <repo>
    tarpi plugin disable <repo>
    tarpi plugin enable --all
    tarpi plugin disable --all

REPOS:
    owner/repo
    owner/repo:member
    https://github.com/owner/repo
    file:///absolute/path/to/plugin   (source build copies folder; no Git/commit needed)
    /path/to/plugin.tar.gz          (offline prebuilt archive, with --prebuilt)

GROUPED REPOSITORIES:
    A repository may list several plugin directories in its tarpi-plugin.toml
    using `[group]` and `paths = [...]`. `plugin add <repo>:<member>` installs
    one member directly without prompting. Without a member selector `plugin
    add` fetches it, shows a CLI checklist starting with all members off
    (Space toggle, a toggle all, Enter install, Esc/Ctrl+C cancel), and
    installs the selected plugins. `--all` installs every member without
    prompting.

ADD OPTIONS:
    `add` streams progress and cargo build logs to stderr by default.
    --prebuilt downloads a release `.tar.gz` from the repository's GitHub
    Release using `prebuilt.json` (or installs a local `.tar.gz` archive
    offline), verifies its checksum/size/metadata, and never runs cargo/rustc.
    Source build remains the default; there is no auto-prebuilt fallback and
    no --source flag.
    --quiet suppresses progress and build logs; the installed summary is
    still printed to stdout.

PLUGINS ARE NATIVE TRUSTED CODE:
    Installing from source runs `cargo build` (including its build scripts);
    installing prebuilt or loading a plugin executes native code in-process
    with your full user account: files, network, processes, API keys, chats,
    and memory. There are no permissions or sandbox and prebuilt binaries are
    trusted exactly like source builds. `add` does not load the built plugin
    (descriptor verification opens it without calling init).

DISABLE GATES:
    tarpi --disable-plugins ...     one process, no plugin opened/called
    TARPI_DISABLE_PLUGINS=1 ...     one process (truthy: 1,true,yes,on)
    tarpi plugin disable --all      persisted master switch off
    tarpi plugin disable <repo>     persisted per-plugin disable

PATHS:
    $XDG_CONFIG_HOME/tarpi/plugins/registry.json   local registry (never synced)
";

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

fn write_outcome<W: Write>(out: &mut W, outcome: &InstallOutcome) {
    let origin = match &outcome.prebuilt {
        Some(p) => format!(
            " (prebuilt {}, target {})",
            p.release_tag.as_deref().unwrap_or("offline"),
            p.target
        ),
        None => String::new(),
    };
    let _ = writeln!(
        out,
        "{} {} {} commit {}{}",
        outcome.kind.label(),
        display_source(&outcome.source, outcome.source_path.as_deref()),
        outcome.version,
        outcome.commit,
        origin
    );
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
    let mut all = false;
    let mut quiet = false;
    let mut prebuilt = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                let _ = write!(
                    out,
                    "USAGE: tarpi plugin add <repo>[:<member>] [--rev <rev>] [--disabled] [--replace] [--all] [--quiet] [--prebuilt]\n       tarpi plugin add <archive.tar.gz> --prebuilt [--disabled] [--replace] [--quiet]\n"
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
            "--all" => all = true,
            "--quiet" => quiet = true,
            "--prebuilt" => prebuilt = true,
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
    let raw_repo = repo.ok_or_else(|| {
        invalid(
            "USAGE: tarpi plugin add <repo>[:<member>] [--rev <rev>] [--disabled] [--replace] [--all] [--quiet] [--prebuilt]"
                .into(),
        )
    })?;
    let mut events = |event: InstallEvent| {
        if quiet {
            return;
        }
        match event {
            InstallEvent::Progress(line) => {
                let _ = writeln!(err, "tarpi plugin add: {line}");
            }
            InstallEvent::Build(line) => {
                let _ = writeln!(err, "{line}");
            }
        }
    };
    if prebuilt {
        if let Some(archive) = local_prebuilt_archive(&raw_repo)? {
            if all {
                return Err(invalid(
                    "--all cannot be used with an offline prebuilt archive".into(),
                ));
            }
            let opts = InstallOptions {
                repo: raw_repo,
                rev,
                disabled,
                replace,
                prebuilt: true,
            };
            let outcome =
                install_offline_prebuilt_archive(plugins_dir, &archive, &opts, &mut events)?;
            write_outcome(out, &outcome);
            return Ok(0);
        }
    }
    let (repo, member_path) = split_add_selector(&raw_repo)?;
    if all && member_path.is_some() {
        return Err(invalid(
            "use either a group member selector or --all, not both".into(),
        ));
    }
    let opts = InstallOptions {
        repo,
        rev,
        disabled,
        replace,
        prebuilt,
    };
    let cloned = clone_plugin_repo(plugins_dir, &opts, &mut events)?;
    match cloned.manifest().clone() {
        RepoManifestInfo::Plugin(manifest) => {
            if let Some(path) = &member_path {
                return Err(invalid(format!(
                    "repository is not a grouped plugin repository; cannot select member `{path}`"
                )));
            }
            let outcome = if prebuilt {
                install_cloned_plugin_prebuilt(&cloned, None, &manifest, &opts, &mut events)?
            } else {
                install_cloned_plugin(&cloned, None, &manifest, &opts, &mut events)?
            };
            write_outcome(out, &outcome);
            Ok(0)
        }
        RepoManifestInfo::Group {
            name, members, ..
        } => {
            let selected = if let Some(path) = &member_path {
                let want = normalize_member_path(path);
                if want.is_empty() {
                    return Err(invalid("group member path is empty".into()));
                }
                let Some(idx) = members.iter().position(|member| member.path == want) else {
                    let available = members
                        .iter()
                        .map(|member| member.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(invalid(format!(
                        "group member `{want}` not found in repository (available: {available})"
                    )));
                };
                vec![idx]
            } else if all {
                (0..members.len()).collect::<Vec<_>>()
            } else {
                let title = name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| display_source(cloned.repo(), None));
                match select_group_members(&title, &members, out)? {
                    Some(indices) => indices,
                    None => {
                        let _ = writeln!(err, "tarpi plugin add: selection cancelled");
                        return Ok(1);
                    }
                }
            };
            if selected.is_empty() {
                let _ = writeln!(err, "tarpi plugin add: no plugins selected");
                return Ok(0);
            }
            for idx in selected {
                let member = &members[idx];
                let outcome = if prebuilt {
                    install_cloned_plugin_prebuilt(
                        &cloned,
                        Some(&member.path),
                        &member.manifest,
                        &opts,
                        &mut events,
                    )?
                } else {
                    install_cloned_plugin(
                        &cloned,
                        Some(&member.path),
                        &member.manifest,
                        &opts,
                        &mut events,
                    )?
                };
                write_outcome(out, &outcome);
            }
            Ok(0)
        }
    }
}

fn normalize_member_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

fn split_colon_member(selector: &str) -> Option<(String, String)> {
    let (base, raw_path) = selector.rsplit_once(':')?;
    if base.is_empty() || raw_path.is_empty() {
        return None;
    }
    let path = normalize_member_path(raw_path);
    if path.is_empty() {
        return None;
    }
    // Keep URL schemes/ports and SCP-style `git@host:owner/repo` intact.
    if let Some((_scheme, rest)) = base.split_once("://") {
        if !rest.contains('/') {
            return None;
        }
    } else if !(base.contains('/') || base.contains('\\') || Path::new(base).exists()) {
        return None;
    }
    Some((base.to_string(), path))
}

fn split_slash_member(s: &str) -> Option<(String, String)> {
    if s.contains("://")
        || s.starts_with("git@")
        || s.starts_with('/')
        || s.starts_with('.')
        || s.starts_with('~')
        || s.contains('\\')
        || s.chars().any(char::is_whitespace)
        || Path::new(s).exists()
    {
        return None;
    }
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() > 2 && parts.iter().all(|p| !p.is_empty()) {
        let repo = format!("{}/{}", parts[0], parts[1]);
        let path = normalize_member_path(&parts[2..].join("/"));
        if !path.is_empty() {
            return Some((repo, path));
        }
    }
    None
}

fn split_add_selector(selector: &str) -> Result<(String, Option<String>), PluginError> {
    let s = selector.trim();
    if s.is_empty() {
        return Err(invalid(
            "repository URL, GitHub `owner/repo`, or local path is required".into(),
        ));
    }
    if !Path::new(s).exists() {
        if let Some((repo, path)) = split_colon_member(s) {
            return Ok((repo, Some(path)));
        }
        if let Some((repo, path)) = split_slash_member(s) {
            return Ok((repo, Some(path)));
        }
    }
    Ok((s.to_string(), None))
}

fn split_selector(selector: &str) -> Result<(String, Option<String>), PluginError> {
    let s = selector.trim();
    if s.is_empty() {
        return Err(invalid("plugin repository is required".into()));
    }
    if !Path::new(s).exists() {
        if let Some((repo, path)) = split_colon_member(s) {
            return Ok((repo, Some(path)));
        }
    }
    if let Some((base, path)) = s.rsplit_once('#') {
        if !base.is_empty() && !path.is_empty() && base.contains('/') {
            let path = normalize_member_path(path);
            if !path.is_empty() {
                return Ok((base.to_string(), Some(path)));
            }
        }
    }
    if !Path::new(s).exists() {
        if let Some((repo, path)) = split_slash_member(s) {
            return Ok((repo, Some(path)));
        }
    }
    Ok((s.to_string(), None))
}

fn resolve_installed(
    plugins_dir: &Path,
    selector: &str,
) -> Result<Vec<InstalledPlugin>, PluginError> {
    let (repo, path) = split_selector(selector)?;
    let want = normalize_source(&resolve_repo_spec(&repo)?);
    let reg = load_registry(plugins_dir)?;
    let mut matches: Vec<InstalledPlugin> = reg
        .plugins
        .values()
        .filter(|e| {
            normalize_source(&e.source) == want
                && path
                    .as_deref()
                    .map_or(true, |p| e.source_path.as_deref() == Some(p))
        })
        .cloned()
        .collect();
    matches.sort_by(|a, b| a.id.cmp(&b.id));
    if matches.is_empty() {
        return Err(PluginError::new(
            "not_found",
            format!("no installed plugin matches `{selector}`"),
        ));
    }
    Ok(matches)
}

fn cmd_remove<W: Write>(
    args: &[String],
    plugins_dir: &Path,
    out: &mut W,
) -> Result<i32, PluginError> {
    let mut target: Option<String> = None;
    let mut purge = false;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => {
                let _ = write!(out, "USAGE: tarpi plugin remove <repo> [--purge]\n");
                return Ok(0);
            }
            "--purge" => purge = true,
            s if s.starts_with('-') => {
                return Err(invalid(format!("unknown option `{s}` for `plugin remove`")))
            }
            s => {
                if target.is_some() {
                    return Err(invalid("plugin remove accepts exactly one repository".into()));
                }
                target = Some(s.to_string());
            }
        }
    }
    let target =
        target.ok_or_else(|| invalid("USAGE: tarpi plugin remove <repo> [--purge]".into()))?;
    let matches = resolve_installed(plugins_dir, &target)?;
    for matched in matches {
        let entry = remove_plugin(plugins_dir, &matched.id, purge)?;
        let _ = writeln!(
            out,
            "removed {} {}{}",
            display_source(&entry.source, entry.source_path.as_deref()),
            entry.version,
            if purge { " (data purged)" } else { " (data kept)" }
        );
    }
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
    let reg = load_registry(plugins_dir)?;
    let entries = tarpi_plugin_host::list_with_health(plugins_dir)?;
    if json {
        let arr: Vec<serde_json::Value> = entries
            .iter()
            .map(|(e, h)| {
                serde_json::json!({
                    "plugin": display_source(&e.source, e.source_path.as_deref()),
                    "name": e.name,
                    "version": e.version,
                    "enabled": e.enabled,
                    "abi": e.abi,
                    "commit": e.commit,
                    "short_commit": e.short_commit(),
                    "source": e.source,
                    "source_path": e.source_path,
                    "health": h.label(),
                    "origin": e.origin(),
                    "target": e.build.target,
                    "prebuilt": e.prebuilt,
                    "build": e.build,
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
    let _ = writeln!(
        out,
        "master switch: {}",
        if reg.enabled { "enabled" } else { "disabled" }
    );
    if entries.is_empty() {
        let _ = writeln!(out, "no plugins installed");
        return Ok(0);
    }
    let _ = writeln!(
        out,
        "{:<36} {:<10} {:<8} {:<4} {:<12} {:<9} {:<28} HEALTH",
        "PLUGIN", "VERSION", "ENABLED", "ABI", "COMMIT", "ORIGIN", "TARGET"
    );
    for (e, h) in entries {
        let _ = writeln!(
            out,
            "{:<36} {:<10} {:<8} {:<4} {:<12} {:<9} {:<28} {}",
            display_source(&e.source, e.source_path.as_deref()),
            e.version,
            if e.enabled { "yes" } else { "no" },
            e.abi,
            e.short_commit(),
            e.origin(),
            e.build.target,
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
    let mut target: Option<String> = None;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => {
                let _ = write!(
                    out,
                    "USAGE: tarpi plugin {} <repo> | --all\n",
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
                if target.is_some() {
                    return Err(invalid("expected a single plugin repository or --all".into()));
                }
                target = Some(s.to_string());
            }
        }
    }
    match (all, target) {
        (true, Some(_)) => Err(invalid("use either <repo> or --all, not both".into())),
        (false, None) => Err(invalid(format!(
            "USAGE: tarpi plugin {} <repo> | --all",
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
        (false, Some(target)) => {
            let matches = resolve_installed(plugins_dir, &target)?;
            for matched in matches {
                let e = set_plugin_enabled(plugins_dir, &matched.id, enable)?;
                let _ = writeln!(
                    out,
                    "{} {} {}",
                    if enable { "enabled" } else { "disabled" },
                    display_source(&e.source, e.source_path.as_deref()),
                    e.version
                );
            }
            Ok(0)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectKey {
    Up,
    Down,
    Toggle,
    Submit,
    Cancel,
    ToggleAll,
    Other,
}

struct Checklist {
    selected: Vec<bool>,
    cursor: usize,
}

impl Checklist {
    fn new(count: usize) -> Self {
        Self {
            selected: vec![false; count],
            cursor: 0,
        }
    }

    fn handle(&mut self, key: SelectKey) -> Option<Option<Vec<usize>>> {
        match key {
            SelectKey::Up => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                }
            }
            SelectKey::Down => {
                if self.cursor + 1 < self.selected.len() {
                    self.cursor += 1;
                }
            }
            SelectKey::Toggle => {
                if let Some(v) = self.selected.get_mut(self.cursor) {
                    *v = !*v;
                }
            }
            SelectKey::ToggleAll => {
                let all_on = self.selected.iter().all(|b| *b);
                for b in &mut self.selected {
                    *b = !all_on;
                }
            }
            SelectKey::Submit => {
                let picked = self
                    .selected
                    .iter()
                    .enumerate()
                    .filter_map(|(i, on)| (*on).then_some(i))
                    .collect();
                return Some(Some(picked));
            }
            SelectKey::Cancel => return Some(None),
            SelectKey::Other => {}
        }
        None
    }
}

fn selector_lines(title: &str, members: &[GroupMember], state: &Checklist) -> Vec<String> {
    let mut lines = vec![format!(
        "Select plugins from {title} (Space toggle, a all, Enter install, Esc/Ctrl+C):"
    )];
    for (i, member) in members.iter().enumerate() {
        let cursor = if i == state.cursor { ">" } else { " " };
        let mark = if state.selected.get(i).copied().unwrap_or(false) {
            "x"
        } else {
            " "
        };
        lines.push(format!("{cursor} [{mark}] {}", member.path));
    }
    lines
}

fn wrap_checklist_line(line: &str, width: usize) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = line.chars().collect();
    chars
        .chunks(width.max(1))
        .map(|chunk| chunk.iter().collect())
        .collect()
}

/// Whether raw ANSI cursor control is usable on this terminal. On Windows
/// this also enables virtual-terminal processing for the output console;
/// without it the checklist's cursor-up/clear redraws would print literal
/// escape text and every selection update would append a new screen instead
/// of re-rendering in place.
fn ansi_terminal() -> bool {
    #[cfg(windows)]
    {
        crossterm::ansi_support::supports_ansi()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn redraw_previous(out: &mut dyn Write, previous: usize, ansi: bool) -> Result<(), String> {
    if ansi {
        write!(out, "\x1b[{}A\r\x1b[J", previous).map_err(|e| e.to_string())
    } else {
        #[cfg(windows)]
        {
            // Legacy Windows consoles: crossterm runs these through WinAPI
            // when ANSI support is unavailable.
            let mut io = std::io::stdout();
            crossterm::execute!(io, crossterm::cursor::MoveUp(previous.min(u16::MAX as usize) as u16))
                .and_then(|_| crossterm::execute!(io, crossterm::cursor::MoveToColumn(0)))
                .and_then(|_| {
                    crossterm::execute!(
                        io,
                        crossterm::terminal::Clear(crossterm::terminal::ClearType::FromCursorDown)
                    )
                })
                .map_err(|e| e.to_string())
        }
        #[cfg(not(windows))]
        {
            let _ = (out, previous);
            Ok(())
        }
    }
}

fn draw_checklist_mode(
    out: &mut dyn Write,
    lines: &[String],
    previous: &mut usize,
    ansi: bool,
) -> Result<(), String> {
    let cols = crossterm::terminal::size()
        .ok()
        .map(|(c, _)| c as usize)
        .filter(|c| *c > 0)
        .unwrap_or(80);
    // Keep one spare column so a full row never leaves a pending auto-wrap
    // that would throw off the next redraw's cursor-up count.
    let width = cols.saturating_sub(1).max(1);
    let rows: Vec<String> = lines
        .iter()
        .flat_map(|line| wrap_checklist_line(line, width))
        .collect();
    if *previous > 0 {
        redraw_previous(out, *previous, ansi)?;
    }
    for row in &rows {
        // Raw mode disables newline-to-carriage-return translation, so reset
        // the column explicitly before every visual row.
        writeln!(out, "\r{row}").map_err(|e| e.to_string())?;
    }
    *previous = rows.len();
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
fn draw_checklist(
    out: &mut dyn Write,
    lines: &[String],
    previous: &mut usize,
) -> Result<(), String> {
    draw_checklist_mode(out, lines, previous, true)
}

fn clear_checklist_mode(out: &mut dyn Write, previous: &mut usize, ansi: bool) {
    if *previous > 0 {
        let _ = redraw_previous(out, *previous, ansi);
        let _ = out.flush();
        *previous = 0;
    }
}

struct RawModeGuard {
    active: bool,
    ansi: bool,
}

impl RawModeGuard {
    fn enter(out: &mut dyn Write, ansi: bool) -> Result<Self, String> {
        crossterm::terminal::enable_raw_mode()
            .map_err(|e| format!("enable terminal raw mode: {e}"))?;
        if ansi {
            let _ = write!(out, "\x1b[?25l");
            let _ = out.flush();
        } else {
            #[cfg(windows)]
            let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Hide);
        }
        Ok(Self { active: true, ansi })
    }

    fn leave(&mut self, out: &mut dyn Write) {
        if self.active {
            if self.ansi {
                let _ = write!(out, "\x1b[?25h");
                let _ = out.flush();
            } else {
                #[cfg(windows)]
                let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Show);
            }
            let _ = crossterm::terminal::disable_raw_mode();
            self.active = false;
        }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::terminal::disable_raw_mode();
            self.active = false;
        }
    }
}

fn select_key_from_key_event(key: KeyEvent) -> SelectKey {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return SelectKey::Cancel;
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => SelectKey::Up,
        KeyCode::Down | KeyCode::Char('j') => SelectKey::Down,
        KeyCode::Char(' ') => SelectKey::Toggle,
        KeyCode::Char('a') | KeyCode::Char('A') => SelectKey::ToggleAll,
        KeyCode::Enter => SelectKey::Submit,
        KeyCode::Esc | KeyCode::Char('q') => SelectKey::Cancel,
        _ => SelectKey::Other,
    }
}

fn read_tty_key() -> Result<SelectKey, String> {
    loop {
        let ev = event::read().map_err(|e| format!("read terminal key: {e}"))?;
        if let Event::Key(key) = ev {
            if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                return Ok(select_key_from_key_event(key));
            }
        }
    }
}

fn read_pipe_key() -> Result<SelectKey, String> {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut byte = [0u8; 1];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok(SelectKey::Cancel),
            Ok(_) => break,
            Err(e) => return Err(format!("read key: {e}")),
        }
    }
    Ok(match byte[0] {
        b' ' => SelectKey::Toggle,
        b'\r' | b'\n' => SelectKey::Submit,
        b'k' => SelectKey::Up,
        b'j' => SelectKey::Down,
        b'a' | b'A' => SelectKey::ToggleAll,
        3 | 27 => {
            if byte[0] == 27 && input.read(&mut byte).is_ok() && byte[0] == b'[' {
                if input.read(&mut byte).is_ok() {
                    match byte[0] {
                        b'A' => return Ok(SelectKey::Up),
                        b'B' => return Ok(SelectKey::Down),
                        _ => {}
                    }
                }
            }
            SelectKey::Cancel
        }
        _ => SelectKey::Other,
    })
}

fn select_group_members(
    title: &str,
    members: &[GroupMember],
    out: &mut dyn Write,
) -> Result<Option<Vec<usize>>, PluginError> {
    if members.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // Only a real terminal needs the Windows ANSI probe; piped input keeps
    // the byte-for-byte checklist output existing scripts expect.
    let ansi = !tty || ansi_terminal();
    let mut raw = if tty {
        Some(RawModeGuard::enter(out, ansi).map_err(invalid)?)
    } else {
        None
    };
    let mut checklist = Checklist::new(members.len());
    let mut previous = 0usize;
    let result: Result<Option<Vec<usize>>, String> = (|| loop {
        let lines = selector_lines(title, members, &checklist);
        draw_checklist_mode(out, &lines, &mut previous, ansi)?;
        let key = if tty {
            read_tty_key()?
        } else {
            read_pipe_key()?
        };
        if let Some(done) = checklist.handle(key) {
            return Ok(done);
        }
    })();
    if let Some(raw) = raw.as_mut() {
        raw.leave(out);
    }
    clear_checklist_mode(out, &mut previous, ansi);
    result.map_err(|e| PluginError::new("plugin_error", e))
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
        assert!(text.contains("--quiet"));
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
    fn checklist_starts_empty_and_toggles_items_before_submitting() {
        let mut c = Checklist::new(2);
        assert_eq!(c.selected, vec![false, false]);
        assert_eq!(c.handle(SelectKey::Toggle), None);
        assert_eq!(c.selected, vec![true, false]);
        assert_eq!(c.handle(SelectKey::Down), None);
        assert_eq!(c.handle(SelectKey::Toggle), None);
        assert_eq!(c.selected, vec![true, true]);
        assert_eq!(c.handle(SelectKey::ToggleAll), None);
        assert_eq!(c.selected, vec![false, false]);
        assert_eq!(c.handle(SelectKey::ToggleAll), None);
        assert_eq!(c.selected, vec![true, true]);
        assert_eq!(c.handle(SelectKey::Down), None);
        assert_eq!(c.handle(SelectKey::Up), None);
        assert_eq!(c.handle(SelectKey::Toggle), None);
        assert_eq!(c.selected, vec![false, true]);
        assert_eq!(c.handle(SelectKey::Submit), Some(Some(vec![1])));
        assert_eq!(Checklist::new(2).handle(SelectKey::Cancel), Some(None));
        assert_eq!(Checklist::new(2).handle(SelectKey::Submit), Some(Some(Vec::new())));
    }

    #[test]
    fn ctrl_c_cancels_checklist_in_raw_mode() {
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(select_key_from_key_event(key), SelectKey::Cancel);
        let plain = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        assert_eq!(select_key_from_key_event(plain), SelectKey::Other);
    }

    #[test]
    fn checklist_long_lines_wrap_into_counted_visual_rows() {
        assert_eq!(
            wrap_checklist_line("abcdefgh", 3),
            vec!["abc".to_string(), "def".to_string(), "gh".to_string()]
        );
        assert_eq!(wrap_checklist_line("", 3), vec![String::new()]);
        assert_eq!(wrap_checklist_line("abc", 1), vec!["a".to_string(), "b".to_string(), "c".to_string()]);
    }

    #[test]
    fn checklist_rows_start_at_column_zero_in_raw_mode() {
        let mut out = Vec::new();
        let mut previous = 0;
        draw_checklist(
            &mut out,
            &["Select:".to_string(), "> [x] one".to_string(), "  [x] two".to_string()],
            &mut previous,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\rSelect:\n\r> [x] one\n\r  [x] two\n"
        );
    }

    #[test]
    fn checklist_redraw_rewinds_previous_visual_rows() {
        let mut out = Vec::new();
        let mut previous = 2;
        draw_checklist(
            &mut out,
            &["Select:".to_string(), "> [x] one".to_string()],
            &mut previous,
        )
        .unwrap();
        assert_eq!(previous, 2);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[2A\r\x1b[J\rSelect:\n\r> [x] one\n"
        );
    }

    #[test]
    fn selectors_use_repo_specs_and_group_member_paths() {
        assert_eq!(split_selector("acme/plugins").unwrap(), ("acme/plugins".to_string(), None));
        assert_eq!(
            split_selector("acme/plugins:plugin1").unwrap(),
            ("acme/plugins".to_string(), Some("plugin1".to_string()))
        );
        assert_eq!(
            split_selector("acme/plugins/plugin1").unwrap(),
            ("acme/plugins".to_string(), Some("plugin1".to_string()))
        );
        assert_eq!(
            split_selector("https://github.com/acme/plugins").unwrap(),
            ("https://github.com/acme/plugins".to_string(), None)
        );
        assert_eq!(
            split_selector("https://github.com/acme/plugins:plugin1").unwrap(),
            ("https://github.com/acme/plugins".to_string(), Some("plugin1".to_string()))
        );
        assert_eq!(
            split_selector("https://github.com:443/acme/plugins").unwrap(),
            ("https://github.com:443/acme/plugins".to_string(), None)
        );
        assert_eq!(
            split_selector("file:///tmp/tarpi-plugins#plugin1").unwrap(),
            ("file:///tmp/tarpi-plugins".to_string(), Some("plugin1".to_string()))
        );
        assert_eq!(
            split_selector("file:///tmp/tarpi-plugins:plugin1").unwrap(),
            ("file:///tmp/tarpi-plugins".to_string(), Some("plugin1".to_string()))
        );
        assert_eq!(
            split_add_selector("acme/plugins:member-one").unwrap(),
            ("acme/plugins".to_string(), Some("member-one".to_string()))
        );
        assert_eq!(
            split_add_selector("git@github.com:acme/plugins").unwrap(),
            ("git@github.com:acme/plugins".to_string(), None)
        );
        assert_eq!(
            split_add_selector("git@github.com:acme/plugins:ext").unwrap(),
            ("git@github.com:acme/plugins".to_string(), Some("ext".to_string()))
        );
        assert_eq!(
            split_add_selector("file:///tmp/tarpi-plugins#main").unwrap(),
            ("file:///tmp/tarpi-plugins#main".to_string(), None)
        );
    }

    #[test]
    fn management_uses_repo_selectors_not_plugin_ids() {
        use std::sync::Arc;
        use tarpi_plugin_protocol::{InstalledPlugin, PluginManifest, PluginRegistry};
        let dir = std::env::temp_dir().join(format!(
            "tarpi-plugin-cli-selector-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        tarpi_plugin_host::ensure_layout(&dir).unwrap();
        let make = |id: &str, path: Option<&str>| InstalledPlugin {
            id: id.to_string(),
            version: "0.1.0".into(),
            abi: 1,
            name: "Test".into(),
            description: String::new(),
            source: "https://github.com/acme/plugins".into(),
            source_path: path.map(str::to_string),
            requested_ref: None,
            commit: "a".repeat(40),
            artifact: format!("store/{id}/0.1.0-aaaaaaaaaaaa/plugin.so"),
            artifact_sha256: "b".repeat(64),
            assets: Vec::new(),
            install_dir: format!("store/{id}/0.1.0-aaaaaaaaaaaa"),
            installed_at: "1".into(),
            manifest: PluginManifest {
                id: id.into(),
                name: "Test".into(),
                version: "0.1.0".into(),
                abi: 1,
                description: String::new(),
                crate_name: None,
                requires: Vec::new(),
                assets: Vec::new(),
            },
            build: Default::default(),
            prebuilt: None,
            enabled: true,
        };
        let mut reg = PluginRegistry::default();
        reg.plugins.insert("org.example.one".into(), make("org.example.one", Some("one")));
        reg.plugins.insert("org.example.two".into(), make("org.example.two", Some("two")));
        tarpi_plugin_host::save_registry(&dir, &mut reg).unwrap();
        let all = resolve_installed(&dir, "acme/plugins").unwrap();
        assert_eq!(all.len(), 2);
        let one = resolve_installed(&dir, "https://github.com/acme/plugins#one").unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "org.example.one");
        let one_shorthand = resolve_installed(&dir, "acme/plugins/one").unwrap();
        assert_eq!(one_shorthand.len(), 1);
        assert!(resolve_installed(&dir, "org.example.one").is_err());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let args: Vec<String> = vec!["list".into()];
        assert_eq!(run_with(&args, &dir, &mut out, &mut err).unwrap(), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("acme/plugins/one"), "{text}");
        assert!(!text.contains("org.example.one"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = Arc::new(());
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
