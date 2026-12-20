//! Terminal screen emulator: the text grid and SGR styles of what the app
//! drew on the pty. The live scenarios only need the text, while the
//! screenshot exporter uses the complete cell styles.

use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermColor {
    /// ANSI palette entry 0..15, or 0..255 for `38;5;n`.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: Option<TermColor>,
    pub bg: Option<TermColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    pub strike: bool,
}

impl CellStyle {
    fn signature(&self) -> String {
        format!(
            "{:?}|{:?}|{}{}{}{}{}{}",
            self.fg,
            self.bg,
            if self.bold { "b" } else { "" },
            if self.dim { "d" } else { "" },
            if self.italic { "i" } else { "" },
            if self.underline { "u" } else { "" },
            if self.reverse { "r" } else { "" },
            if self.strike { "s" } else { "" },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub style: CellStyle,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            text: " ".to_string(),
            style: CellStyle::default(),
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Vec<Cell>>,
}

pub struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<Cell>>,
    /// Main screen saved while the alternate screen is active.
    saved_main: Option<SavedScreen>,
    x: usize,
    y: usize,
    pending_wrap: bool,
    esc: String,
    pen: CellStyle,
}

struct SavedScreen {
    grid: Vec<Vec<Cell>>,
    x: usize,
    y: usize,
    pending_wrap: bool,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            grid: vec![vec![Cell::default(); cols]; rows],
            saved_main: None,
            x: 0,
            y: 0,
            pending_wrap: false,
            esc: String::new(),
            pen: CellStyle::default(),
        }
    }

    pub fn text(&self) -> String {
        self.grid
            .iter()
            .map(|row| {
                row.iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Non-blank cells as (text, style-signature), for style assertions
    /// (the spellcheck scenario).
    pub fn styled_cells(&self) -> Vec<(String, String)> {
        self.grid
            .iter()
            .flatten()
            .filter(|c| !c.text.trim().is_empty())
            .map(|c| (c.text.clone(), c.style.signature()))
            .collect()
    }

    /// Every row's cells as (text, style-signature) so a scenario can assert
    /// styles on one specific line (the composer, not the chat above).
    pub fn styled_rows(&self) -> Vec<Vec<(String, String)>> {
        self.grid
            .iter()
            .map(|row| {
                row.iter()
                    .map(|c| (c.text.clone(), c.style.signature()))
                    .collect()
            })
            .collect()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            cols: self.cols,
            rows: self.rows,
            cells: self.grid.clone(),
        }
    }

    fn blank_row(&self) -> Vec<Cell> {
        vec![Cell::default(); self.cols]
    }

    fn scroll(&mut self) {
        self.grid.remove(0);
        self.grid.push(self.blank_row());
    }

    fn newline(&mut self) {
        self.y += 1;
        if self.y >= self.rows {
            self.scroll();
            self.y = self.rows - 1;
        }
    }

    fn put(&mut self, ch: char) {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            // Combining character: append to the previous cell.
            if self.x > 0 {
                let px = self.x - 1;
                self.grid[self.y][px].text.push(ch);
            }
            return;
        }
        if self.pending_wrap || self.x + w > self.cols {
            self.x = 0;
            self.newline();
            self.pending_wrap = false;
        }
        if self.y >= self.rows {
            self.y = self.rows - 1;
        }
        let style = self.pen.clone();
        self.grid[self.y][self.x] = Cell {
            text: ch.to_string(),
            style: style.clone(),
        };
        for k in 1..w {
            if self.x + k < self.cols {
                self.grid[self.y][self.x + k] = Cell {
                    text: String::new(),
                    style: style.clone(),
                };
            }
        }
        self.x += w;
        if self.x >= self.cols {
            self.x = self.cols - 1;
            self.pending_wrap = true;
        }
    }

    fn erase(&mut self, y: usize, x0: usize, x1: usize) {
        for x in x0..x1.min(self.cols) {
            self.grid[y][x] = Cell::default();
        }
    }

    fn csi(&mut self, body: &str, final_ch: char) {
        let private = body.starts_with('?');
        let raw_body = body.trim_start_matches(['>', '<', '=']);
        let body = raw_body.trim_start_matches('?');
        // SGR allows colon subparameters (`4:3`, `38:2::R:G:B`); keep the
        // full token list for SGR and the first value of each for the rest.
        let tokens: Vec<Vec<i64>> = if body.is_empty() {
            Vec::new()
        } else {
            body.split(';')
                .map(|t| {
                    t.split(':')
                        .map(|p| p.parse::<i64>().unwrap_or(0))
                        .collect()
                })
                .collect()
        };
        let params: Vec<i64> = tokens
            .iter()
            .map(|t| t.first().copied().unwrap_or(0))
            .collect();
        let p = params.first().copied().unwrap_or(0);
        if private && matches!(p, 47 | 1047 | 1049) && matches!(final_ch, 'h' | 'l') {
            if final_ch == 'h' {
                self.enter_alt_screen();
            } else {
                self.leave_alt_screen();
            }
            return;
        }
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        let count = if p == 0 { 1 } else { p.max(1) as usize };
        match final_ch {
            'H' | 'f' => {
                self.y = (p.max(1) - 1).clamp(0, self.rows.saturating_sub(1) as i64) as usize;
                let cx = params.get(1).copied().unwrap_or(1);
                self.x = (cx.max(1) - 1).clamp(0, self.cols.saturating_sub(1) as i64) as usize;
                self.pending_wrap = false;
            }
            'A' => self.y = self.y.saturating_sub(count),
            'B' => {
                self.y = (self.y + count).min(self.rows - 1);
            }
            'C' => {
                self.x = (self.x + count).min(self.cols - 1);
            }
            'D' => self.x = self.x.saturating_sub(count),
            'G' => {
                self.x = (p.max(1) - 1).clamp(0, self.cols.saturating_sub(1) as i64) as usize;
            }
            'd' => {
                self.y = (p.max(1) - 1).clamp(0, self.rows.saturating_sub(1) as i64) as usize;
            }
            'J' => match p {
                2 => self.grid = vec![self.blank_row(); self.rows],
                0 => {
                    let (y, x) = (self.y, self.x);
                    self.erase(y, x, self.cols);
                    for yy in y + 1..self.rows {
                        self.grid[yy] = self.blank_row();
                    }
                }
                1 => {
                    for yy in 0..self.y {
                        self.grid[yy] = self.blank_row();
                    }
                    let (y, x) = (self.y, self.x);
                    self.erase(y, 0, x + 1);
                }
                _ => {}
            },
            'K' => match p {
                0 => {
                    let (y, x) = (self.y, self.x);
                    self.erase(y, x, self.cols);
                }
                1 => {
                    let (y, x) = (self.y, self.x);
                    self.erase(y, 0, x + 1);
                }
                2 => {
                    let y = self.y;
                    self.grid[y] = self.blank_row();
                }
                _ => {}
            },
            'S' => self.scroll_up(count),
            'T' => self.scroll_down(count),
            'L' => self.insert_lines(count),
            'M' => self.delete_lines(count),
            'm' => self.parse_sgr(&tokens),
            _ => {}
        }
    }

    fn enter_alt_screen(&mut self) {
        if self.saved_main.is_none() {
            self.saved_main = Some(SavedScreen {
                grid: self.grid.clone(),
                x: self.x,
                y: self.y,
                pending_wrap: self.pending_wrap,
            });
        }
        self.grid = vec![self.blank_row(); self.rows];
        self.x = 0;
        self.y = 0;
        self.pending_wrap = false;
    }

    fn leave_alt_screen(&mut self) {
        if let Some(saved) = self.saved_main.take() {
            self.grid = saved.grid;
            self.x = saved.x.min(self.cols.saturating_sub(1));
            self.y = saved.y.min(self.rows.saturating_sub(1));
            self.pending_wrap = saved.pending_wrap;
        } else {
            self.grid = vec![self.blank_row(); self.rows];
            self.x = 0;
            self.y = 0;
            self.pending_wrap = false;
        }
    }

    fn scroll_up(&mut self, n: usize) {
        if self.rows == 0 {
            return;
        }
        let n = n.min(self.rows);
        for _ in 0..n {
            self.grid.remove(0);
            self.grid.push(self.blank_row());
        }
    }

    fn scroll_down(&mut self, n: usize) {
        if self.rows == 0 {
            return;
        }
        let n = n.min(self.rows);
        for _ in 0..n {
            self.grid.pop();
            self.grid.insert(0, self.blank_row());
        }
    }

    fn insert_lines(&mut self, n: usize) {
        if self.rows == 0 {
            return;
        }
        let y = self.y.min(self.rows - 1);
        let n = n.min(self.rows - y);
        for _ in 0..n {
            self.grid.pop();
            self.grid.insert(y, self.blank_row());
        }
    }

    fn delete_lines(&mut self, n: usize) {
        if self.rows == 0 {
            return;
        }
        let y = self.y.min(self.rows - 1);
        let n = n.min(self.rows - y);
        for _ in 0..n {
            self.grid.remove(y);
            self.grid.push(self.blank_row());
        }
    }

    fn parse_sgr(&mut self, tokens: &[Vec<i64>]) {
        if tokens.is_empty() {
            self.pen = CellStyle::default();
            return;
        }
        let mut i = 0;
        while i < tokens.len() {
            let token = &tokens[i];
            let Some(&p) = token.first() else {
                i += 1;
                continue;
            };
            match p {
                0 => self.pen = CellStyle::default(),
                1 => self.pen.bold = true,
                2 => self.pen.dim = true,
                3 => self.pen.italic = true,
                4 => {
                    // `4:0` turns underline off; `4:1`..`4:5` (curly,
                    // double, dotted, ...) all count as underlined.
                    self.pen.underline = token.get(1).is_none_or(|v| *v != 0);
                }
                7 => self.pen.reverse = true,
                9 => self.pen.strike = true,
                21 | 22 => {
                    self.pen.bold = false;
                    self.pen.dim = false;
                }
                23 => self.pen.italic = false,
                24 => self.pen.underline = false,
                27 => self.pen.reverse = false,
                29 => self.pen.strike = false,
                30..=37 => self.pen.fg = Some(TermColor::Indexed((p - 30) as u8)),
                39 => self.pen.fg = None,
                40..=47 => self.pen.bg = Some(TermColor::Indexed((p - 40) as u8)),
                49 => self.pen.bg = None,
                90..=97 => self.pen.fg = Some(TermColor::Indexed((p - 90 + 8) as u8)),
                100..=107 => self.pen.bg = Some(TermColor::Indexed((p - 100 + 8) as u8)),
                // 38 fg, 48 bg, 58 underline colour: all carry an
                // extended colour (indexed or RGB) either as colon
                // subparameters or as following `;` parameters. Consume
                // every parameter of the colour so its values never get
                // parsed as SGR codes (the old 58 bug).
                38 | 48 | 58 => {
                    let color = if token.len() > 1 {
                        parse_extended_color(token)
                    } else {
                        let (c, used) = parse_extended_color_tokens(&tokens[i..]);
                        i += used;
                        c
                    };
                    match p {
                        38 => self.pen.fg = color,
                        48 => self.pen.bg = color,
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn feed_esc(&mut self, ch: char) {
        self.esc.push(ch);
        let s = self.esc.clone();
        if s.starts_with("\x1b]") || s.starts_with("\x1bP") || s.starts_with("\x1b_") {
            // OSC (and DCS/APC strings) run until BEL or ST (`ESC \`).
            if ch == '\x07' || s.ends_with("\x1b\\") {
                self.esc.clear();
            }
            return;
        }
        if s.starts_with("\x1b[") {
            if s.len() > 2 && ('\x40'..='\x7e').contains(&ch) {
                let body = s[2..s.len() - 1].to_string();
                self.csi(&body, ch);
                self.esc.clear();
            }
            return;
        }
        // ESC ( B, ESC ) 0, ESC # 8, ESC % G and the like: one intermediate
        // byte (0x20..=0x2f) followed by one final byte. Consume all three
        // so the designator never leaks into the grid.
        if s.len() == 2
            && s.as_bytes()
                .get(1)
                .is_some_and(|b| (0x20..=0x2f).contains(b))
        {
            return;
        }
        if s.len() == 3
            && s.as_bytes()
                .get(1)
                .is_some_and(|b| (0x20..=0x2f).contains(b))
        {
            self.esc.clear();
            return;
        }
        // Two-character escapes like ESC =, ESC >, ESC 7: done.
        self.esc.clear();
    }

    pub fn feed(&mut self, data: &str) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        for ch in data.chars() {
            if !self.esc.is_empty() {
                self.feed_esc(ch);
                continue;
            }
            match ch {
                '\x1b' => self.esc = "\x1b".to_string(),
                '\r' => {
                    self.x = 0;
                    self.pending_wrap = false;
                }
                '\n' => {
                    self.pending_wrap = false;
                    self.newline();
                }
                '\x08' => {
                    self.x = self.x.saturating_sub(1);
                    self.pending_wrap = false;
                }
                '\t' => {
                    self.x = ((self.x / 8 + 1) * 8).min(self.cols - 1);
                }
                c if c < ' ' => {}
                c => self.put(c),
            }
        }
    }
}

fn parse_extended_color(token: &[i64]) -> Option<TermColor> {
    match *token.get(1)? {
        5 => token.get(2).map(|v| TermColor::Indexed((*v & 0xff) as u8)),
        2 if token.len() >= 5 => {
            let n = token.len();
            Some(TermColor::Rgb(
                token[n - 3].clamp(0, 255) as u8,
                token[n - 2].clamp(0, 255) as u8,
                token[n - 1].clamp(0, 255) as u8,
            ))
        }
        _ => None,
    }
}

/// Parse a semicolon-form extended colour starting at `38`/`48`/`58`; returns
/// the colour and how many following parameter tokens were consumed.
fn parse_extended_color_tokens(tokens: &[Vec<i64>]) -> (Option<TermColor>, usize) {
    let mode = tokens.get(1).and_then(|t| t.first()).copied();
    match mode {
        Some(5) if tokens.len() > 2 => {
            let v = tokens[2].first().copied().unwrap_or(0);
            (Some(TermColor::Indexed((v & 0xff) as u8)), 2)
        }
        Some(2) if tokens.len() > 4 => {
            let ch = |n: usize| tokens[n].first().copied().unwrap_or(0).clamp(0, 255) as u8;
            (Some(TermColor::Rgb(ch(2), ch(3), ch(4))), 4)
        }
        _ => (None, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_screen_switch_starts_a_clean_grid() {
        let mut scr = Screen::new(12, 2);
        scr.feed("old chat");
        assert!(scr.text().contains("old chat"));
        scr.feed("\x1b[?1049h");
        assert_eq!(scr.text().trim(), "");
        scr.feed("\x1b[1;1Hnew");
        assert!(scr.text().contains("new"));
    }

    #[test]
    fn alternate_screen_exit_restores_the_main_screen() {
        let mut scr = Screen::new(12, 2);
        scr.feed("old chat");
        scr.feed("\x1b[?1049h");
        scr.feed("\x1b[1;1Halt");
        assert_eq!(scr.text().trim(), "alt");
        scr.feed("\x1b[?1049l");
        assert_eq!(scr.text().trim(), "old chat");
    }

    #[test]
    fn sgr_tracks_truecolor_bold_and_reverse() {
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;38;2;255;0;0;48;5;4mhi\x1b[0;7mrev\x1b[0m");
        let snap = scr.snapshot();
        let h = &snap.cells[0][0];
        assert!(h.style.bold);
        assert_eq!(h.style.fg, Some(TermColor::Rgb(255, 0, 0)));
        assert_eq!(h.style.bg, Some(TermColor::Indexed(4)));
        let r = &snap.cells[0][2];
        assert!(r.style.reverse);
        assert_eq!(r.style.fg, None);
        assert_eq!(r.style.bg, None);
    }

    #[test]
    fn sgr_colon_subparameters_do_not_reset_the_pen() {
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;4:3mhi\x1b[0m");
        let h = &scr.snapshot().cells[0][0];
        assert!(h.style.bold && h.style.underline);

        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;38:2::255:0:0;48:5:4mhi\x1b[0m");
        let h = &scr.snapshot().cells[0][0];
        assert!(h.style.bold);
        assert_eq!(h.style.fg, Some(TermColor::Rgb(255, 0, 0)));
        assert_eq!(h.style.bg, Some(TermColor::Indexed(4)));
    }

    #[test]
    fn sgr_underline_colour_keeps_underline_and_bold() {
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;4m\x1b[58;2;255;0;0mhi\x1b[0m");
        let h = &scr.snapshot().cells[0][0];
        assert!(h.style.bold && h.style.underline && !h.style.dim);
        assert_eq!(h.style.fg, None);
        assert_eq!(h.style.bg, None);

        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;4;58:2::255:0:0mhi\x1b[0m");
        let h = &scr.snapshot().cells[0][0];
        assert!(h.style.bold && h.style.underline);

        // The exact sequence ratatui/crossterm emits for a spell mark.
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[38;2;92;207;230;49m┌\x1b[4m\x1b[58;2;240;113;120m wrld \x1b[24m");
        let cells = scr.snapshot().cells;
        for x in 1..=6 {
            assert!(cells[0][x].style.underline, "cell {x} should be underlined");
        }
        assert!(!cells[0][7].style.underline);
    }

    #[test]
    fn charset_designators_are_consumed_without_printing() {
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b(Bhi\x1b)0\x1b#8\x1b%G!");
        assert_eq!(scr.text().trim_end(), "hi!");
    }

    #[test]
    fn scroll_and_line_edit_sequences_work() {
        let mut scr = Screen::new(8, 3);
        scr.feed("one\r\ntwo\r\nthree");
        scr.feed("\x1b[S");
        assert_eq!(scr.text(), "two\nthree\n");
        scr.feed("\x1b[T");
        assert_eq!(scr.text(), "\ntwo\nthree");
        let mut scr = Screen::new(8, 3);
        scr.feed("one\r\ntwo\r\nthree");
        // Cursor on line 2: insert a blank line pushes "three" off the bottom.
        scr.feed("\x1b[2;1H\x1b[L");
        assert_eq!(scr.text(), "one\n\ntwo");
        scr.feed("\x1b[M");
        assert_eq!(scr.text(), "one\ntwo\n");
    }

    #[test]
    fn zero_size_screen_does_not_panic() {
        let mut scr = Screen::new(0, 0);
        scr.feed("\t\x1b[1;1Hhi\x1b[S\x1b[L");
        assert_eq!(scr.text(), "");
    }
}
