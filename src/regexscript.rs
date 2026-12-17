//! SillyTavern regex scripts (`extensions.regex_scripts` of an RP preset):
//! JavaScript-flavoured find/replace transforms over chat messages.
//!
//! Display scripts (`markdownOnly`) run here on the way to the screen and
//! never touch the stored chat; prompt scripts run inside the preset
//! prompt builder on history and lore text. Compilation prefers the
//! linear `regex` engine and falls back to `fancy-regex` only for patterns
//! it rejects (lookaround — Voyage's dialogue-colour script needs it),
//! under hard caps: a script that cannot compile, or blows a cap, is
//! disabled with a note and the chat carries on.
//!
//! The HTML the scripts produce (Voyage's `<details>` tracker cards and
//! `<font color>` dialogue) is converted to terminal text/spans by
//! [`html_to_text`]: styles and scripts are dropped whole, block tags
//! become lines (tracker content marked dim), font colours become ranges
//! the prose renderer applies.

use crate::preset::{RegexScript, MAX_SCRIPTS};
use crate::prompt::{subst_s, subst_s_with_post, Ctx, MacroState};
use ratatui::style::Color;

/// Caps: a hostile or broken preset
/// cannot hang the TUI.
pub const MAX_PATTERN_CHARS: usize = 8192;
pub const MAX_INPUT_CHARS: usize = 65536;
pub const MAX_REPLACEMENTS: usize = 1000;
/// Fancy-regex fallback runs on its own thread with this budget.
pub const FANCY_TIMEOUT_MS: u64 = 250;

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum TextRangeKind {
    Fg(Color),
    Dim,
}

/// `(start, end, kind)` over the plain text's characters, counting every
/// character except `\n` as one position and `\t` as four — the same
/// counting the prose renderer's colour pass uses.
pub type TextRange = (usize, usize, TextRangeKind);

enum Compiled {
    Linear(regex::Regex),
    Fancy(fancy_regex::Regex),
}

struct Script {
    def: RegexScript,
    flags: Flags,
    kind: Compiled,
    /// Fancy-engine runs that hit the deadline (their threads cannot be
    /// stopped, only abandoned): at `MAX_FANCY_TIMEOUTS` the script is
    /// skipped from then on, bounding the abandoned threads it can leak.
    fancy_timeouts: std::sync::atomic::AtomicUsize,
    /// Set when a run skipped an oversized input (surfaced once via
    /// `poll_big_input_warning` into the prompt's warn line).
    big_input_warned: std::sync::atomic::AtomicBool,
}

/// How many deadline misses a fancy script may have before it is
/// switched off for the rest of the engine's life.
const MAX_FANCY_TIMEOUTS: usize = 3;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Flags {
    global: bool,
    case_i: bool,
    multi: bool,
    dotall: bool,
}

/// A preset's compiled regex scripts (errors kept as notes, never fatal).
#[derive(Default)]
pub struct RegexEngine {
    scripts: Vec<Script>,
    pub errors: Vec<String>,
}


/// Parse an ST `findRegex` value: a `/pattern/flags` literal, or a bare
/// pattern with no flags (Voyage's tracker-end script is written bare).
pub fn parse_js_literal(raw: &str) -> Result<(String, Flags), String> {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if !raw.starts_with('/') {
        return Ok((raw.to_string(), Flags::default()));
    }
    // Find the closing slash: not escaped, outside a character class.
    let bytes = raw.as_bytes();
    let mut in_class = false;
    let mut i = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => {
                let pattern = &raw[1..i];
                let flag_str = &raw[i + 1..];
                let mut flags = Flags::default();
                for f in flag_str.chars() {
                    match f {
                        'g' => flags.global = true,
                        'i' => flags.case_i = true,
                        'm' => flags.multi = true,
                        's' => flags.dotall = true,
                        'u' | 'y' => {}
                        other => return Err(format!("unknown regex flag '{other}'")),
                    }
                }
                return Ok((pattern.to_string(), flags));
            }
            _ => {}
        }
        i += 1;
    }
    Err("unterminated /regex/ literal".to_string())
}

/// The largest `{n}`/`{n,m}` bound in `pattern` (outside character
/// classes), or 0 when there is none. Both engines expand bounded
/// repetitions into the program, so one huge bound (`[\s\S]{0,30000}?`,
/// the tracker-script idiom for "the rest of the block") makes compile
/// grind for hundreds of milliseconds per script before the size caps
/// refuse it anyway.
fn max_quantifier_bound(pattern: &str) -> u32 {
    let chars: Vec<char> = pattern.chars().collect();
    let mut max = 0u32;
    let mut in_class = false;
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '{' if !in_class => {
                let mut j = i + 1;
                let mut lo = String::new();
                while j < chars.len() && chars[j].is_ascii_digit() {
                    lo.push(chars[j]);
                    j += 1;
                }
                let mut hi: Option<String> = None;
                if j < chars.len() && chars[j] == ',' {
                    j += 1;
                    let mut h = String::new();
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        h.push(chars[j]);
                        j += 1;
                    }
                    hi = Some(h);
                }
                if j < chars.len() && chars[j] == '}' && !lo.is_empty() {
                    let bound = match &hi {
                        Some(h) if !h.is_empty() => h.parse().unwrap_or(0),
                        _ => lo.parse().unwrap_or(0),
                    };
                    max = max.max(bound);
                    i = j;
                }
            }
            _ => {}
        }
        i += 1;
    }
    max
}

/// Quantifier bounds above this are refused before compiling (see
/// `max_quantifier_bound`): expanding them costs seconds of compile
/// time across a preset's scripts and both engines then refuse the
/// compiled size anyway.
const MAX_QUANTIFIER_BOUND: u32 = 8192;

fn compile_pattern(pattern: &str, flags: Flags) -> Result<Compiled, String> {
    // Modest size caps: a pattern with huge bounded repetitions
    // ([\s\S]{0,30000}? and friends, common in tracker scripts) otherwise
    // spends ~0.5s determinizing before the default 10MB cap refuses it
    // — several such scripts made one preset take ~4s just to compile.
    // Hitting the cap sooner refuses them in milliseconds; patterns that
    // fit under the cap compile exactly as before.
    let linear = regex::RegexBuilder::new(pattern)
        .case_insensitive(flags.case_i)
        .multi_line(flags.multi)
        .dot_matches_new_line(flags.dotall)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 19)
        .build();
    match linear {
        Ok(re) => Ok(Compiled::Linear(re)),
        Err(linear_err) => {
            let mut pat = String::new();
            let mut pre = String::new();
            if flags.case_i {
                pre.push('i');
            }
            if flags.multi {
                pre.push('m');
            }
            if flags.dotall {
                pre.push('s');
            }
            if !pre.is_empty() {
                pat.push_str("(?");
                pat.push_str(&pre);
                pat.push(')');
            }
            pat.push_str(pattern);
            fancy_regex::Regex::new(&pat)
                .map(Compiled::Fancy)
                .map_err(|_| format!("{linear_err}"))
        }
    }
}

