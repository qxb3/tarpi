//! `/search`: finding text in the current chat.
//!
//! The search window itself is drawn by `ui::draw_search` and handled in
//! `app::search`; this module holds the matching over the chat's messages and
//! the small selection state the window keeps.

use crate::chat::{self, ChatState};
use crate::prompt;
use ratatui::layout::Rect;

/// One matching message: the message index in the chat, the speaker, the
/// normalized single-line text, and the matching character ranges in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub message: usize,
    pub speaker: String,
    pub text: String,
    /// Sorted, non-overlapping `(start, end)` character ranges in `text`.
    pub marks: Vec<(usize, usize)>,
}

impl Hit {
    /// A context window of at most `width` display columns around the first
    /// match, with `…` at clipped edges, and the match ranges shifted into it.
    pub fn snippet(&self, width: usize) -> (String, Vec<(usize, usize)>) {
        if width == 0 {
            return (String::new(), Vec::new());
        }
        let chars: Vec<char> = self.text.chars().collect();
        let mut cols = Vec::with_capacity(chars.len() + 1);
        cols.push(0usize);
        for &c in &chars {
            cols.push(cols[cols.len() - 1] + crate::ui::char_width(c));
        }
        if cols[chars.len()] <= width {
            return (self.text.clone(), self.marks.clone());
        }
        let first = self.marks.first().map(|&(s, _)| s).unwrap_or(0);
        let first_col = cols[first.min(chars.len())];
        // Start a little before the first match when it is past the left
        // third, otherwise show the message from its beginning.
        let want_col = if first_col > width / 3 {
            first_col.saturating_sub(width / 4)
        } else {
            0
        };
        let mut start = cols.partition_point(|&c| c <= want_col).saturating_sub(1);
        start = start.min(chars.len().saturating_sub(1));
        let lead = usize::from(start > 0);
        let budget = width.saturating_sub(lead);
        let mut end = start;
        while end < chars.len() && cols[end + 1] - cols[start] <= budget {
            end += 1;
        }
        let mut trail = false;
        if end < chars.len() {
            // Leave one column for the trailing ellipsis when possible.
            while end > start && cols[end] - cols[start] >= budget {
                end -= 1;
            }
            trail = cols[end] - cols[start] < budget;
        }
        let mut out = String::new();
        if start > 0 {
            out.push('\u{2026}');
        }
        for &c in &chars[start..end] {
            out.push(c);
        }
        if trail {
            out.push('\u{2026}');
        }
        let base = lead;
        let mut marks = Vec::new();
        for &(a, b) in &self.marks {
            let s = a.max(start);
            let e = b.min(end);
            if s < e {
                marks.push((base + (s - start), base + (e - start)));
            }
        }
        (out, marks)
    }
}

/// The `/search` window's state: the query, its hits and the current
/// selection / scroll position.
pub struct ChatSearch {
    pub query: String,
    pub hits: Vec<Hit>,
    pub sel: usize,
    /// First visible result row (kept in range by `ui::draw_search`).
    pub first: usize,
    /// Result rows the window shows (set by `ui::draw_search`).
    pub page: usize,
    /// The result list area at the last draw, for mouse clicks.
    pub rows: Rect,
    /// The query line at the last draw, for mouse taps (keyboard handoff).
    pub query_area: Rect,
}

impl ChatSearch {
    pub fn new(query: String) -> ChatSearch {
        ChatSearch {
            query,
            hits: Vec::new(),
            sel: 0,
            first: 0,
            page: 10,
            rows: Rect::default(),
            query_area: Rect::default(),
        }
    }

    /// Recompute the matches for `query` in this chat's messages.
    pub fn refresh(&mut self, chat: &ChatState, user_name: &str, char_name: &str) {
        self.hits = find_in_chat(chat, user_name, char_name, &self.query);
        self.sel = 0;
        self.first = 0;
    }

    pub fn move_by(&mut self, d: isize) {
        let n = self.hits.len();
        if n == 0 {
            self.sel = 0;
            return;
        }
        self.sel = (self.sel as isize + d).clamp(0, n as isize - 1) as usize;
    }

