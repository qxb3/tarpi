//! Optional SDK widgets built on the protocol surface: list/selection, text
//! input, buttons, tabs, paged log, and scroll area. They are conveniences;
//! raw cells and input events remain available.

use crate::*;

#[derive(Clone, Debug)]
pub struct ListWidget {
    pub items: Vec<String>,
    pub selected: usize,
    pub offset: usize,
    pub visible: usize,
}

impl Default for ListWidget {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            selected: 0,
            offset: 0,
            visible: 1,
        }
    }
}

impl ListWidget {
    pub fn new(items: Vec<String>, visible: usize) -> Self {
        Self {
            items,
            selected: 0,
            offset: 0,
            visible: visible.max(1),
        }
    }

    pub fn handle(&mut self, event: &InputEvent) -> bool {
        let InputEvent::Key { code, .. } = event else {
            return false;
        };
        let vis = self.visible.max(1);
        match code.as_str() {
            "Up" => {
                self.selected = self.selected.min(self.items.len().saturating_sub(1));
                self.selected = self.selected.saturating_sub(1);
                self.ensure_visible();
                true
            }
            "Down" => {
                self.selected = self.selected.min(self.items.len().saturating_sub(1));
                if self.selected + 1 < self.items.len() {
                    self.selected += 1;
                }
                self.ensure_visible();
                true
            }
            "Home" => {
                self.selected = 0;
                self.ensure_visible();
                true
            }
            "End" => {
                self.selected = self.items.len().saturating_sub(1);
                self.ensure_visible();
                true
            }
            "PageUp" => {
                self.selected = self.selected.saturating_sub(vis);
                self.ensure_visible();
                true
            }
            "PageDown" => {
                self.selected = (self.selected.saturating_add(vis))
                    .min(self.items.len().saturating_sub(1));
                self.ensure_visible();
                true
            }
            "Enter" => true,
            _ => false,
        }
    }

