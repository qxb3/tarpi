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
//! HTML the scripts produce (Voyage's `<details>` tracker cards and
//! `<font color>` dialogue) is rendered natively by the markup renderer.

use crate::preset::{RegexScript, MAX_SCRIPTS};
use crate::prompt::{subst_s, subst_s_with_post, Ctx, MacroState};

/// Caps: a hostile or broken preset
/// cannot hang the TUI.
pub const MAX_PATTERN_CHARS: usize = 8192;
pub const MAX_INPUT_CHARS: usize = 65536;
pub const MAX_REPLACEMENTS: usize = 1000;
/// Fancy-regex fallback runs on its own thread with this budget.
pub const FANCY_TIMEOUT_MS: u64 = 250;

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
            '.' | '^' | '$' | '*' | '+' | '?' | '{' | '}' | '[' | ']' | '\\' | '/' | '|' | '('
            | ')' => {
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
                        .filter_map(|n| {
                            cap.name(n).map(|g| (n.to_string(), g.as_str().to_string()))
                        })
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
                    Some((v, next_state)) => {
                        *state = next_state;
                        v
                    }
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
        let mut skipped: Vec<String> = Vec::new();
        for s in &self.scripts {
            if s.big_input_warned
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                skipped.push(format!(
                    "regex script '{}' skipped text over {MAX_INPUT_CHARS} chars",
                    s.def.script_name
                ));
            }
        }
        (!skipped.is_empty()).then(|| skipped.join("; "))
    }

    /// Display transforms: only `markdownOnly` scripts (ST calls
    /// `getRegexedString(..., { isMarkdown: true })`).
    #[cfg(test)]
    pub fn apply_display(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
    ) -> String {
        self.apply_display_with(text, placement, depth_from_end, &Ctx::default())
    }

    #[cfg(test)]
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
    #[cfg(test)]
    pub fn apply_prompt(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
    ) -> String {
        self.apply_prompt_with(text, placement, depth_from_end, &Ctx::default())
    }

    #[cfg(test)]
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
    #[cfg(test)]
    pub fn apply_stored(
        &self,
        text: &str,
        placement: i64,
        depth_from_end: Option<usize>,
        is_edit: bool,
    ) -> String {
        self.apply_stored_with(text, placement, depth_from_end, is_edit, &Ctx::default())
    }

    #[cfg(test)]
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
    reply: std::sync::mpsc::Sender<(String, MacroState)>,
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
) -> Option<(String, MacroState)> {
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
                        let text = fancy_replace_all(
                            &job.re,
                            &job.text,
                            &job.template,
                            job.global,
                            &job.trim_strings,
                            &job.ctx,
                            &mut job_state,
                        );
                        (text, job_state)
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
    reply_rx
        .recv_timeout(std::time::Duration::from_millis(FANCY_TIMEOUT_MS))
        .ok()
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
            .filter_map(|n| {
                caps.name(n)
                    .map(|g| (n.to_string(), g.as_str().to_string()))
            })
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
        offset = if m.end() == m.start() {
            // Empty match: advance one character, never into a UTF-8
            // continuation byte, so the next match stays on a boundary.
            let mut next = m.end() + 1;
            while next <= text.len() && !text.is_char_boundary(next) {
                next += 1;
            }
            next
        } else {
            m.end()
        };
        if offset > text.len() {
            break;
        }
    }
    out.push_str(&text[last..]);
    out
}

