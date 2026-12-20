//! Scenario bookkeeping: per-thread current scenario, check
//! recording, interaction timings. Mirrors the Python harness's
//! `check` / `record_timing` globals, thread-local edition.

use std::cell::Cell;
use std::sync::Mutex;

pub struct Failures(pub Vec<String>);
pub struct Timings(pub Vec<(String, String, f64, String)>);

pub static FAILURES: Mutex<Failures> = Mutex::new(Failures(Vec::new()));
pub static TIMINGS: Mutex<Timings> = Mutex::new(Timings(Vec::new()));
pub static PRINT_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static CURRENT_NAME: Cell<Option<*const str>> = const { Cell::new(None) };
    static CURRENT_CHECKS: Cell<u64> = const { Cell::new(0) };
    static CURRENT_FAILED: Cell<u64> = const { Cell::new(0) };
}

/// Leaked &'static str for the thread-local name pointer (scenario
/// names are 'static registry keys, so this is sound).
pub fn set_current(name: &'static str) {
    CURRENT_NAME.with(|c| c.set(Some(name as *const str)));
    CURRENT_CHECKS.with(|c| c.set(0));
    CURRENT_FAILED.with(|c| c.set(0));
}

pub fn current_name() -> String {
    CURRENT_NAME
        .with(|c| c.get())
        .map(|p| unsafe { &*p }.to_string())
        .unwrap_or_else(|| "?".to_string())
}

pub fn current_counts() -> (u64, u64) {
    (
        CURRENT_CHECKS.with(|c| c.get()),
        CURRENT_FAILED.with(|c| c.get()),
    )
}

pub fn record_timing(label: &str, seconds: f64, kind: &str) {
    TIMINGS
        .lock()
        .unwrap()
        .0
        .push((current_name(), label.to_string(), seconds, kind.to_string()));
    let _g = PRINT_LOCK.lock().unwrap();
    println!("  [time] {label}: {:.0}ms", seconds * 1000.0);
}

pub fn check(cond: bool, label: &str) -> bool {
    check_extra(cond, label, "")
}

pub fn check_extra(cond: bool, label: &str, extra: &str) -> bool {
    CURRENT_CHECKS.with(|c| c.set(c.get() + 1));
    let status = if cond { "ok  " } else { "FAIL" };
    {
        let _g = PRINT_LOCK.lock().unwrap();
        if cond || extra.is_empty() {
            println!("  [{status}] {label}");
        } else {
            println!("  [{status}] {label} -- {}", clip_extra(extra));
        }
    }
    if !cond {
        CURRENT_FAILED.with(|c| c.set(c.get() + 1));
        FAILURES
            .lock()
            .unwrap()
            .0
            .push(format!("{}: {label}", current_name()));
    }
    cond
}

/// At most 600 bytes of failure context, cut on a char boundary (the screen
/// is full of multi-byte box-drawing characters).
fn clip_extra(extra: &str) -> &str {
    let mut end = extra.len().min(600);
    while end > 0 && !extra.is_char_boundary(end) {
        end -= 1;
    }
    &extra[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_extra_never_splits_a_utf8_character() {
        let s = format!("{}{}", "a".repeat(599), "é");
        assert_eq!(clip_extra(&s), "a".repeat(599));
        let s = "é".repeat(500);
        let cut = clip_extra(&s);
        assert_eq!(cut, "é".repeat(300));
        assert_eq!(clip_extra("short"), "short");
        let ascii = "x".repeat(1000);
        assert_eq!(clip_extra(&ascii).len(), 600);
    }
}
