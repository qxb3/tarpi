//! Offline spell checking for everything that can be edited: the chat input
//! box and the text fields of the `/char` and persona windows. Misspelled
//! words are drawn with a red underline (see `ui::input_row`).
//!
//! The word list (`dict/en.txt`, built by `tools/gen_dict.py`) is compiled
//! into the program: lowercase words, one per line, sorted by byte value.
//! It is the union of the Hunspell dictionaries for the modern English
//! variants (American, British, Canadian, Australian and South African),
//! the previous list kept whole, curated modern, roleplay and regional
//! (Indian, New Zealand, Irish, Singaporean) vocabulary, and derived
//! forms Hunspell never generates (`dict/derived.txt`: `-ly` adverbs of
//! participial adjectives like `obsessedly`, `-ness` nouns, ...), so a
//! correct spelling in any of them passes. A lookup is one hash probe: the
//! lines of the embedded text are indexed into a shared set lazily, on
//! first use (spell checking is off by default, so start-up still costs
//! nothing), and opening the suggestion menu takes milliseconds: one-edit
//! answers come from a few hundred probes, while farther suggestions use one
//! dictionary scan with optimal-string-alignment distance when needed. The
//! answer for the text in the box is cached and only worked out again when
//! the text changes.
//!
//! Extra words that are never marked: the ones in
//! `~/.config/tarpi/dictionary.txt` (one per line, `#` starts a comment), and
//! the names of the character and of your persona.
//!
//! Short words are held to the same standard: only real one- and two-letter
//! words pass (`a`, `I`, `of`, `up`, ...), so `ho` and `x` are marked. What is
//! left alone: single capital letters (initials), `e.g.`-style abbreviations,
//! ALL-CAPS words, words with a capital inside (`iPhone`), anything with a
//! digit, `_ @ / \ # { } < > =` in it
//! (links, paths, `{{macros}}`), a leading `/command`, and text that is not
//! in Latin letters. Hyphenated words are checked part by part, `'s` is
//! allowed after any known word, and stretched words (`sooo`, `heyyy`) pass
//! when a shorter spelling is a word.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// The word list: lowercase, one word per line, sorted by byte value.
static WORDS: &str = include_str!("../dict/en.txt");

/// Words that start with an apostrophe in casual writing (`'em`, `'til`).
const CLIPPED: &[&str] = &[
    "em", "til", "cause", "bout", "round", "tis", "twas", "cuz", "sup", "kay", "nuff",
];

/// Every line of `WORDS` as a set, built lazily on first use and shared by
/// every checker: one O(1) hash probe instead of ~22 binary-search steps
/// over the text. The set borrows the embedded text (no word copies), and
/// it is only built when spell checking is actually on.
fn word_index() -> &'static HashSet<&'static str> {
    static INDEX: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let mut set = HashSet::with_capacity(WORDS.lines().count());
        set.extend(WORDS.lines());
        set
    })
}

/// Is `word` (lowercase) in the built-in list?
fn listed_words(word: &str) -> bool {
    !word.is_empty() && word_index().contains(word)
}

/// Is `word` (lowercase) in the built-in list, by binary search (no index
/// build): for one-off questions outside the spell checker itself.
pub(crate) fn is_dictionary_word(word: &str) -> bool {
    listed(WORDS, word)
}

/// Is `word` (lowercase) one of the lines of `data`, which is sorted by byte
/// value? Binary search over the text: the region `lo..hi` always starts at a
/// line start and ends at a line start (or at the end of the text). The
/// spell checker's own lookups go through the hash index above; this stays
/// for the tests and for one-shot questions like the continue glue in
/// `chat::join_continuation`, where building the index just to ask once
/// would cost more than the search.
pub(crate) fn listed(data: &str, word: &str) -> bool {
    let d = data.as_bytes();
    let w = word.as_bytes();
    if w.is_empty() {
        return false;
    }
    let (mut lo, mut hi) = (0usize, d.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let start = d[..mid]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1);
        let line_end = d[mid..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(d.len(), |p| mid + p);
        // Checkouts on Windows may turn the embedded dictionary's LF into
        // CRLF; compare the word without the carriage return.
        let end = if line_end > start && d[line_end - 1] == b'\r' {
            line_end - 1
        } else {
            line_end
        };
        match Ord::cmp(&d[start..end], w) {
            Ordering::Equal => return true,
            Ordering::Less => lo = line_end + 1,
            Ordering::Greater => hi = start,
        }
    }
    false
}

fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '\u{2019}'
}

/// A letter of the Latin alphabet (with accents). Words in other scripts are
/// not checked, since the list is English.
fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c)
}

/// `sooo` -> `soo` (`max` = 2) or `so` (`max` = 1): runs of the same letter
/// cut down to at most `max` letters.
fn squeeze(word: &str, max: usize) -> String {
    let mut out = String::with_capacity(word.len());
    let mut last: Option<char> = None;
    let mut run = 0usize;
    for c in word.chars() {
        if Some(c) == last {
            run += 1;
        } else {
            last = Some(c);
            run = 1;
        }
        if run <= max {
            out.push(c);
        }
    }
    out
}

/// The `(start, end)` char ranges of the misspelled words of `text`
/// (`end` exclusive). `is_known` gets a lowercase word.
fn find(text: &[char], is_known: impl Fn(&str) -> bool) -> Vec<(usize, usize)> {
    let known = |lc: &str| -> bool {
        if is_known(lc) {
            return true;
        }
        match lc.strip_suffix("'s") {
            Some(base) => !base.is_empty() && is_known(base),
            None => false,
        }
    };
    let mut out = Vec::new();
    let n = text.len();
    let mut i = 0usize;
    let mut first_chunk = true;
    while i < n {
        if text[i].is_whitespace() {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && !text[i].is_whitespace() {
            i += 1;
        }
        let e = i;
        let at_start = first_chunk;
        first_chunk = false;
        let chunk = &text[s..e];
        // `/regen` and friends.
        if at_start && chunk[0] == '/' {
            continue;
        }
        // Links, paths, macros, numbers and the like.
        if chunk.iter().any(|&c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    '_' | '@' | '/' | '\\' | '#' | '{' | '}' | '<' | '>' | '='
                )
        }) {
            continue;
        }
        let mut j = s;
        while j < e {
            if !text[j].is_alphabetic() {
                j += 1;
                continue;
            }
            // A run of letters; an apostrophe belongs to it between letters.
            let ws = j;
            while j < e
                && (text[j].is_alphabetic()
                    || (is_apostrophe(text[j]) && j + 1 < e && text[j + 1].is_alphabetic()))
            {
                j += 1;
            }
            let we = j;
            let letters = &text[ws..we];
            if letters.len() == 1 {
                // Initials and grades (`J.`, `Plan B`) and abbreviations like
                // `e.g.` and `p.m.`; any other single letter must be a word.
                if letters[0].is_uppercase() {
                    continue;
                }
                let dot_after = we + 1 < e && text[we] == '.' && text[we + 1].is_alphabetic();
                let dot_before = ws >= s + 2 && text[ws - 1] == '.' && text[ws - 2].is_alphabetic();
                if dot_after || dot_before {
                    continue;
                }
            }
            if !letters.iter().all(|&c| is_apostrophe(c) || is_latin(c)) {
                continue;
            }
            // ALL CAPS (acronyms) and inner capitals (iPhone, McDonald).
            if letters.iter().skip(1).any(|c| c.is_uppercase()) {
                continue;
            }
            // Lowercase in the same pass that copies the word out (one
            // allocation, and the curly apostrophe becomes a straight one).
            let mut lc = String::with_capacity(we - ws);
            for &c in letters {
                if is_apostrophe(c) {
                    lc.push('\'');
                } else if c.is_ascii() {
                    lc.push(c.to_ascii_lowercase());
                } else {
                    lc.extend(c.to_lowercase());
                }
            }
            if ws > s && is_apostrophe(text[ws - 1]) && CLIPPED.contains(&lc.as_str()) {
                continue;
            }
            if known(&lc) {
                continue;
            }
            // A stretched word needs a real word underneath: `sooo` -> `so`,
            // but `aaaa` -> `a` is only the same letter over and over.
            let two = squeeze(&lc, 2);
            let one = squeeze(&lc, 1);
            let real = |s: &str| {
                let first = s.chars().next();
                known(s) && s.chars().any(|c| Some(c) != first)
            };
            if (two != lc && real(&two)) || (one != lc && real(&one)) {
                continue;
            }
            out.push((ws, we));
        }
    }
    out
}