fn compile_one(def: &RegexScript) -> Result<Script, String> {
    if def.find_regex.chars().count() > MAX_PATTERN_CHARS {
        return Err(format!(
            "pattern too long (max {} chars)",
            MAX_PATTERN_CHARS
        ));
    }
    let (pattern, flags) = parse_js_literal(&def.find_regex)?;
    let bound = max_quantifier_bound(&pattern);
    if bound > MAX_QUANTIFIER_BOUND {
        return Err(format!(
            "pattern too large (quantifier bound {bound} > {MAX_QUANTIFIER_BOUND})"
        ));
    }
    let kind = compile_pattern(&pattern, flags)?;
    Ok(Script {
        def: def.clone(),
        flags,
        kind,
        fancy_timeouts: std::sync::atomic::AtomicUsize::new(0),
        big_input_warned: std::sync::atomic::AtomicBool::new(false),
    })
}

fn escape_regex_macro(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0b}' => out.push_str("\\v"),
            '\u{0c}' => out.push_str("\\f"),
            '\0' => out.push_str("\\0"),
            '.' | '^' | '$' | '*' | '+' | '?' | '{' | '}' | '[' | ']' | '\\' | '/' | '|'
            | '(' | ')' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Expand an ST replacement template against one match's captures.
fn filter_trim(s: &str, trim_strings: &[String], ctx: &Ctx, state: &mut MacroState) -> String {
    // ST `filterString`: macros in each trim string are substituted, then
    // every occurrence is removed from the substituted group text.
    let mut out = s.to_string();
    for t in trim_strings {
        let t = subst_s(t, ctx, state);
        if !t.is_empty() {
            out = out.replace(t.as_str(), "");
        }
    }
    out
}

/// Replacement expansion following SillyTavern's engine
/// (`runRegexScript`, verified against ST source): not JS
/// `String.replace` patterns. `{{match}}` (any case) becomes `$0`;
/// `$<digits>` is the full group index (`$0` = whole match, a missing
/// or non-participating group expands to nothing); `$<name>` is a
/// named group; every other `$` sequence (`$$`, `$&`, `$'`, `${...}`)
/// stays literal. Each substituted piece passes `filter_trim`.
fn expand_replacement(
    template: &str,
    whole: &str,
    groups: &[Option<String>],
    named: &[(String, String)],
    trim_strings: &[String],
    ctx: &Ctx,
    state: &mut MacroState,
) -> String {
    // ST preprocesses the replacement string: {{match}} -> $0.
    let mut templ = String::with_capacity(template.len());
    {
        let chars: Vec<char> = template.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if i + 9 <= chars.len() {
                let window: String = chars[i..i + 9].iter().collect();
                if window.eq_ignore_ascii_case("{{match}}") {
                    templ.push_str("$0");
                    i += 9;
                    continue;
                }
            }
            templ.push(chars[i]);
            i += 1;
        }
    }
    let chars: Vec<char> = templ.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '$' || i + 1 >= chars.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let next = chars[i + 1];
        if next.is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let digits: String = chars[i + 1..j].iter().collect();
            let n: usize = digits.parse().unwrap_or(usize::MAX);
            let piece = if n == 0 {
                Some(whole)
            } else {
                groups.get(n - 1).and_then(|g| g.as_deref())
            };
            if let Some(p) = piece {
                out.push_str(&filter_trim(p, trim_strings, ctx, state));
            }
            i = j;
            continue;
        }
        if next == '<' {
            if let Some(end) = chars[i + 2..].iter().position(|&c| c == '>') {
                let name: String = chars[i + 2..i + 2 + end].iter().collect();
                if let Some((_, v)) = named.iter().find(|(k, _)| k == &name) {
                    out.push_str(&filter_trim(v, trim_strings, ctx, state));
                }
                i += 2 + end + 1;
                continue;
            }
        }
        // Any other $ sequence stays literal (ST semantics).
        out.push('$');
        i += 1;
    }
    // ST substitutes macros in the replacement after group expansion.
    subst_s(&out, ctx, state)
}

impl RegexEngine {
    /// Compile a preset's scripts (disabled ones are skipped; more than
    /// [`MAX_SCRIPTS`] are cut with an error note).
    pub fn from_scripts(scripts: &[RegexScript]) -> RegexEngine {
        let mut engine = RegexEngine::default();
        if scripts.len() > MAX_SCRIPTS {
            engine.errors.push(format!(
                "{} regex scripts (only the first {} run)",
                scripts.len(),
                MAX_SCRIPTS
            ));
        }
        for def in scripts.iter().take(MAX_SCRIPTS) {
            if def.disabled {
                continue;
            }
            match compile_one(def) {
                Ok(s) => engine.scripts.push(s),
                Err(e) => engine.errors.push(format!(
                    "regex script '{}': {}",
                    if def.script_name.is_empty() {
                        &def.id
                    } else {
                        &def.script_name
                    },
                    e
                )),
            }
        }
        engine
    }

