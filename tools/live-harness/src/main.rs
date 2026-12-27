mod ctx;
mod embedding_scenarios;
mod fixture;
mod git_scenarios;
mod interaction_scenarios;
mod mock;
mod preset_scenarios;
mod provider_probe;
mod scenarios;
mod screen;
mod screenshot;
mod sess;
mod ui_scenarios;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

pub type ScenarioFn = fn();

pub struct Cli {
    pub names: Vec<String>,
    pub components: Vec<String>,
    pub matches: Vec<String>,
    pub suite: String,
    pub list: bool,
    pub no_build: bool,
    pub jobs: usize,
    pub screenshots: Option<PathBuf>,
}

fn parse_args() -> Cli {
    let mut cli = Cli {
        names: Vec::new(),
        components: Vec::new(),
        matches: Vec::new(),
        suite: "all".to_string(),
        list: false,
        no_build: false,
        jobs: 0,
        screenshots: None,
    };
    let mut it = std::env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--component" => cli.components.push(it.next().unwrap_or_default()),
            "--match" => cli.matches.push(it.next().unwrap_or_default()),
            "--suite" => cli.suite = it.next().unwrap_or_else(|| "all".into()),
            "--list" => cli.list = true,
            "--no-build" => cli.no_build = true,
            "--jobs" => cli.jobs = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--screenshots" => cli.screenshots = it.next().map(PathBuf::from),
            other if other.starts_with("--screenshots=") => {
                cli.screenshots = Some(PathBuf::from(&other["--screenshots=".len()..]))
            }
            other if other.starts_with("--jobs=") => {
                cli.jobs = other["--jobs=".len()..].parse().unwrap_or(0)
            }
            other if other.starts_with("--component=") => cli
                .components
                .push(other["--component=".len()..].to_string()),
            other if other.starts_with("--match=") => {
                cli.matches.push(other["--match=".len()..].to_string())
            }
            other if other.starts_with("--suite=") => {
                cli.suite = other["--suite=".len()..].to_string()
            }
            other => cli.names.push(other.to_string()),
        }
    }
    cli
}

pub fn tags_for(name: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    if let Some(suffix) = name.strip_prefix("preset:") {
        out.push("presets");
        out.extend(match suffix {
            "picker" => &["prompt", "pickers", "preset-prompt"][..],
            "vars" => &["prompt", "preset-prompt"][..],
            "blocks" | "blocksedit" | "manage" => &["prompt", "managers", "preset-prompt"][..],
            "lint" | "raw" | "nopreset" => &["prompt", "preset-prompt"][..],
            "chat" | "think" | "empty_send" => &["chat", "generation", "preset-chat"][..],
            "thinkstream" => &["chat", "generation", "mouse", "preset-chat"][..],
            "editmode" => &["chat", "input", "mouse", "preset-chat"][..],
            "apimodel" => &["managers", "api", "preset-api"][..],
            "import" | "presetimport" | "importst" => &["imports", "preset-imports"][..],
            "sync" => &["sync", "preset-sync"][..],
            _ => &["preset-misc"][..],
        });
        return out;
    }
    for (comp, keys) in scenarios::COMPONENTS {
        if keys.contains(&name) {
            out.push(*comp);
        }
    }
    // Leaked static strings for component names already are &'static str.
    out
}

fn alias(token: &str) -> &str {
    match token.to_lowercase().as_str() {
        "backend" => "backends",
        "gen" => "generation",
        "chat-ops" => "chat",
        "picker" => "pickers",
        "manager" => "managers",
        "import" => "imports",
        "preset" => "presets",
        "tests" | "rust" => "unit",
        other => Box::leak(other.to_string().into_boxed_str()),
    }
}