/// The kind of a one-letter edit, in the order `suggest` tries them out:
/// swaps and inserts first (the typo kinds its ranking favours), then
/// deletes and replacements.
#[derive(Clone, Copy, PartialEq)]
enum Edit {
    Swap,
    Insert,
    Delete,
    Replace,
}

/// Calls `f` with every spelling one `kind` edit away from `c` (Norvig's
/// method, one kind at a time), writing each into the reused `buf` so no
/// per-spelling allocation happens; `f` copies what it keeps and returns
/// false to stop the search early.
fn edits_of(kind: Edit, c: &[char], buf: &mut String, mut f: impl FnMut(&str) -> bool) {
    const ALPHA: &str = "abcdefghijklmnopqrstuvwxyz'";
    match kind {
        Edit::Delete => {
            for i in 0..c.len() {
                buf.clear();
                buf.extend(&c[..i]);
                buf.extend(&c[i + 1..]);
                if !f(buf) {
                    return;
                }
            }
        }
        Edit::Swap => {
            for i in 0..c.len().saturating_sub(1) {
                buf.clear();
                buf.extend(&c[..i]);
                buf.push(c[i + 1]);
                buf.push(c[i]);
                buf.extend(&c[i + 2..]);
                if !f(buf) {
                    return;
                }
            }
        }
        Edit::Insert => {
            for i in 0..=c.len() {
                for a in ALPHA.chars() {
                    buf.clear();
                    buf.extend(&c[..i]);
                    buf.push(a);
                    buf.extend(&c[i..]);
                    if !f(buf) {
                        return;
                    }
                }
            }
        }
        Edit::Replace => {
            for i in 0..c.len() {
                for a in ALPHA.chars() {
                    if c[i] == a {
                        continue;
                    }
                    buf.clear();
                    buf.extend(&c[..i]);
                    buf.push(a);
                    buf.extend(&c[i + 1..]);
                    if !f(buf) {
                        return;
                    }
                }
            }
        }
    }
}

/// Ranking key of a suggestion: distance first, then typo kind (swapped
/// letters, then missing letters, then anything else), then keeping the
/// first letter and the length; the spelling itself breaks remaining ties.
type Ranked = (u8, u8, bool, usize, String);

fn rank_of(cl: &[char], cand: &str, dist: u8) -> Ranked {
    let cc: Vec<char> = cand.chars().collect();
    // One adjacent swap away: the first letter that differs is the swap.
    let swapped = cc.len() == cl.len() && {
        let mut i = 0;
        while i < cc.len() && cc[i] == cl[i] {
            i += 1;
        }
        i + 1 < cc.len() && cc[i] == cl[i + 1] && cc[i + 1] == cl[i] && cc[i + 2..] == cl[i + 2..]
    };
    // The candidate has letters the typed word is missing: `cl` is a
    // subsequence of `cc`.
    let missing = cc.len() > cl.len() && {
        let mut j = 0;
        for &c in &cc {
            if j < cl.len() && c == cl[j] {
                j += 1;
            }
        }
        j == cl.len()
    };
    let kind = if swapped {
        0
    } else if missing {
        1
    } else {
        2
    };
    (
        dist,
        kind,
        cc.first() != cl.first(),
        cc.len().abs_diff(cl.len()),
        cand.to_string(),
    )
}

/// Longest misspelled word considered for suggestions.
const MAX_SUGGEST_CHARS: usize = 48;
/// Stack rows for the ASCII optimal-string-alignment distance.
const MAX_OSA_BYTES: usize = 64;