    pub fn from_preset(p: &crate::preset::Preset) -> RegexEngine {
        RegexEngine::from_scripts(&p.regex_scripts)
    }

    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }

    #[cfg(test)]
    pub fn script_count(&self) -> usize {
        self.scripts.len()
    }

    fn depth_ok(def: &RegexScript, depth_from_end: Option<usize>) -> bool {
        // ST checks min/maxDepth only when `depth` is a number; a null
        // depth (World Info before/after, non-chat contexts) runs as-is.
        let Some(d) = depth_from_end else {
            return true;
        };
        let d = d as i64;
        let min_ok = match def.min_depth {
            Some(m) if m >= -1 => d >= m,
            _ => true,
        };
        let max_ok = match def.max_depth {
            Some(m) if m >= 0 => d <= m,
            _ => true,
        };
        min_ok && max_ok
    }

    fn effective_kind(
        &self,
        s: &Script,
        ctx: &Ctx,
        state: &mut MacroState,
    ) -> Option<(Compiled, Flags)> {
        if s.def.substitute_regex == 0 {
            let kind = match &s.kind {
                Compiled::Linear(re) => Compiled::Linear(re.clone()),
                Compiled::Fancy(re) => Compiled::Fancy(re.clone()),
            };
            return Some((kind, s.flags));
        }
        let raw = match s.def.substitute_regex {
            1 => subst_s(&s.def.find_regex, ctx, state),
            2 => subst_s_with_post(&s.def.find_regex, ctx, state, &escape_regex_macro),
            _ => s.def.find_regex.clone(),
        };
        if raw.chars().count() > MAX_PATTERN_CHARS {
            return None;
        }
        let (pattern, flags) = parse_js_literal(&raw).ok()?;
        if max_quantifier_bound(&pattern) > MAX_QUANTIFIER_BOUND {
            return None;
        }
        let kind = compile_pattern(&pattern, flags).ok()?;
        Some((kind, flags))
    }

    fn apply_one(&self, s: &Script, text: &str, ctx: &Ctx, state: &mut MacroState) -> String {
        if text.chars().count() > MAX_INPUT_CHARS {
            s.big_input_warned
                .store(true, std::sync::atomic::Ordering::Relaxed);
            return text.to_string();
        }
        let Some((kind, flags)) = self.effective_kind(s, ctx, state) else {
            return text.to_string();
        };
        let text = text.to_string();
        let template = s.def.replace_string.clone();
        match &kind {
            Compiled::Linear(re) => {
                let mut out = String::new();
                let mut last = 0usize;
                for (count, cap) in re.captures_iter(&text).enumerate() {
                    if count >= MAX_REPLACEMENTS {
                        break;
                    }
                    let m = cap.get(0).unwrap();
                    out.push_str(&text[last..m.start()]);
                    let groups: Vec<Option<String>> = (1..cap.len())
                        .map(|i| cap.get(i).map(|g| g.as_str().to_string()))
                        .collect();
                    let named: Vec<(String, String)> = re
                        .capture_names()
                        .flatten()
                        .filter_map(|n| cap.name(n).map(|g| (n.to_string(), g.as_str().to_string())))
                        .collect();
                    out.push_str(&expand_replacement(
                        &template,
                        m.as_str(),
                        &groups,
                        &named,
                        &s.def.trim_strings,
                        ctx,
                        state,
                    ));
                    last = m.end();
                    if !flags.global {
                        break;
                    }
                }
                out.push_str(&text[last..]);
                out
            }
            Compiled::Fancy(re) => {
                // Fancy patterns can backtrack catastrophically; run the
                // replacement on its own thread under a deadline. A
                // thread that misses its deadline cannot be stopped, so
                // after a few misses the script is switched off rather
                // than leaking another abandoned thread per message.
                use std::sync::atomic::Ordering::Relaxed;
                if s.fancy_timeouts.load(Relaxed) >= MAX_FANCY_TIMEOUTS {
                    return text.to_string();
                }
                match fancy_via_pool(
                    re.clone(),
                    text.clone(),
                    template.clone(),
                    flags.global,
                    s.def.trim_strings.clone(),
                    ctx.clone(),
                    state.clone(),
                ) {
                    Some(v) => v,
                    None => {
                        s.fancy_timeouts.fetch_add(1, Relaxed);
                        text
                    }
                }
            }
        }
    }

    /// Display transforms (`markdownOnly`, or neither flag) for a message
    /// of the given side. `placement` 1 = user, 2 = AI.
    /// A one-time warning for scripts that skipped an oversized input
    /// (`> MAX_INPUT_CHARS`) since the last poll, for the prompt's warn line.
    pub fn poll_big_input_warning(&self) -> Option<String> {
        for s in &self.scripts {
            if s.big_input_warned
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                return Some(format!(
                    "regex script '{}' skipped text over {MAX_INPUT_CHARS} chars",
                    s.def.script_name
                ));
            }
        }
        None
    }

    /// Display transforms: only `markdownOnly` scripts (ST calls
    /// `getRegexedString(..., { isMarkdown: true })`).
    #[allow(dead_code)]
    pub fn apply_display(&self, text: &str, placement: i64, depth_from_end: Option<usize>) -> String {
        self.apply_display_with(text, placement, depth_from_end, &Ctx::default())
    }

    pub fn apply_display_with(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        ctx: &Ctx,
    ) -> String {
        let mut state = MacroState::new();
        self.apply_display_state(text, placement, depth_from_end, ctx, &mut state)
    }

    pub fn apply_display_state(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        ctx: &Ctx,
        state: &mut MacroState,
    ) -> String {
        let mut out = text.to_string();
        for s in &self.scripts {
            if !s.def.markdown_only {
                continue;
            }
            if !s.def.placement.contains(&placement) || !Self::depth_ok(&s.def, depth_from_end) {
                continue;
            }
            out = self.apply_one(s, &out, ctx, state);
        }
        out
    }

    /// Prompt transforms: only `promptOnly` scripts (ST calls
    /// `getRegexedString(..., { isPrompt: true })`). Placement 1 user,
    /// 2 AI, 5 world info, 6 reasoning.
    #[allow(dead_code)]
    pub fn apply_prompt(&self, text: &str, placement: i64, depth_from_end: Option<usize>) -> String {
        self.apply_prompt_with(text, placement, depth_from_end, &Ctx::default())
    }

    pub fn apply_prompt_with(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        ctx: &Ctx,
    ) -> String {
        let mut state = MacroState::new();
        self.apply_prompt_state(text, placement, depth_from_end, ctx, &mut state)
    }

    pub fn apply_prompt_state(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        ctx: &Ctx,
        state: &mut MacroState,
    ) -> String {
        let mut out = text.to_string();
        for s in &self.scripts {
            if !s.def.prompt_only {
                continue;
            }
            if !s.def.placement.contains(&placement) || !Self::depth_ok(&s.def, depth_from_end) {
                continue;
            }
            out = self.apply_one(s, &out, ctx, state);
        }
        out
    }

    /// Stored-content transforms: scripts with neither `markdownOnly` nor
    /// `promptOnly` (ST runs these on send/edit/generation, outside display
    /// and prompt rendering). `is_edit` enforces `runOnEdit`.
    #[allow(dead_code)]
    pub fn apply_stored(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        is_edit: bool,
    ) -> String {
        self.apply_stored_with(text, placement, depth_from_end, is_edit, &Ctx::default())
    }

    pub fn apply_stored_with(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        is_edit: bool,
        ctx: &Ctx,
    ) -> String {
        let mut state = MacroState::new();
        self.apply_stored_state(text, placement, depth_from_end, is_edit, ctx, &mut state)
    }

    pub fn apply_stored_state(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        is_edit: bool,
        ctx: &Ctx,
        state: &mut MacroState,
    ) -> String {
        let mut out = text.to_string();
        for s in &self.scripts {
            if s.def.markdown_only || s.def.prompt_only {
                continue;
            }
            if is_edit && !s.def.run_on_edit {
                continue;
            }
            if !s.def.placement.contains(&placement) || !Self::depth_ok(&s.def, depth_from_end) {
                continue;
            }
            out = self.apply_one(s, &out, ctx, state);
        }
        out
    }
}