fn select_scenarios(
    registry: &[(&'static str, ScenarioFn)],
    tokens: &[String],
    components: &[String],
    matches: &[String],
) -> (Vec<&'static str>, Vec<String>) {
    let names: Vec<&str> = registry.iter().map(|(n, _)| *n).collect();
    let mut selected: Vec<&'static str> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let add = |n: &'static str, selected: &mut Vec<&'static str>| {
        if !selected.contains(&n) {
            selected.push(n);
        }
    };
    for token in tokens {
        if let Some(n) = names.iter().find(|n| **n == token.as_str()) {
            add(n, &mut selected);
            continue;
        }
        let comp_key = alias(token);
        let hits: Vec<&str> = names
            .iter()
            .filter(|n| {
                n.to_lowercase().contains(&token.to_lowercase()) || tags_for(n).contains(&comp_key)
            })
            .copied()
            .collect();
        if hits.is_empty() {
            errors.push(format!("unknown scenario or component: {token:?}"));
        }
        for h in hits {
            add(h, &mut selected);
        }
    }
    for comp in components {
        let key = alias(comp);
        let hits: Vec<&str> = names
            .iter()
            .filter(|n| tags_for(n).contains(&key))
            .copied()
            .collect();
        if hits.is_empty() {
            errors.push(format!(
                "unknown component: {comp:?} (nothing selected in this suite)"
            ));
        }
        for h in hits {
            add(h, &mut selected);
        }
    }
    for pat in matches {
        let hits: Vec<&str> = names
            .iter()
            .filter(|n| {
                n.to_lowercase().contains(&pat.to_lowercase())
                    || tags_for(n)
                        .iter()
                        .any(|t| t.to_lowercase() == pat.to_lowercase())
            })
            .copied()
            .collect();
        if hits.is_empty() {
            errors.push(format!("no scenario matches {pat:?}"));
        }
        for h in hits {
            add(h, &mut selected);
        }
    }
    (selected, errors)
}

fn run_one(name: &'static str, fns: &HashMap<&'static str, ScenarioFn>) {
    {
        let _g = ctx::PRINT_LOCK.lock().unwrap();
        println!("== {name}");
    }
    ctx::set_current(name);
    let t0 = Instant::now();
    let f = fns[name];
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(()) => {}
        Err(e) => {
            let msg = if let Some(s) = e.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = e.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic".to_string()
            };
            ctx::check(false, &format!("exception: {msg}"));
        }
    }
    let (checks, failed) = ctx::current_counts();
    RESULTS
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .insert(name, (checks, failed));
    ctx::record_timing(
        &format!("scenario {name} wall time"),
        t0.elapsed().as_secs_f64(),
        "scenario",
    );
}

static RESULTS: Mutex<Option<HashMap<&'static str, (u64, u64)>>> = Mutex::new(None);

fn validate_suite(suite: &str) -> Result<(), String> {
    match suite {
        "core" | "presets" | "all" => Ok(()),
        other => Err(format!(
            "unknown suite {other:?} (expected core, presets or all)"
        )),
    }
}