    pub fn ensure_visible(&mut self) {
        let vis = self.visible.max(1);
        if self.items.is_empty() {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        self.selected = self.selected.min(self.items.len() - 1);
        self.offset = self.offset.min(self.selected);
        if self.selected >= self.offset.saturating_add(vis) {
            self.offset = self.selected + 1 - vis;
        }
    }

    pub fn render(&self, rect: Rect) -> Vec<SurfaceOp> {
        let mut ops = Vec::new();
        let style = Style::default();
        let vis = self.visible.max(1);
        for (row, item) in self
            .items
            .iter()
            .skip(self.offset)
            .take(vis)
            .enumerate()
        {
            let idx = self.offset + row;
            let prefix = if idx == self.selected { "> " } else { "  " };
            ops.push(SurfaceOp::Text {
                x: rect.x,
                y: rect.y.saturating_add(row as u16),
                text: format!("{prefix}{item}"),
                style: style.clone(),
            });
        }
        ops
    }
}

#[derive(Clone, Debug, Default)]
pub struct TextInput {
    pub text: String,
    pub cursor: usize,
}

impl TextInput {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    pub fn handle(&mut self, event: &InputEvent) -> bool {
        let char_len = self.text.chars().count();
        self.cursor = self.cursor.min(char_len);
        match event {
            InputEvent::Paste { text } => {
                let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
                if filtered.is_empty() {
                    return true;
                }
                let at = self.cursor.min(char_len);
                let byte_idx = self
                    .text
                    .char_indices()
                    .nth(at)
                    .map(|(i, _)| i)
                    .unwrap_or(self.text.len());
                let added = filtered.chars().count();
                self.text.insert_str(byte_idx, &filtered);
                self.cursor = at + added;
                true
            }
            InputEvent::Key { code, char, kind, .. } => {
                if !kind.is_empty() && kind != "Press" && kind != "Repeat" {
                    return false;
                }
                match code.as_str() {
                    "Char" => {
                        if let Some(c) = char {
                            if !c.is_control() {
                                let at = self.cursor.min(char_len);
                                let byte_idx = self
                                    .text
                                    .char_indices()
                                    .nth(at)
                                    .map(|(i, _)| i)
                                    .unwrap_or(self.text.len());
                                self.text.insert(byte_idx, *c);
                                self.cursor = at + 1;
                            }
                        }
                        true
                    }
                    "Backspace" => {
                        if self.cursor > 0 {
                            let at = self.cursor - 1;
                            if let Some((start, ch)) = self.text.char_indices().nth(at) {
                                let end = start + ch.len_utf8();
                                self.text.replace_range(start..end, "");
                                self.cursor = at;
                            }
                        }
                        true
                    }
                    "Delete" => {
                        if let Some((start, ch)) = self.text.char_indices().nth(self.cursor) {
                            let end = start + ch.len_utf8();
                            self.text.replace_range(start..end, "");
                        }
                        true
                    }
                    "Left" => {
                        self.cursor = self.cursor.saturating_sub(1);
                        true
                    }
                    "Right" => {
                        self.cursor = (self.cursor + 1).min(self.text.chars().count());
                        true
                    }
                    "Home" | "HomeKey" => {
                        self.cursor = 0;
                        true
                    }
                    "End" => {
                        self.cursor = self.text.chars().count();
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub fn render(&self, rect: Rect) -> Vec<SurfaceOp> {
        vec![SurfaceOp::Text {
            x: rect.x,
            y: rect.y,
            text: self.text.clone(),
            style: Style::default(),
        }]
    }
}

#[derive(Clone, Debug)]
pub struct Button {
    pub label: String,
    pub disabled: bool,
}

impl Button {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            disabled: false,
        }
    }

    pub fn activated(&self, event: &InputEvent) -> bool {
        !self.disabled
            && matches!(
                event,
                InputEvent::Key { code, char, kind, .. }
                    if (kind.is_empty() || kind == "Press")
                        && (code == "Enter"
                            || code == "Space"
                            || (code == "Char" && matches!(char, Some(' ') | Some('\t'))))
            )
    }

    pub fn render(&self, rect: Rect, focused: bool) -> Vec<SurfaceOp> {
        vec![
            SurfaceOp::Box {
                rect,
                style: Style::default(),
            },
            SurfaceOp::Text {
                x: rect.x.saturating_add(1),
                y: rect.y,
                text: if focused {
                    format!("[{}]", self.label)
                } else {
                    self.label.clone()
                },
                style: Style::default(),
            },
        ]
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tabs {
    pub titles: Vec<String>,
    pub selected: usize,
}

impl Tabs {
    pub fn new(titles: Vec<String>) -> Self {
        Self {
            titles,
            selected: 0,
        }
    }

    pub fn handle(&mut self, event: &InputEvent) -> bool {
        let InputEvent::Key { code, .. } = event else {
            return false;
        };
        match code.as_str() {
            "Left" => {
                self.selected = self.selected.saturating_sub(1);
                true
            }
            "Right" => {
                if self.selected + 1 < self.titles.len() {
                    self.selected += 1;
                }
                true
            }
            _ => false,
        }
    }

    pub fn render(&self, rect: Rect) -> Vec<SurfaceOp> {
        let mut x = rect.x;
        let mut ops = Vec::new();
        let selected = self.selected.min(self.titles.len().saturating_sub(1));
        for (i, t) in self.titles.iter().enumerate() {
            let label = if i == selected {
                format!("[{t}]")
            } else {
                format!(" {t} ")
            };
            let w = unicode_width::UnicodeWidthStr::width(label.as_str()) as u16;
            ops.push(SurfaceOp::Text {
                x,
                y: rect.y,
                text: label,
                style: Style::default(),
            });
            x = x.saturating_add(w);
        }
        ops
    }
}

#[derive(Clone, Debug)]
pub struct PagedLog {
    pub lines: Vec<String>,
    pub offset: usize,
    pub visible: usize,
}

impl Default for PagedLog {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            offset: 0,
            visible: 1,
        }
    }
}

impl PagedLog {
    pub fn push(&mut self, line: impl Into<String>, follow: bool) {
        self.lines.push(line.into());
        if follow {
            self.offset = self.lines.len().saturating_sub(self.visible.max(1));
        } else {
            self.offset = self.offset.min(self.lines.len().saturating_sub(self.visible.max(1)));
        }
    }

    pub fn handle(&mut self, event: &InputEvent) -> bool {
        let InputEvent::Key { code, .. } = event else {
            return false;
        };
        let vis = self.visible.max(1);
        let max = self.lines.len().saturating_sub(vis);
        self.offset = self.offset.min(max);
        match code.as_str() {
            "Up" => {
                self.offset = self.offset.saturating_sub(1);
                true
            }
            "Down" => {
                self.offset = (self.offset + 1).min(max);
                true
            }
            "PageUp" => {
                self.offset = self.offset.saturating_sub(vis);
                true
            }
            "PageDown" => {
                self.offset = (self.offset + vis).min(max);
                true
            }
            _ => false,
        }
    }

    pub fn render(&self, rect: Rect) -> Vec<SurfaceOp> {
        let visible = self.visible.max(1);
        let offset = self.offset.min(self.lines.len().saturating_sub(visible));
        self.lines
            .iter()
            .skip(offset)
            .take(visible)
            .enumerate()
            .map(|(row, line)| SurfaceOp::Text {
                x: rect.x,
                y: rect.y.saturating_add(row as u16),
                text: line.clone(),
                style: Style::default(),
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct ScrollArea {
    pub offset: usize,
    pub content_height: usize,
    pub visible: usize,
}

impl Default for ScrollArea {
    fn default() -> Self {
        Self {
            offset: 0,
            content_height: 0,
            visible: 1,
        }
    }
}

impl ScrollArea {
    pub fn new(content_height: usize, visible: usize) -> Self {
        Self {
            offset: 0,
            content_height,
            visible: visible.max(1),
        }
    }

    pub fn handle(&mut self, event: &InputEvent) -> bool {
        let visible = self.visible.max(1);
        let max = self.content_height.saturating_sub(visible);
        self.offset = self.offset.min(max);
        match event {
            InputEvent::Mouse { kind, .. } => {
                match kind.as_str() {
                    "scroll_up" => self.offset = self.offset.saturating_sub(1),
                    "scroll_down" => self.offset = (self.offset + 1).min(max),
                    _ => return false,
                }
                true
            }
            InputEvent::Key { code, .. } => {
                match code.as_str() {
                    "PageUp" => self.offset = self.offset.saturating_sub(visible),
                    "PageDown" => self.offset = (self.offset.saturating_add(visible)).min(max),
                    _ => return false,
                }
                true
            }
            _ => false,
        }
    }

    pub fn render(&self, rect: Rect, lines: &[String]) -> Vec<SurfaceOp> {
        let visible = self.visible.max(1);
        let offset = self.offset.min(lines.len().saturating_sub(visible));
        lines
            .iter()
            .skip(offset)
            .take(visible)
            .enumerate()
            .map(|(row, line)| SurfaceOp::Text {
                x: rect.x,
                y: rect.y.saturating_add(row as u16),
                text: line.clone(),
                style: Style::default(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: &str, ch: Option<char>) -> InputEvent {
        InputEvent::Key {
            code: code.into(),
            char: ch,
            modifiers: vec![],
            kind: "Press".into(),
        }
    }

    #[test]
    fn list_selection_scrolls_and_renders() {
        let mut l = ListWidget::new(vec!["a".into(), "b".into(), "c".into(), "d".into()], 2);
        assert!(l.handle(&key("Down", None)));
        assert!(l.handle(&key("Down", None)));
        assert_eq!(l.selected, 2);
        assert_eq!(l.offset, 1);
        let ops = l.render(Rect::new(0, 0, 10, 2));
        assert_eq!(ops.len(), 2);
        assert!(matches!(&ops[1], SurfaceOp::Text { text, .. } if text.starts_with("> c")));
        l.handle(&key("End", None));
        assert_eq!(l.selected, 3);
        assert_eq!(l.offset, 2);
    }

    #[test]
    fn text_input_edits_and_pastes() {
        let mut t = TextInput::new("ab");
        assert!(t.handle(&key("Char", Some('c'))));
        assert_eq!(t.text, "abc");
        assert!(t.handle(&key("Left", None)));
        assert!(t.handle(&key("Backspace", None)));
        assert_eq!(t.text, "ac");
        assert!(t.handle(&InputEvent::Paste { text: "XY".into() }));
        assert_eq!(t.text, "aXYc");
    }

    #[test]
    fn button_tabs_log_and_scroll() {
        let b = Button::new("Save");
        assert!(b.activated(&key("Enter", None)));
        let mut tabs = Tabs::new(vec!["One".into(), "Two".into()]);
        assert!(tabs.handle(&key("Right", None)));
        assert_eq!(tabs.selected, 1);
        assert_eq!(tabs.render(Rect::new(0, 0, 10, 1)).len(), 2);
        let mut log = PagedLog { lines: vec![], offset: 0, visible: 2 };
        for i in 0..5 {
            log.push(format!("line {i}"), true);
        }
        assert_eq!(log.offset, 3);
        log.handle(&key("Up", None));
        assert_eq!(log.offset, 2);
        assert_eq!(log.render(Rect::new(0, 0, 10, 2)).len(), 2);
        let mut s = ScrollArea::new(10, 3);
        assert!(s.handle(&InputEvent::Mouse {
            kind: "scroll_down".into(),
            x: 0,
            y: 0,
            button: None,
            modifiers: vec![],
        }));
        assert_eq!(s.offset, 1);
    }
}