/// One fancy-regex job on the shared pool.
struct FancyJob {
    re: fancy_regex::Regex,
    text: String,
    template: String,
    global: bool,
    trim_strings: Vec<String>,
    ctx: Ctx,
    state: MacroState,
    reply: std::sync::mpsc::Sender<String>,
}

/// The fancy lane: a process-wide pool of 2 workers bound­ing
/// pool-wide how many backtracking runs can be abandoned at once
/// (replacing a fresh thread per call). A job whose caller times out
/// still runs to completion on its worker — the per-script circuit
/// breaker above bounds how often that can happen.
static FANCY_POOL: std::sync::OnceLock<std::sync::mpsc::SyncSender<FancyJob>> =
    std::sync::OnceLock::new();

fn fancy_via_pool(
    re: fancy_regex::Regex,
    text: String,
    template: String,
    global: bool,
    trim_strings: Vec<String>,
    ctx: Ctx,
    state: MacroState,
) -> Option<String> {
    let tx = FANCY_POOL.get_or_init(|| {
        // Bounded queue: a full pool refuses fast (counted as a miss by
        // the caller) instead of accumulating abandoned jobs.
        let (job_tx, job_rx) = std::sync::mpsc::sync_channel::<FancyJob>(16);
        let shared = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
        for i in 0..2 {
            let shared = shared.clone();
            let _ = std::thread::Builder::new()
                .name(format!("tarpi-fancy-{i}"))
                .spawn(move || loop {
                    let job = {
                        let rx = shared.lock().unwrap_or_else(|e| e.into_inner());
                        rx.recv()
                    };
                    let Ok(job) = job else { break };
                    // A panicking run must not kill the pool worker: on
                    // panic the reply sender drops and the caller counts
                    // a timeout miss (the circuit breaker then applies).
                    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut job_state = job.state.clone();
                        fancy_replace_all(&job.re, &job.text, &job.template, job.global, &job.trim_strings, &job.ctx, &mut job_state)
                    }));
                    if let Ok(out) = out {
                        let _ = job.reply.send(out);
                    }
                });
        }
        job_tx
    });
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    tx.try_send(FancyJob {
        re,
        text,
        template,
        global,
        trim_strings,
        ctx,
        state,
        reply: reply_tx,
    })
    .ok()?;
    reply_rx.recv_timeout(std::time::Duration::from_millis(FANCY_TIMEOUT_MS)).ok()
}

fn fancy_replace_all(
    re: &fancy_regex::Regex,
    text: &str,
    template: &str,
    global: bool,
    trim_strings: &[String],
    ctx: &Ctx,
    state: &mut MacroState,
) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    let mut count = 0usize;
    let mut offset = 0usize;
    loop {
        if count >= MAX_REPLACEMENTS {
            break;
        }
        let caps = match re.captures_from_pos(text, offset) {
            Ok(Some(c)) => c,
            _ => break,
        };
        let m = caps.get(0).unwrap();
        out.push_str(&text[last..m.start()]);
        let groups: Vec<Option<String>> = (1..caps.len())
            .map(|i| caps.get(i).map(|g| g.as_str().to_string()))
            .collect();
        let named: Vec<(String, String)> = re
            .capture_names()
            .flatten()
            .filter_map(|n| caps.name(n).map(|g| (n.to_string(), g.as_str().to_string())))
            .collect();
        out.push_str(&expand_replacement(
            template,
            m.as_str(),
            &groups,
            &named,
            trim_strings,
            ctx,
            state,
        ));
        last = m.end();
        count += 1;
        if !global {
            break;
        }
        offset = if m.end() == m.start() { m.end() + 1 } else { m.end() };
        if offset > text.len() {
            break;
        }
    }
    out.push_str(&text[last..]);
    out
}

// ------------------------------------------------------------ HTML → terminal