fn check_duplicate_scenarios(registry: &[(&'static str, ScenarioFn)]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for (name, _) in registry {
        if !seen.insert(*name) {
            return Err(format!("duplicate scenario registered: {name}"));
        }
    }
    Ok(())
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let _g = ctx::PRINT_LOCK.lock().unwrap();
        eprintln!("  [panic] {info}");
    }));
    let cli = parse_args();
    if let Err(e) = validate_suite(&cli.suite) {
        println!("{e}");
        std::process::exit(2);
    }
    let shot_dir = cli
        .screenshots
        .clone()
        .or_else(|| std::env::var_os("TARPI_SCREENSHOTS").map(PathBuf::from));
    screenshot::configure(shot_dir);
    let mut registry: Vec<(&'static str, ScenarioFn)> = Vec::new();
    if cli.suite == "core" || cli.suite == "all" {
        registry.extend(scenarios::core_registry());
        registry.extend(ui_scenarios::registry());
        registry.extend(interaction_scenarios::registry());
        registry.extend(embedding_scenarios::registry());
        registry.extend(git_scenarios::registry());
    }
    if cli.suite == "presets" || cli.suite == "all" {
        registry.extend(preset_scenarios::registry());
    }
    let wants_unit = cli.names.iter().any(|n| n == "unit")
        || cli
            .components
            .iter()
            .any(|c| matches!(c.to_lowercase().as_str(), "unit" | "tests" | "rust"))
        || cli
            .matches
            .iter()
            .any(|m| "unit".starts_with(&m.to_lowercase()) || m.to_lowercase() == "unit");
    if wants_unit {
        registry.push(("unit", scenarios::sc_unit));
    }
    if let Err(e) = check_duplicate_scenarios(&registry) {
        println!("{e}");
        std::process::exit(2);
    }
    let fns: HashMap<&'static str, ScenarioFn> = registry.iter().copied().collect();

    let (names, errors) = select_scenarios(&registry, &cli.names, &cli.components, &cli.matches);
    if !errors.is_empty() {
        let mut avail: Vec<&str> = Vec::new();
        for n in registry.iter().map(|(n, _)| *n) {
            for t in tags_for(n) {
                if !avail.contains(&t) {
                    avail.push(t);
                }
            }
        }
        for e in &errors {
            println!("{e}");
        }
        println!("components: {}", avail.join(", "));
        println!(
            "scenarios: {}",
            registry
                .iter()
                .map(|(n, _)| *n)
                .collect::<Vec<_>>()
                .join(", ")
        );
        std::process::exit(2);
    }
    let names: Vec<&'static str> = if names.is_empty() {
        registry.iter().map(|(n, _)| *n).collect()
    } else {
        names
    };
    if names.is_empty() {
        println!("no scenarios selected");
        std::process::exit(2);
    }
    if cli.list {
        for n in &names {
            println!("{n}  [{}]", tags_for(n).join(", "));
        }
        return;
    }
    println!("running {} scenario(s): {}", names.len(), names.join(", "));
    if !cli.no_build {
        let mut build = std::process::Command::new("cargo");
        build.arg("build");
        if let Ok(features) = std::env::var("TARPI_LIVE_FEATURES") {
            let features = features.trim();
            if !features.is_empty() {
                build.args(["--features", features]);
            }
        }
        let status = build
            .current_dir(fixture::root())
            .status()
            .expect("cargo build");
        assert!(status.success(), "cargo build failed");
    }
    if !fixture::binary().exists() {
        println!("target/debug/tarpi is missing (run cargo build)");
        std::process::exit(2);
    }

    *RESULTS.lock().unwrap() = Some(HashMap::new());

    let sequential: Vec<&'static str> = names
        .iter()
        .filter(|n| **n == "unit" || **n == "audit")
        .copied()
        .collect();
    let parallel: Vec<&'static str> = names
        .iter()
        .filter(|n| !sequential.contains(n))
        .copied()
        .collect();

    for n in &sequential {
        run_one(n, &fns);
    }

    let mut jobs = cli.jobs;
    if jobs == 0 {
        jobs = std::env::var("TARPI_HARNESS_JOBS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
    }
    if jobs == 0 {
        jobs = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(12);
    }
    if jobs > 1 && parallel.len() > 1 {
        println!(
            "running {} core scenario(s) on {jobs} workers",
            parallel.len()
        );
        let next = AtomicUsize::new(0);
        let fns = &fns;
        let parallel = &parallel;
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                let next = &next;
                scope.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= parallel.len() {
                        break;
                    }
                    run_one(parallel[i], fns);
                });
            }
        });
    } else {
        for n in &parallel {
            run_one(n, &fns);
        }
    }

    let order: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    {
        let mut timings = ctx::TIMINGS.lock().unwrap();
        timings
            .0
            .sort_by_key(|e| order.get(e.0.as_str()).copied().unwrap_or(usize::MAX));
    }

    let results = RESULTS.lock().unwrap().take().unwrap();
    let total_checks: u64 = results.values().map(|(c, _)| *c).sum();
    let failed: Vec<(&str, u64)> = results
        .iter()
        .filter(|(_, (_, f))| *f > 0)
        .map(|(n, (_, f))| (*n, *f))
        .collect();
    let passed = names
        .iter()
        .filter(|n| !failed.iter().any(|(f, _)| *f == **n))
        .count();

    println!();
    {
        let timings = ctx::TIMINGS.lock().unwrap();
        if !timings.0.is_empty() {
            println!("TIMINGS (input -> awaited screen frame, unless labelled cli/scenario):");
            for (scen, label, secs, kind) in &timings.0 {
                println!("  {:8.0}ms  [{kind}] {scen}: {label}", secs * 1000.0);
            }
            let mut slowest: Vec<_> = timings.0.iter().filter(|t| t.3 == "interaction").collect();
            slowest.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
            if !slowest.is_empty() {
                println!("slowest interactions:");
                for (scen, label, secs, _) in slowest.iter().take(15) {
                    println!("  {:8.0}ms  {scen}: {label}", secs * 1000.0);
                }
            }
            println!();
        }
    }
    if let Some(index) = screenshot::write_index() {
        if let Some(dir) = screenshot::dir() {
            println!(
                "screenshots: {} saved to {} (index: {})",
                screenshot::count(),
                dir.display(),
                index.display()
            );
        }
    }
    println!(
        "scenarios: {passed} passed, {} failed ({total_checks} checks total)",
        failed.len()
    );
    let failures = ctx::FAILURES.lock().unwrap().0.clone();
    if !failures.is_empty() {
        println!("FAILURES ({}):", failures.len());
        for f in &failures {
            println!("  - {f}");
        }
        std::process::exit(1);
    }
    println!("ALL SCENARIOS PASSED");
}

pub fn root_path() -> &'static Path {
    Box::leak(fixture::root().into_boxed_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_rejects_unknown_suites_and_duplicate_names() {
        assert!(validate_suite("core").is_ok());
        assert!(validate_suite("presets").is_ok());
        assert!(validate_suite("all").is_ok());
        assert!(validate_suite("typo").is_err());

        fn dummy() {}
        let ok = [("a", dummy as ScenarioFn), ("b", dummy)];
        assert!(check_duplicate_scenarios(&ok).is_ok());
        let dup = [("a", dummy as ScenarioFn), ("a", dummy)];
        assert!(check_duplicate_scenarios(&dup).is_err());
    }
}