/// Optimal string alignment distance (Levenshtein plus adjacent swaps).
/// Returns `None` when the distance exceeds `max`.
fn osa_distance_bytes(a: &[u8], b: &[u8], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max || a.len() > MAX_OSA_BYTES || b.len() > MAX_OSA_BYTES {
        return None;
    }
    let (n, m) = (a.len(), b.len());
    let mut prev2 = [0u8; MAX_OSA_BYTES + 1];
    let mut prev = [0u8; MAX_OSA_BYTES + 1];
    let mut cur = [0u8; MAX_OSA_BYTES + 1];
    for j in 0..=m {
        prev[j] = j as u8;
    }
    for i in 1..=n {
        cur[0] = i as u8;
        let mut row_min = cur[0];
        for j in 1..=m {
            let cost = u8::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(prev2[j - 2] + 1);
            }
            cur[j] = d;
            row_min = row_min.min(d);
        }
        if row_min > max as u8 {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[m] as usize;
    (d <= max).then_some(d)
}

fn osa_distance_chars(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev2 = vec![0usize; b.len() + 1];
    let mut prev = vec![0usize; b.len() + 1];
    let mut cur = vec![0usize; b.len() + 1];
    for (j, slot) in prev.iter_mut().enumerate() {
        *slot = j;
    }
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(prev2[j - 2] + 1);
            }
            cur[j] = d;
            row_min = row_min.min(d);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    let d = prev[b.len()];
    (d <= max).then_some(d)
}

/// The spell checker, shared by every editable text (the chat input box and
/// the fields of the `/char` and persona windows).
pub struct Checker {
    /// Words from `dictionary.txt` (lowercase).
    user: HashSet<String>,
    /// Names of the character and the persona (lowercase, one word each).
    names: HashSet<String>,
    names_key: String,
    /// Names of the window that is open (the name field being edited).
    extra: HashSet<String>,
    extra_key: String,
    /// Hash of both name lists: part of every cache key.
    sig: u64,
    /// Marks by hash of (names, text): a window with many fields draws them
    /// all on every key press, and only the changed one is worked out again.
    cache: RefCell<HashMap<u64, Vec<(usize, usize)>>>,
}

/// How many answers are kept before the oldest is evicted.
const CACHE_MAX: usize = 128;

/// Every word of every name, lowercase.
fn word_set(names: &[&str]) -> HashSet<String> {
    names
        .iter()
        .flat_map(|n| n.split(|c: char| !c.is_alphabetic() && !is_apostrophe(c)))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase().replace('\u{2019}', "'"))
        .collect()
}

impl Checker {
    fn empty() -> Checker {
        let mut c = Checker {
            user: HashSet::new(),
            names: HashSet::new(),
            names_key: String::new(),
            extra: HashSet::new(),
            extra_key: String::new(),
            sig: 0,
            cache: RefCell::new(HashMap::new()),
        };
        c.resign();
        c
    }

    /// A checker with the user's own dictionary
    /// (`~/.config/tarpi/dictionary.txt`) loaded, if there is one.
    pub fn new() -> Checker {
        let mut c = Checker::empty();
        if let Some(text) =
            crate::config::dictionary_path().and_then(|p| std::fs::read_to_string(p).ok())
        {
            for line in text.lines() {
                let w = line.trim();
                if w.is_empty() || w.starts_with('#') {
                    continue;
                }
                c.user.insert(w.to_lowercase().replace('\u{2019}', "'"));
            }
        }
        c
    }

    fn resign(&mut self) {
        let mut h = DefaultHasher::new();
        self.names_key.hash(&mut h);
        self.extra_key.hash(&mut h);
        self.sig = h.finish();
    }

    /// Names that are always right (the character, the persona). Every word
    /// of every name counts on its own.
    pub fn set_names(&mut self, names: &[&str]) {
        let key = names.join("\n");
        if key == self.names_key {
            return;
        }
        self.names = word_set(names);
        self.names_key = key;
        self.resign();
    }

    /// More names that are right while a window is drawn (the name being
    /// typed into its name field). Call with `&[]` for none.
    pub fn set_extra(&mut self, names: &[&str]) {
        let key = names.join("\n");
        if key == self.extra_key {
            return;
        }
        self.extra = word_set(names);
        self.extra_key = key;
        self.resign();
    }