    pub fn home(&mut self) {
        self.sel = 0;
    }

    pub fn end(&mut self) {
        self.sel = self.hits.len().saturating_sub(1);
    }
}

/// All messages of `chat` whose displayed text contains every whitespace-
/// separated term of `query`, case-insensitively. System messages and
/// whitespace-only text are skipped; each hit carries the ranges of every
/// matching term for highlighting.
pub fn find_in_chat(chat: &ChatState, user_name: &str, char_name: &str, query: &str) -> Vec<Hit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (idx, m) in chat.messages().iter().enumerate() {
        if chat::is_system(m) {
            continue;
        }
        let shown = prompt::subst_display(chat::mes(m), user_name, char_name);
        let text = normalize_text(&shown);
        if text.is_empty() {
            continue;
        }
        let Some(marks) = match_marks(&text, &terms) else {
            continue;
        };
        let stored = chat::name(m);
        let speaker = if stored.trim().is_empty() {
            if chat::is_user(m) {
                user_name.to_string()
            } else {
                char_name.to_string()
            }
        } else {
            stored
        };
        hits.push(Hit {
            message: idx,
            speaker,
            text,
            marks,
        });
    }
    hits
}

/// Collapse whitespace runs (newlines included) into single spaces and trim
/// the ends, so a result is one readable line.
fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The merged character ranges where `terms` occur in `text`, or `None` if
/// any term is missing. Matching is case-insensitive; lowercasing that
/// expands a character (e.g. `İ`) keeps the original character's range.
fn match_marks(text: &str, terms: &[String]) -> Option<Vec<(usize, usize)>> {
    let mut lower = String::new();
    let mut origin: Vec<usize> = Vec::new();
    for (i, ch) in text.chars().enumerate() {
        for lc in ch.to_lowercase() {
            lower.push(lc);
            origin.push(i);
        }
    }
    // Byte offset in `lower` -> character offset in `lower`.
    let mut byte_to_char = vec![0usize; lower.len() + 1];
    let mut lower_chars = 0usize;
    for (b, _) in lower.char_indices() {
        byte_to_char[b] = lower_chars;
        lower_chars += 1;
    }
    byte_to_char[lower.len()] = lower_chars;

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for term in terms {
        if term.is_empty() {
            continue;
        }
        let mut found = false;
        for (start, _) in lower.match_indices(term) {
            found = true;
            let s_char = byte_to_char[start];
            let e_char = byte_to_char[start + term.len()];
            if s_char >= e_char || s_char >= origin.len() || e_char == 0 {
                continue;
            }
            let os = origin[s_char];
            let oe = origin[(e_char - 1).min(origin.len() - 1)] + 1;
            ranges.push((os, oe));
        }
        if !found {
            return None;
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    Some(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat_with(messages: &[(&str, &str, bool)]) -> ChatState {
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        for (name, text, is_user) in messages {
            state.push_message(json!({
                "name": name,
                "is_user": is_user,
                "is_system": false,
                "mes": text,
            }));
        }
        state
    }

    #[test]
    fn empty_query_matches_nothing() {
        let chat = chat_with(&[("User", "hello", true)]);
        assert!(find_in_chat(&chat, "User", "Tarpi", "   ").is_empty());
    }

    #[test]
    fn finds_all_terms_case_insensitively_and_skips_system_messages() {
        let chat = chat_with(&[
            ("Tarpi", "The RAIN is loud tonight.", false),
            ("User", "I like the rain", true),
            ("Sys", "rain loud", false),
        ]);
        let mut state = ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01");
        for (i, m) in chat.messages().iter().enumerate() {
            let mut v = m.clone().into_value();
            v["is_system"] = json!(i == 2);
            state.push_message(v);
        }
        let hits = find_in_chat(&state, "User", "Tarpi", "loud rain");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, 0);
        assert_eq!(hits[0].speaker, "Tarpi");
        assert_eq!(hits[0].text, "The RAIN is loud tonight.");
        let chars: Vec<char> = hits[0].text.chars().collect();
        let words: Vec<String> = hits[0]
            .marks
            .iter()
            .map(|&(a, b)| chars[a..b].iter().collect())
            .collect();
        assert_eq!(words, vec!["RAIN".to_string(), "loud".to_string()]);
    }

    #[test]
    fn resolves_display_macros_and_speakers() {
        let chat = chat_with(&[("", "{{char}} greets {{user}}", false)]);
        let hits = find_in_chat(&chat, "User", "Tarpi", "tarpi greets user");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].speaker, "Tarpi");
        assert_eq!(hits[0].text, "Tarpi greets User");
    }

    #[test]
    fn snippet_crops_around_the_first_match_and_shifts_matches() {
        let text = "abcdefghij klmnopqrst uvwxyz 12345 67890";
        let start = text.chars().position(|c| c == 'k').unwrap();
        let end = start + "klmn".chars().count();
        let hit = Hit {
            message: 0,
            speaker: "User".into(),
            text: text.into(),
            marks: vec![(start, end)],
        };
        let (snip, marks) = hit.snippet(16);
        assert!(snip.starts_with('\u{2026}'), "{snip:?}");
        assert!(snip.ends_with('\u{2026}'), "{snip:?}");
        assert!(snip.chars().count() <= 16, "{snip:?}");
        assert_eq!(marks.len(), 1);
        let sc: Vec<char> = snip.chars().collect();
        let marked: String = sc[marks[0].0..marks[0].1].iter().collect();
        assert_eq!(marked, "klmn");

        // merged: short_text_is_not_cropped

        let hit = Hit {
            message: 2,
            speaker: "Tarpi".into(),
            text: "short and sweet".into(),
            marks: vec![(0, 5)],
        };
        let (snip, marks) = hit.snippet(80);
        assert_eq!(snip, "short and sweet");
        assert_eq!(marks, vec![(0, 5)]);
    }

    #[test]
    fn snippet_fits_display_columns_with_wide_characters() {
        let text = "日本語のテキストがここにあります 検索語 もっと続く";
        let start = text.chars().position(|c| c == '検').unwrap();
        let hit = Hit {
            message: 0,
            speaker: "User".into(),
            text: text.into(),
            marks: vec![(start, start + 3)],
        };
        for width in [1, 2, 3, 4, 6, 8, 12, 20, 40] {
            let (snip, marks) = hit.snippet(width);
            let cols: usize = snip.chars().map(crate::ui::char_width).sum();
            assert!(
                cols <= width,
                "width {width}: snippet {snip:?} takes {cols} columns"
            );
            let count = snip.chars().count();
            for (a, b) in marks {
                assert!(a < b && b <= count, "width {width}: marks {:?}", (a, b));
            }
        }
        let (snip, marks) = hit.snippet(12);
        let chars: Vec<char> = snip.chars().collect();
        let marked: String = marks
            .iter()
            .flat_map(|&(a, b)| chars[a..b].iter().copied())
            .collect();
        assert!(
            marked.contains("検索語"),
            "snippet {snip:?} marks {marks:?}"
        );
    }

    #[test]
    fn selection_stays_in_range_and_refresh_resets_it() {
        let chat = chat_with(&[("Tarpi", "one two", false), ("User", "two three", true)]);
        let mut s = ChatSearch::new("two".into());
        s.refresh(&chat, "User", "Tarpi");
        assert_eq!(s.hits.len(), 2);
        s.move_by(5);
        assert_eq!(s.sel, 1);
        s.move_by(-5);
        assert_eq!(s.sel, 0);
        s.end();
        assert_eq!(s.sel, 1);
        s.home();
        assert_eq!(s.sel, 0);
        s.query = "three".into();
        s.refresh(&chat, "User", "Tarpi");
        assert_eq!(s.hits.len(), 1);
        assert_eq!(s.sel, 0);
        assert_eq!(s.hits[0].message, 1);
    }
}