/// Convert the HTML a display script produced into terminal text plus
/// colour/dim ranges: `<style>`/`<script>` and comments are dropped whole,
/// block tags become line breaks (content inside `<details>` is marked
/// dim), `<font color="#rrggbb">` becomes a colour range, other tags are
/// unwrapped keeping their text.
#[allow(dead_code)]
pub fn html_to_text(html: &str) -> (String, Vec<TextRange>) {
    let mut out = String::new();
    let mut pos = 0usize; // counted positions (see TextRange)
    let mut ranges: Vec<TextRange> = Vec::new();
    let mut font_stack: Vec<(Option<Color>, usize)> = Vec::new();
    let mut details_depth = 0usize;
    let mut details_start: Vec<usize> = Vec::new();
    let chars: Vec<char> = html.chars().collect();
    let mut i = 0usize;
    let mut last_out: Option<char> = None;
    let mut after_tag = false;

    let count_push = |out: &mut String, pos: &mut usize, last: &mut Option<char>, c: char| {
        out.push(c);
        *last = Some(c);
        if c == '\t' {
            *pos += 4;
        } else if c != '\n' {
            *pos += 1;
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if c != '<' {
            // Entity?
            if c == '&' {
                if let Some((decoded, used)) = decode_entity(&chars[i..]) {
                    for dc in decoded.chars() {
                        if after_tag
                            && dc.is_alphanumeric()
                            && last_out.is_some_and(|l| l.is_alphanumeric())
                        {
                            count_push(&mut out, &mut pos, &mut last_out, ' ');
                        }
                        count_push(&mut out, &mut pos, &mut last_out, dc);
                        after_tag = false;
                    }
                    i += used;
                    continue;
                }
            }
            if after_tag
                && c.is_alphanumeric()
                && last_out.is_some_and(|l| l.is_alphanumeric())
            {
                count_push(&mut out, &mut pos, &mut last_out, ' ');
            }
            count_push(&mut out, &mut pos, &mut last_out, c);
            after_tag = false;
            i += 1;
            continue;
        }
        // A tag: find its end (comments run to -->).
        if chars[i..].starts_with(&['<', '!', '-', '-']) {
            match find_seq(&chars, i + 4, &['-', '-', '>']) {
                Some(end) => {
                    i = end + 3;
                    after_tag = true;
                    continue;
                }
                None => break,
            }
        }
        let Some(rel) = chars[i..].iter().position(|&c| c == '>') else {
            count_push(&mut out, &mut pos, &mut last_out, c);
            i += 1;
            continue;
        };
        let tag_raw: String = chars[i + 1..i + rel].iter().collect();
        let tag = tag_raw.trim().to_lowercase();
        let (closing, name_kind) = if let Some(rest) = tag.strip_prefix('/') {
            (true, rest.trim().to_string())
        } else {
            (false, tag.clone())
        };
        let name = name_kind
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_string();
        i += rel + 1;
        after_tag = true;
        match name.as_str() {
            "style" | "script"
                if !closing => {
                    // Skip to the matching close tag.
                    let closer = format!("</{name}>");
                    let rest: String = chars[i..].iter().collect();
                    match find_ci_str(&rest, &closer) {
                        Some(at) => {
                            i += rest[..at].chars().count() + closer.chars().count();
                        }
                        None => break,
                    }
                }
            "font" => {
                if closing {
                    if let Some((color, start)) = font_stack.pop() {
                        if let (Some(color), true) = (color, pos > start) {
                            ranges.push((start, pos, TextRangeKind::Fg(color)));
                        }
                    }
                } else {
                    font_stack.push((parse_font_color(&tag), pos));
                }
            }
            "details" => {
                if closing {
                    if let Some(start) = details_start.pop() {
                        if pos > start {
                            ranges.push((start, pos, TextRangeKind::Dim));
                        }
                    }
                    details_depth = details_depth.saturating_sub(1);
                    out.push('\n');
                    last_out = Some('\n');
                } else {
                    details_depth += 1;
                    details_start.push(pos);
                    out.push('\n');
                    last_out = Some('\n');
                }
            }
            "br" => {
                out.push('\n');
                last_out = Some('\n');
            }
            "div" | "p" | "summary" | "li" | "tr" => {
                out.push('\n');
                last_out = Some('\n');
            }
            _ => {}
        }
        let _ = details_depth;
    }
    // Unclosed fonts/details still colour what they covered.
    for (color, start) in font_stack.drain(..).rev() {
        if let Some(color) = color {
            if pos > start {
                ranges.push((start, pos, TextRangeKind::Fg(color)));
            }
        }
    }
    for start in details_start.drain(..).rev() {
        if pos > start {
            ranges.push((start, pos, TextRangeKind::Dim));
        }
    }
    let _ = pos;
    compact_whitespace(&out, &ranges)
}

/// Compact the whitespace the unwrapped HTML leaves behind: runs of
/// newlines/spaces collapse to one newline inside dimmed (tracker)
/// regions and to at most two elsewhere (one blank line), leading and
/// trailing runs are dropped, and ranges are remapped over the spaces
/// removed (newlines are uncounted, so collapsing them never shifts a
/// position). Tracker cards come out as tight lines instead of the
/// airy stack of block boundaries plus source indentation.
#[allow(dead_code)]
fn compact_whitespace(text: &str, ranges: &[TextRange]) -> (String, Vec<TextRange>) {
    let dims: Vec<(usize, usize)> = ranges
        .iter()
        .filter_map(|(s, e, k)| matches!(k, TextRangeKind::Dim).then_some((*s, *e)))
        .collect();
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut removals: Vec<(usize, usize)> = Vec::new(); // (counted pos at run start, spaces removed)
    let mut pos = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' || c == ' ' {
            let run_start = pos;
            let mut newlines = 0usize;
            let mut spaces = 0usize;
            while i < chars.len() && (chars[i] == '\n' || chars[i] == ' ') {
                if chars[i] == '\n' {
                    newlines += 1;
                } else {
                    spaces += 1;
                    pos += 1;
                }
                i += 1;
            }
            if newlines == 0 {
                // Plain spaces between words: untouched.
                for _ in 0..spaces {
                    out.push(' ');
                }
                continue;
            }
            if out.is_empty() || i >= chars.len() {
                removals.push((run_start, spaces));
                continue;
            }
            let cap = if dims.iter().any(|(s, e)| run_start >= *s && run_start <= *e) {
                1
            } else {
                2
            };
            for _ in 0..newlines.min(cap) {
                out.push('\n');
            }
            if spaces > 0 {
                removals.push((run_start, spaces));
            }
            continue;
        }
        out.push(c);
        pos += if c == '\t' { 4 } else { 1 };
        i += 1;
    }
    let map_pos = |p: usize| -> usize {
        p - removals
            .iter()
            .filter(|(rp, _)| *rp < p)
            .map(|(_, n)| *n)
            .sum::<usize>()
    };
    let ranges2 = ranges
        .iter()
        .map(|(s, e, k)| (map_pos(*s), map_pos(*e), k.clone()))
        .collect();
    (out, ranges2)
}

pub(crate) fn find_seq(chars: &[char], from: usize, needle: &[char]) -> Option<usize> {
    if needle.is_empty() || chars.len() < needle.len() {
        return None;
    }
    (from..=chars.len() - needle.len()).find(|&i| &chars[i..i + needle.len()] == needle)
}

#[allow(dead_code)]
fn find_ci_str(hay: &str, needle: &str) -> Option<usize> {
    hay.to_ascii_lowercase().find(&needle.to_ascii_lowercase())
}

#[allow(dead_code)]
fn parse_font_color(tag: &str) -> Option<Color> {
    // `font color="#rrggbb"` (quotes optional, single or double).
    let lower = tag.to_lowercase();
    let at = lower.find("color")?;
    let rest = &lower[at + "color".len()..];
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let rest = rest.trim_matches(|c| c == '"' || c == '\'');
    let hex = rest.split(|c: char| c.is_whitespace() || c == '"').next()?;
    let hex = hex.strip_prefix('#')?;
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Color::Rgb(r, g, b))
    } else if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let d = |c: char| c.to_digit(16).map(|v| (v * 17) as u8);
        let mut it = hex.chars();
        Some(Color::Rgb(d(it.next()?)?, d(it.next()?)?, d(it.next()?)?))
    } else {
        None
    }
}