    /// The char ranges of the misspelled words of `text`.
    pub fn marks(&self, text: &str) -> Vec<(usize, usize)> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut h = DefaultHasher::new();
        self.sig.hash(&mut h);
        text.hash(&mut h);
        let key = h.finish();
        if let Some(v) = self.cache.borrow().get(&key) {
            return v.clone();
        }
        let chars: Vec<char> = text.chars().collect();
        let found = {
            let user = &self.user;
            let names = &self.names;
            let extra = &self.extra;
            find(&chars, |w| {
                listed_words(w) || user.contains(w) || names.contains(w) || extra.contains(w)
            })
        };
        {
            let mut cache = self.cache.borrow_mut();
            if cache.len() >= CACHE_MAX {
                // Evict one entry, not the whole cache.
                if let Some(oldest) = cache.keys().next().cloned() {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, found.clone());
        }
        found
    }

    fn is_word(&self, w: &str) -> bool {
        listed_words(w) || self.user.contains(w) || self.names.contains(w) || self.extra.contains(w)
    }

    /// Add every known word within `max_dist` edits of `cl`, skipping words
    /// already in `found`. ASCII words use a stack-only byte distance and a
    /// letter-count lower bound; non-ASCII words fall back to chars.
    fn scan_suggestions(
        &self,
        cl: &[char],
        lc: &str,
        max_dist: usize,
        found: &mut HashSet<String>,
        ranked: &mut Vec<Ranked>,
    ) {
        let ascii_query = lc.is_ascii();
        let query_bytes = lc.as_bytes();
        let mut query_counts = [0u8; 26];
        if ascii_query {
            for &b in query_bytes {
                if b.is_ascii_lowercase() {
                    query_counts[(b - b'a') as usize] += 1;
                }
            }
        }
        let mut visit = |cand: &str| {
            if cand.is_empty() {
                return;
            }
            let dist = if ascii_query && cand.is_ascii() {
                let cand_bytes = cand.as_bytes();
                if cand_bytes.len().abs_diff(query_bytes.len()) > max_dist {
                    return;
                }
                let mut counts = [0u8; 26];
                for &b in cand_bytes {
                    if b.is_ascii_lowercase() {
                        counts[(b - b'a') as usize] += 1;
                    }
                }
                let (mut positive, mut negative) = (0usize, 0usize);
                for i in 0..26 {
                    if query_counts[i] > counts[i] {
                        positive += (query_counts[i] - counts[i]) as usize;
                    } else {
                        negative += (counts[i] - query_counts[i]) as usize;
                    }
                }
                if positive.max(negative) > max_dist {
                    return;
                }
                match osa_distance_bytes(query_bytes, cand_bytes, max_dist) {
                    Some(d) if d > 0 => d,
                    _ => return,
                }
            } else {
                let cc: Vec<char> = cand.chars().collect();
                if cc.len().abs_diff(cl.len()) > max_dist {
                    return;
                }
                match osa_distance_chars(cl, &cc, max_dist) {
                    Some(d) if d > 0 => d,
                    _ => return,
                }
            };
            if !found.contains(cand) && found.insert(cand.to_string()) {
                ranked.push(rank_of(cl, cand, dist as u8));
            }
        };
        for word in WORDS.lines() {
            visit(word);
        }
        for word in self.user.iter() {
            visit(word);
        }
        for word in self.names.iter() {
            visit(word);
        }
        for word in self.extra.iter() {
            visit(word);
        }
    }