pub(crate) fn find_seq(chars: &[char], from: usize, needle: &[char]) -> Option<usize> {
    if needle.is_empty() || chars.len() < needle.len() {
        return None;
    }
    (from..=chars.len() - needle.len()).find(|&i| &chars[i..i + needle.len()] == needle)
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
            let num = body.strip_prefix('#')?;
            let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                num.parse().ok()?
            };
            char::from_u32(code)?.to_string()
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
        crate::preset::Preset::from_value(
            &json!({
                "prompts": [],
                "extensions": {"regex_scripts": [v]}
            }),
            "T",
        )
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

        // merged: replacement_follows_sillytavern_semantics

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

        // merged: world_info_placement_is_five

        let mut s = script("wi", "/dragon/g", "wyrm");
        s.placement = vec![5];
        s.markdown_only = false;
        s.prompt_only = true;
        let e = RegexEngine::from_scripts(&[s]);
        assert_eq!(e.apply_prompt("a dragon", 5, None), "a wyrm");
        assert_eq!(e.apply_prompt("a dragon", 4, None), "a dragon");
    }

    #[test]
    fn lookbehind_falls_back_to_fancy() {
        let s = script(
            "t",
            "/(?<!\\S)#([0-9a-f]{6})[ \\t]*(\"[^\"]*\")/gim",
            "<font color=\"#$1\">$2</font>",
        );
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
    fn fancy_replacement_state_reaches_later_scripts() {
        let set = script("set", "/(?<!z)a/g", "{{setvar::k::V}}");
        let get = script("get", "/X/", "{{getvar::k}}");
        let e = RegexEngine::from_scripts(&[set, get]);
        assert!(e.errors.is_empty(), "{:?}", e.errors);
        assert_eq!(e.apply_display("aX", 2, Some(0)), "V");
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
        assert_eq!(
            e.apply_display("l!hello@world!l", 2, Some(0)),
            "l!wordheo!l"
        );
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
            fancy_via_pool(
                re,
                "a@b".to_string(),
                "$2@$1".to_string(),
                false,
                Vec::new(),
                Ctx::default(),
                MacroState::new()
            )
            .map(|(text, _)| text)
            .as_deref(),
            Some("b@a")
        );
        // Empty global matches advance by whole characters, not bytes.
        let re = fancy_regex::Regex::new(r"(?<!x)").unwrap();
        assert_eq!(
            fancy_via_pool(
                re,
                "éé".to_string(),
                "X".to_string(),
                true,
                Vec::new(),
                Ctx::default(),
                MacroState::new()
            )
            .map(|(text, _)| text),
            Some("XéXéX".to_string())
        );
        // With the breaker tripped (3 deadline misses), the script is
        // skipped entirely: input passes through untouched, immediately.
        let s = script("t", "/(?<!\\S)#([0-9a-f]{6})/g", "X");
        let e = RegexEngine::from_scripts(&[s]);
        e.scripts[0]
            .fancy_timeouts
            .store(MAX_FANCY_TIMEOUTS, std::sync::atomic::Ordering::Relaxed);
        let t0 = std::time::Instant::now();
        assert_eq!(
            e.apply_display("say #ff0000 ok", 2, Some(0)),
            "say #ff0000 ok"
        );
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
        assert_eq!(
            max_quantifier_bound(r"[{99999}]x"),
            0,
            "in a class it is literal"
        );
        assert_eq!(max_quantifier_bound(r"no bounds"), 0);
        let s = script("big", r"/[\s\S]{0,30000}?END/g", "");
        let t = std::time::Instant::now();
        let err = match compile_one(&s) {
            Err(e) => e,
            Ok(_) => panic!("oversized bound must be refused"),
        };
        assert!(err.contains("quantifier bound"), "{err}");
        assert!(
            t.elapsed().as_millis() < 100,
            "refused fast: {:?}",
            t.elapsed()
        );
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
        assert_eq!(
            e.apply_display_with("hi Bo-Al!", 2, Some(0), &c),
            "hi <Bo->!"
        );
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
        assert_eq!(
            e3.apply_display_with("y Bo Bo", 2, Some(0), &c),
            "y [Al] [Al]"
        );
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
            &[
                ("on".into(), "1".into()),
                ("v".into(), "V".into()),
                ("trim".into(), "x".into()),
            ],
            &[],
        );
        assert_eq!(
            e.apply_prompt_state("xax", 2, Some(0), &c, &mut state),
            "xON-Vx"
        );
    }
}