pub(crate) fn decode_entity(chars: &[char]) -> Option<(String, usize)> {
    // `&name;` / `&#123;` / `&#x1F;`
    let semi = chars.iter().position(|&c| c == ';')?;
    if semi == 0 || semi > 10 {
        return None;
    }
    let body: String = chars[1..semi].iter().collect();
    let decoded = match body.as_str() {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" | "#39" => "'".to_string(),
        "nbsp" => " ".to_string(),
        _ => {
            if let Some(num) = body.strip_prefix('#') {
                let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    num.parse().ok()?
                };
                char::from_u32(code)?.to_string()
            } else {
                return None;
            }
        }
    };
    Some((decoded, semi + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn script(name: &str, find: &str, replace: &str) -> RegexScript {
        let v = json!({
            "id": "t", "scriptName": name, "findRegex": find, "replaceString": replace,
            "trimStrings": [], "placement": [2], "disabled": false,
            "markdownOnly": true, "promptOnly": false
        });
        crate::preset::Preset::from_value(&json!({
            "prompts": [],
            "extensions": {"regex_scripts": [v]}
        }), "T")
        .regex_scripts
        .into_iter()
        .next()
        .unwrap()
    }

    #[test]
    fn js_literal_parsing() {
        let (p, f) = parse_js_literal("/a\\/b/gi").unwrap();
        assert_eq!(p, "a\\/b");
        assert!(f.global && f.case_i);
        let (p, _) = parse_js_literal("(?:plain)").unwrap();
        assert_eq!(p, "(?:plain)");
        assert!(parse_js_literal("/unterminated").is_err());
        let (p, _) = parse_js_literal("/[/]x/").unwrap();
        assert_eq!(p, "[/]x");
    }

    #[test]
    fn replacement_templates() {
        let s = script("t", "/(\\w+)@(\\w+)/g", "$2/$1 $$ $0 ${2}x");
        let e = RegexEngine::from_scripts(&[s]);
        assert!(e.errors.is_empty(), "{:?}", e.errors);
        // ST semantics (verified against ST's engine.js): $$ and ${2}
        // stay literal; only $0/$<digits>/$<name> substitute.
        assert_eq!(
            e.apply_display("a user@host!", 2, Some(0)),
            "a host/user $$ user@host ${2}x!"
        );
        // No global flag: first match only.
        let s = script("t", "/o/", "0");
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_display("foo user", 2, Some(0)), "f0o user");
    }

    #[test]
    fn placement_depth_and_flags_gate_application() {
        let mut s = script("t", "/Secret/gi", "hidden");
        s.placement = vec![1];
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_display("a SECRET here", 1, None), "a hidden here");
        assert_eq!(e.apply_display("a SECRET here", 2, None), "a SECRET here");
        // Depth limits (messages from the end).
        let mut s = script("t", "/x/", "y");
        s.min_depth = Some(2);
        s.max_depth = Some(3);
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_display("x", 2, Some(2)), "y");
        assert_eq!(e.apply_display("x", 2, Some(1)), "x");
        assert_eq!(e.apply_display("x", 2, Some(4)), "x");
        // ST: depth limits are checked only when depth is a number; null
        // depth (World Info before/after, non-chat context) runs the script.
        assert_eq!(e.apply_display("x", 2, None), "y");
    }

    #[test]
    fn lookbehind_falls_back_to_fancy() {
        let s = script("t", "/(?<!\\S)#([0-9a-f]{6})[ \\t]*(\"[^\"]*\")/gim", "<font color=\"#$1\">$2</font>");
        let e = RegexEngine::from_scripts(&[s]);
        assert!(e.errors.is_empty(), "{:?}", e.errors);
        assert_eq!(e.script_count(), 1);
        let out = e.apply_display("say #ff0000 \"hi there\" ok", 2, Some(0));
        assert_eq!(out, "say <font color=\"#ff0000\">\"hi there\"</font> ok");
        // Not at a word start: the lookbehind must hold.
        let out2 = e.apply_display("a#ff0000 \"nope\"", 2, Some(0));
        assert_eq!(out2, "a#ff0000 \"nope\"");
    }

    #[test]
    fn replacement_follows_sillytavern_semantics() {
        // $0 / {{match}} = whole match; $$ and $& stay literal (ST does
        // not use JS String.replace $-patterns); $12 is group 12, not
        // group 1 followed by "2"; a missing group expands to nothing.
        let e = RegexEngine::from_scripts(&[script(
            "t",
            "/(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)/g",
            "[$12][$0][{{MATCH}}][$13][$$][$&]",
        )]);
        assert_eq!(
            e.apply_display("xabcdefghijkl y", 2, Some(0)),
            "x[l][abcdefghijkl][abcdefghijkl][][$$][$&] y"
        );
        let e2 = RegexEngine::from_scripts(&[script("t", "/(ab)/g", "[$3]")]);
        assert_eq!(e2.apply_display("zabz", 2, Some(0)), "z[]z");
    }

    #[test]
    fn trim_strings_apply_per_group_not_to_the_whole_input() {
        // ST filterString: each trim string is removed from every
        // substituted group text; text outside matches is untouched.
        let mut s = script("t", "/(\\w+)@(\\w+)/g", "$2$1");
        s.trim_strings = vec!["l".to_string()];
        let e = RegexEngine::from_scripts(&[s]);
        // "hello"->"heo", "world"->"word"; the l's outside the match
        // (before/after the `!`s) are untouched — the old whole-input
        // pre-strip would have removed them everywhere.
        assert_eq!(e.apply_display("l!hello@world!l", 2, Some(0)), "l!wordheo!l");
    }

    #[test]
    fn oversized_input_warns_once() {
        let s = script("biggy", "/x/g", "y");
        let e = RegexEngine::from_scripts(&[s]);
        let big = "x".repeat(MAX_INPUT_CHARS + 1);
        assert_eq!(e.apply_display(&big, 2, Some(0)).len(), big.len());
        let w = e.poll_big_input_warning().expect("warning surfaces once");
        assert!(w.contains("biggy"), "{w}");
        assert!(e.poll_big_input_warning().is_none());
    }

    #[test]
    fn fancy_pool_executes_and_breaker_passes_text_through() {
        // The pool runs a normal fancy job.
        let re = fancy_regex::Regex::new(r"(\w+)@(\w+)").unwrap();
        assert_eq!(
            fancy_via_pool(re, "a@b".to_string(), "$2@$1".to_string(), false, Vec::new(), Ctx::default(), MacroState::new()).as_deref(),
            Some("b@a")
        );
        // With the breaker tripped (3 deadline misses), the script is
        // skipped entirely: input passes through untouched, immediately.
        let s = script("t", "/(?<!\\S)#([0-9a-f]{6})/g", "X");
        let e = RegexEngine::from_scripts(&[s]);
        e.scripts[0]
            .fancy_timeouts
            .store(MAX_FANCY_TIMEOUTS, std::sync::atomic::Ordering::Relaxed);
        let t0 = std::time::Instant::now();
        assert_eq!(e.apply_display("say #ff0000 ok", 2, Some(0)), "say #ff0000 ok");
        assert!(t0.elapsed() < std::time::Duration::from_millis(200));
    }

    #[test]
    fn broken_pattern_disables_only_that_script() {
        let bad = script("bad", "/(/", "x");
        let good = script("good", "/ok/", "fine");
        let e = RegexEngine::from_scripts(&[bad, good]);
        assert_eq!(e.script_count(), 1);
        assert_eq!(e.errors.len(), 1);
        assert!(e.errors[0].contains("bad"), "{:?}", e.errors);
        assert_eq!(e.apply_display("ok", 2, Some(0)), "fine");
    }

    #[test]
    fn caps_skip_oversized_input() {
        let s = script("t", "/a/g", "b");
        let e = RegexEngine::from_scripts(&[s]);
        let big = "a".repeat(MAX_INPUT_CHARS + 1);
        assert_eq!(e.apply_display(&big, 2, Some(0)).len(), big.len());
    }

    #[test]
    fn html_conversion_unwraps_and_colours() {
        let html = "<style>.x{color:red}</style><details class=\"d\"><summary>Scene</summary><div>Region: Vale</div></details><font color=\"#7E8C54\">\"Hello.\"</font> &amp; bye";
        let (text, ranges) = html_to_text(html);
        assert!(!text.contains("color:red"), "{text}");
        assert!(text.contains("Scene"), "{text}");
        assert!(text.contains("Region: Vale"), "{text}");
        assert!(text.contains("\"Hello.\" & bye"), "{text}");
        let font = ranges
            .iter()
            .find(|(_, _, k)| matches!(k, TextRangeKind::Fg(Color::Rgb(0x7E, 0x8C, 0x54))))
            .expect("font colour range");
        assert_eq!(&text.chars().filter(|c| *c != '\n').collect::<String>()[font.0..font.1], "\"Hello.\"");
        assert!(ranges.iter().any(|(_, _, k)| matches!(k, TextRangeKind::Dim)), "{ranges:?}");
    }

    #[test]
    fn html_comments_and_unclosed_tags() {
        let (text, _) = html_to_text("a <!-- hidden --> b <div>line");
        assert_eq!(text, "a  b\nline");
        let (text, ranges) = html_to_text("<font color=\"#f00\">red");
        assert_eq!(text, "red");
        assert_eq!(ranges, vec![(0, 3, TextRangeKind::Fg(Color::Rgb(255, 0, 0)))]);
    }

    #[test]
    fn tracker_html_compacts_to_tight_lines() {
        // Voyage-shaped HTML: nested details/divs with source newlines and
        // indentation between every tag. The conversion must come out as
        // tight lines (no blank lines inside the dimmed card), the glued
        // inline boundaries gain a space, and the font range still covers
        // exactly its quote afterwards.
        let html = "<details class=\"voyage-main-header\">\n\
            <summary><div><strong>The Inn, Vale</strong><span>Day 1 | Morning</span></div></summary>\n\
            <div>\n\
            <details><summary>Scene Details</summary><div>\n\
            <details><summary>NPCs:</summary><div>Tarpi</div></details>\n\
            <details><summary>Tasks:</summary><div>Do the thing</div></details>\n\
            </div></details>\n\
            </div></details>\n\
            <div><font color=\"#ff0000\">\"Evening.\"</font> she said.\n\n\n\
            Second paragraph stays.</div>";
        let (text, ranges) = html_to_text(html);
        let card_end = text.find("\"Evening.\"").unwrap();
        assert!(!text[..card_end].contains("\n\n"), "no blank lines inside the card: {text:?}");
        assert!(text.contains("Vale Day 1"), "glued inline boundary spaced: {text:?}");
        assert!(text.contains("NPCs:"), "{text:?}");
        assert!(text.contains("Tarpi"), "{text:?}");
        assert!(text.contains("Tasks:"), "{text:?}");
        // The dim range still spans the card and nothing after it.
        let dim = ranges
            .iter()
            .filter(|(_, _, k)| matches!(k, TextRangeKind::Dim))
            .max_by_key(|(s, e, _)| e - s)
            .expect("outer dim range");
        let plain: String = text.chars().filter(|c| *c != '\n').collect();
        assert_eq!(&plain[dim.0..dim.1], "The Inn, Vale Day 1 | MorningScene DetailsNPCs:TarpiTasks:Do the thing", "dim content: {:?}", &plain[dim.0..dim.1]);
        // The font range still covers exactly the quote.
        let font = ranges
            .iter()
            .find(|(_, _, k)| matches!(k, TextRangeKind::Fg(Color::Rgb(255, 0, 0))))
            .expect("font range");
        assert_eq!(&plain[font.0..font.1], "\"Evening.\"");
        assert!(text.contains("Second paragraph stays."), "{text:?}");
    }

    #[test]
    fn voyage_tracker_scripts_round_trip() {
        // The actual Voyage scene script shape, trimmed: **scene**: block
        // becomes a details card; tracker_end closes it.
        let s = script(
            "scene",
            "/(?:<!--\\s*)?\\*\\*scene\\*\\*:\\s*(?:\\*\\s*region:\\s*([^\\n]*?)\\s*\\n)?(?:\\*\\s*location:\\s*([^\\n]*?)\\s*\\n)?/",
            "<details><summary>SCENE $1 / $2</summary></details>",
        );
        let e = RegexEngine::from_scripts(&[s]);
        assert!(e.errors.is_empty(), "{:?}", e.errors);
        let input = "<!--\n**scene**:\n* region: Vale\n* location: Inn\n-->";
        let out = e.apply_display(input, 2, Some(0));
        assert!(out.starts_with("<details>"), "{out}");
        assert!(out.contains("SCENE Vale / Inn"), "{out}");
    }

    #[test]
    fn huge_quantifier_bounds_are_refused_before_compile() {
        // The tracker idiom `[\s\S]{0,30000}?` expands to a giant program
        // in both engines (~0.3s of compile churn per script before the
        // size caps refuse it). Refuse it up front instead.
        assert_eq!(max_quantifier_bound(r"[\s\S]{0,30000}?"), 30000);
        assert_eq!(max_quantifier_bound(r"a{2,5}b{3}c{4,}"), 5);
        assert_eq!(max_quantifier_bound(r"[{99999}]x"), 0, "in a class it is literal");
        assert_eq!(max_quantifier_bound(r"no bounds"), 0);
        let s = script("big", r"/[\s\S]{0,30000}?END/g", "");
        let t = std::time::Instant::now();
        let err = match compile_one(&s) {
            Err(e) => e,
            Ok(_) => panic!("oversized bound must be refused"),
        };
        assert!(err.contains("quantifier bound"), "{err}");
        assert!(t.elapsed().as_millis() < 100, "refused fast: {:?}", t.elapsed());
        // Ordinary bounds still compile.
        assert!(compile_one(&script("ok", r"/a{0,2000}?b/g", "")).is_ok());
    }

    #[test]
    fn st_regex_selection_and_run_on_edit() {
        let mut both = script("both", "/x/", "y");
        both.markdown_only = true;
        both.prompt_only = true;
        let mut plain = script("plain", "/x/", "z");
        plain.markdown_only = false;
        plain.prompt_only = false;
        plain.run_on_edit = false;
        let mut edit_only = script("editonly", "/x/", "w");
        edit_only.markdown_only = false;
        edit_only.prompt_only = false;
        edit_only.run_on_edit = true;
        let e = RegexEngine::from_scripts(&[both, edit_only, plain]);
        // Both flags: runs in display and prompt contexts.
        assert_eq!(e.apply_display("x", 2, Some(0)), "y");
        assert_eq!(e.apply_prompt("x", 2, Some(0)), "y");
        // Plain scripts never run in display/prompt rendering, only on stored
        // content; runOnEdit gates edits.
        assert_eq!(e.apply_stored("x", 2, None, false), "w");
        assert_eq!(e.apply_stored("x", 2, None, true), "w");
        let mut e2 = RegexEngine::from_scripts(&[script("plain", "/x/", "z")]);
        if let Some(s) = e2.scripts.first_mut() {
            s.def.markdown_only = false;
            s.def.prompt_only = false;
        }
        assert_eq!(e2.apply_display("x", 2, Some(0)), "x");
        assert_eq!(e2.apply_prompt("x", 2, Some(0)), "x");
        assert_eq!(e2.apply_stored("x", 2, None, true), "x");
        assert_eq!(e2.apply_stored("x", 2, None, false), "z");
    }

    #[test]
    fn regex_macros_in_find_replace_and_trim_strings() {
        let c = Ctx {
            user: "Bo".into(),
            char_name: "Al".into(),
            description: "a+b".into(),
            ..Default::default()
        };
        let mut s = script("m", "/{{user}}-{{char}}/", "<$0>");
        s.markdown_only = true;
        s.prompt_only = false;
        s.substitute_regex = 1;
        s.trim_strings = vec!["{{char}}".into()];
        let e = RegexEngine::from_scripts(&[s]);
        // Find raw macro expands to user/char; trimStrings macros are
        // substituted before removing from the matched group.
        assert_eq!(e.apply_display_with("hi Bo-Al!", 2, Some(0), &c), "hi <Bo->!");
        // Replacement macros are expanded after group substitution.
        let mut r = script("r", "/Bo/", "[{{char}}]");
        r.markdown_only = true;
        r.prompt_only = false;
        let er = RegexEngine::from_scripts(&[r]);
        assert_eq!(er.apply_display_with("hi Bo!", 2, Some(0), &c), "hi [Al]!");
        // Escaped mode escapes regex metacharacters substituted from macros.
        let mut esc = script("esc", "/{{description}}/", "X");
        esc.markdown_only = true;
        esc.prompt_only = false;
        esc.substitute_regex = 2;
        let e2 = RegexEngine::from_scripts(&[esc]);
        assert_eq!(e2.apply_display_with("a+b a+b", 2, Some(0), &c), "X a+b");
        // substituteRegex=2 escaping + in description should not act as a regex quantifier.
        assert_eq!(e2.apply_display_with("aab", 2, Some(0), &c), "aab");
        // Fancy path also expands replacement macros.
        let mut f = script("f", "/(?<!x)({{user}})/g", "[{{char}}]");
        f.markdown_only = true;
        f.prompt_only = false;
        f.substitute_regex = 1;
        let e3 = RegexEngine::from_scripts(&[f]);
        assert_eq!(e3.apply_display_with("y Bo Bo", 2, Some(0), &c), "y [Al] [Al]");
    }

    #[test]
    fn world_info_placement_is_five() {
        let mut s = script("wi", "/dragon/g", "wyrm");
        s.placement = vec![5];
        s.markdown_only = false;
        s.prompt_only = true;
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_prompt("a dragon", 5, None), "a wyrm");
        assert_eq!(e.apply_prompt("a dragon", 4, None), "a dragon");
    }


    #[test]
    fn dynamic_substitute_regex_flags_and_variable_macros() {
        let c = Ctx {
            user: "Bo".into(),
            char_name: "Al".into(),
            description: "/x/g".into(),
            ..Default::default()
        };
        // substituteRegex RAW expands the whole findRegex (including flags).
        let mut s = script("dyn", "{{description}}", "Y");
        s.markdown_only = true;
        s.prompt_only = false;
        s.substitute_regex = 1;
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_display_with("xxx", 2, Some(0), &c), "YYY");
        // Replacement and trimStrings expand stateful macros (getvar/if).
        let mut v = script("var", "/a/", "{{if .on}}ON{{else}}OFF{{/if}}-{{getvar::v}}");
        v.markdown_only = false;
        v.prompt_only = true;
        v.trim_strings = vec!["{{getvar::trim}}".into()];
        let e = RegexEngine::from_scripts(&[v]);
        let mut state = MacroState::from_lists(
            &[("on".into(), "1".into()), ("v".into(), "V".into()), ("trim".into(), "x".into())],
            &[],
        );
        assert_eq!(e.apply_prompt_state("xax", 2, Some(0), &c, &mut state), "xON-Vx");
    }

}