    /// Up to `max` spellings for the misspelled `word`, best first: one edit
    /// away first (a swapped pair, then words that keep the first letter and
    /// the length), then farther words found by scanning the dictionary when
    /// fewer than `max` one-edit answers exist. Words of eight or more chars
    /// also search three edits away. The capital letter at the start of
    /// `word` is kept.
    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        let lc = word.to_lowercase().replace('\u{2019}', "'");
        let cl: Vec<char> = lc.chars().collect();
        if cl.is_empty() || cl.len() > MAX_SUGGEST_CHARS {
            return Vec::new();
        }
        // The word itself is never suggested; `found` holds every word
        // accepted so far, so nothing is offered twice.
        let mut found: HashSet<String> = HashSet::new();
        found.insert(lc.clone());
        let mut ranked: Vec<Ranked> = Vec::new();
        let mut buf = String::with_capacity(lc.len() + 2);
        // One edit away: every kind, complete (only a few hundred tries).
        for kind in [Edit::Swap, Edit::Insert, Edit::Delete, Edit::Replace] {
            edits_of(kind, &cl, &mut buf, |cand| {
                if cand != lc.as_str()
                    && !found.contains(cand)
                    && self.is_word(cand)
                    && found.insert(cand.to_string())
                {
                    ranked.push(rank_of(&cl, cand, 1));
                }
                true
            });
        }
        if ranked.len() < max {
            let scan_dist = if cl.len() >= 8 { 3 } else { 2 };
            self.scan_suggestions(&cl, &lc, scan_dist, &mut found, &mut ranked);
        }
        ranked.sort();
        let upper = word.chars().next().is_some_and(|c| c.is_uppercase());
        ranked
            .into_iter()
            .take(max)
            .map(|r| {
                if upper {
                    let mut ch = r.4.chars();
                    match ch.next() {
                        Some(f) => f.to_uppercase().chain(ch).collect(),
                        None => r.4,
                    }
                } else {
                    r.4
                }
            })
            .collect()
    }

    /// Like `marks`, but the word the cursor (a char index) is in or right
    /// behind is left out when `typing` has it: that word is still being
    /// typed. `None` when the text is not being typed into.
    pub fn marks_typing(&self, text: &str, typing: Option<usize>) -> Vec<(usize, usize)> {
        let mut marks = self.marks(text);
        if let Some(c) = typing {
            marks.retain(|&(s, e)| c < s || c > e);
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The misspelled words of `text`.
    fn bad(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        find(&chars, |w| listed(WORDS, w))
            .into_iter()
            .map(|(s, e)| chars[s..e].iter().collect())
            .collect()
    }

    #[test]
    fn the_list_is_sorted_and_lowercase() {
        let mut prev = "";
        for w in WORDS.lines() {
            assert!(w > prev, "{prev:?} before {w:?}");
            assert_eq!(w, w.to_lowercase());
            prev = w;
        }
    }

    #[test]
    fn lookup_finds_every_word_and_nothing_else() {
        for w in WORDS.lines().step_by(97) {
            assert!(listed(WORDS, w), "{w}");
        }
        assert!(listed(WORDS, "hello"));
        assert!(listed(WORDS, "don't"));
        assert!(!listed(WORDS, "helo"));
        assert!(!listed(WORDS, "zzzzzz"));
        assert!(!listed(WORDS, ""));
        // A part of a line is not a word.
        assert!(!listed(WORDS, "hell o"));
        assert!(listed("a\nb\nc\n", "a"));
        assert!(listed("a\nb\nc\n", "c"));
        assert!(!listed("a\nb\nc\n", "d"));
        assert!(listed("a\r\nb\r\nc\r\n", "b"));
        assert!(!listed("a\r\nb\r\nc\r\n", "a\r"));
    }

    #[test]
    fn marks_wrong_words_only() {
        assert_eq!(bad("I recieve teh letter"), vec!["recieve", "teh"]);
        assert!(bad("The quick brown fox jumps over the lazy dog.").is_empty());
    }

    #[test]
    fn ranges_are_char_positions() {
        let chars: Vec<char> = "ok teh".chars().collect();
        assert_eq!(find(&chars, |w| listed(WORDS, w)), vec![(3, 6)]);
        // After a multi-byte character the positions still count chars.
        let chars: Vec<char> = "caf\u{e9} teh".chars().collect();
        assert_eq!(find(&chars, |w| listed(WORDS, w)), vec![(5, 8)]);
    }

    #[test]
    fn apostrophes_and_possessives() {
        assert!(bad("don't can\u{2019}t it's").is_empty());
        assert!(bad("the dog's bone").is_empty());
    }

    #[test]
    fn quotes_around_words_are_not_part_of_them() {
        assert_eq!(
            bad("\"teh\" and 'teh' and *teh*"),
            vec!["teh", "teh", "teh"]
        );
        assert!(bad("'em 'til").is_empty());
    }

    #[test]
    fn hyphenated_words_are_checked_by_part() {
        assert!(bad("well-known").is_empty());
        assert_eq!(bad("well-knwon"), vec!["knwon"]);
    }

    #[test]
    fn things_that_are_not_words_are_left_alone() {
        assert!(bad("NASA iPhone McDonald 3rd abc123 snake_case").is_empty());
        assert!(bad("see https://exmple.com/pge or me@exmple.com").is_empty());
        assert!(bad("{{user}} and {{chr}}").is_empty());
        assert!(bad("/regen she hesitates").is_empty());
        assert_eq!(bad("/regen sehe"), vec!["sehe"]);
        assert!(bad("\u{4f60}\u{597d} \u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}").is_empty());
    }

    #[test]
    fn short_words_must_be_real_words() {
        assert_eq!(bad("ho"), vec!["ho"]);
        assert_eq!(bad("hx wz u x"), vec!["hx", "wz", "u", "x"]);
        assert_eq!(bad("is it ok to go up or on to us"), Vec::<String>::new());
        assert!(bad("I a o").is_empty());
        assert_eq!(bad("ho ho ho"), vec!["ho", "ho", "ho"]);
        // Abbreviations of the book list do not pass any more.
        assert_eq!(bad("cpl ctr"), vec!["cpl", "ctr"]);
        assert!(bad("hmm shh").is_empty());
    }

    #[test]
    fn initials_and_dotted_abbreviations_are_left_alone() {
        assert!(bad("Plan B and Malcolm X, J. R. R. Tolkien").is_empty());
        assert!(bad("e.g. i.e. 5 p.m. and a.m.").is_empty());
        assert_eq!(bad("see u."), vec!["u"]);
    }

    #[test]
    fn stretched_words_pass_when_a_short_form_is_a_word() {
        assert!(bad("sooo heyyy noooo").is_empty());
        assert_eq!(bad("blorrrp"), vec!["blorrrp"]);
        // The same letter repeated is never a word, however short the root.
        assert_eq!(
            bad("a aaaa aaaaa aaaa aaaaaaaaaa"),
            vec!["aaaa", "aaaaa", "aaaa", "aaaaaaaaaa"]
        );
        assert_eq!(bad("bbb xx"), vec!["bbb", "xx"]);
    }

    #[test]
    fn capitals_do_not_matter() {
        assert!(bad("Hello HELLO hello").is_empty());
        assert_eq!(bad("Helo"), vec!["Helo"]);
    }

    #[test]
    fn british_and_commonwealth_spellings_pass() {
        assert!(bad("colour favourite centre theatre organise realise travelled cancelled behaviour honour labour neighbour flavour humour licence practise analyse programme catalogue metre litre fibre sombre cosy kerb pyjamas encyclopaedia anaemia diarrhoea").is_empty());
        // Canadian, Australian and South African everyday words.
        assert!(bad("loonie toonie toque cheque").is_empty());
        assert!(bad("thongs sunnies ute arvo servo snags").is_empty());
        assert!(bad("braai bakkie ubuntu howzit vetkoek boerewors").is_empty());
        // The American spellings pass too: the list is a union of variants.
        assert!(bad("color favorite center organize realize traveled").is_empty());

        // merged: modern_and_regional_words_pass

        assert!(bad("livestreaming doomscrolling rizz yeet sus bussin deadass delulu situationship breadcrumbing gaslighting mansplaining chatbot llm wfh vlog influencers subreddit tiktoker nonbinary misgendered deadnaming quietquitting sidehustle airfryer mealprepped screensharing speedrunner superspreader antivaxxer passkey manhwa webtoon cottagecore").is_empty());
        // Indian, New Zealand, Irish and Singapore English.
        assert!(bad("prepone batchmate jugaad marae jandal chillybin craic eejit gobshite kopitiam shiok kiasu").is_empty());
        assert!(bad("wh\u{101}nau whanau hap\u{16b} hapu").is_empty());
        // Current chat shorthand of two or three letters.
        assert!(bad("ai llm nft wfh btw xe ze").is_empty());

        // merged: derived_forms_pass

        // Adverbs of participial adjectives: Hunspell has `obsessed` but
        // never generated `obsessedly` (dict/derived.txt now does).
        assert!(bad("obsessedly boredly frightenedly surprisedly annoyedly stunnedly shockedly sillily sighingly quaverily unfazedly").is_empty());
        // And the matching -ness nouns.
        assert!(bad("abashedness unfazedness").is_empty());
        // Obsolete wrong variants of those adverbs are still wrong.
        assert_eq!(bad("truely wholely"), vec!["truely", "wholely"]);
    }

    #[test]
    fn names_and_the_user_dictionary_count() {
        let mut c = Checker::empty();
        c.user.insert("blorp".to_string());
        assert_eq!(c.marks("Tarpi and blorp"), vec![(0, 5)]);
        c.set_names(&["Tarpi", "Dr. Tarpi (Boss)"]);
        assert!(c.marks("Tarpi and blorp and Tarpi's boss").is_empty());
    }

    #[test]
    fn extra_names_count_until_they_are_taken_away() {
        let mut c = Checker::empty();
        c.set_extra(&["Kaori"]);
        assert!(c.marks("Kaori").is_empty());
        c.set_extra(&[]);
        assert_eq!(c.marks("Kaori"), vec![(0, 5)]);
    }

    #[test]
    fn suggestions_fix_common_typos() {
        let c = Checker::empty();
        assert_eq!(c.suggest("teh", 6).first().map(|s| s.as_str()), Some("the"));
        assert!(c.suggest("recieve", 6).contains(&"receive".to_string()));
        assert!(c.suggest("colur", 6).contains(&"colour".to_string()));
        assert!(c.suggest("orgnise", 6).contains(&"organise".to_string()));
        assert!(c.suggest("helo", 6).contains(&"hello".to_string()));
        assert!(c.suggest("Helo", 6).contains(&"Hello".to_string()));
        assert!(c.suggest("wnat", 6).contains(&"want".to_string()));
        assert!(c.suggest("aaaa", 6).len() <= 6);
        assert!(c.suggest("", 6).is_empty());
    }

    #[test]
    fn suggestions_cover_farther_typos_in_long_words() {
        let c = Checker::empty();
        assert!(c
            .suggest("miscomunicaton", 6)
            .contains(&"miscommunication".to_string()));
        assert!(c
            .suggest("acommodatoin", 6)
            .contains(&"accommodation".to_string()));
        assert!(c
            .suggest("acomodatoin", 6)
            .contains(&"accommodation".to_string()));
    }

    #[test]
    fn suggestions_know_names_and_user_words() {
        let mut c = Checker::empty();
        c.set_names(&["Tarpi"]);
        assert!(c.suggest("Trapi", 6).contains(&"Tarpi".to_string()));
    }

    #[test]
    fn the_cache_follows_the_text() {
        let c = Checker::empty();
        assert_eq!(c.marks("teh").len(), 1);
        assert_eq!(c.marks("teh").len(), 1);
        assert!(c.marks("the").is_empty());
        assert!(c.marks("").is_empty());
    }

    #[test]
    fn the_word_being_typed_is_not_marked() {
        let c = Checker::empty();
        // Cursor at the end of `teh`, or inside it: still being typed.
        assert!(c.marks_typing("ok teh", Some(6)).is_empty());
        assert!(c.marks_typing("ok teh", Some(4)).is_empty());
        // Cursor on the space after it, or elsewhere: judged.
        assert_eq!(c.marks_typing("ok teh ", Some(7)), vec![(3, 6)]);
        assert_eq!(c.marks_typing("ok teh", Some(1)), vec![(3, 6)]);
        assert_eq!(c.marks_typing("ok teh", None), vec![(3, 6)]);
    }
}
