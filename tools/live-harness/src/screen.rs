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
    x: usize,
    y: usize,
    pending_wrap: bool,
    esc: String,
    pen: CellStyle,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            grid: vec![vec![Cell::default(); cols]; rows],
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
        for x in x0.max(0)..x1.min(self.cols) {
            self.grid[y][x] = Cell::default();
        }
    }

    fn csi(&mut self, body: &str, final_ch: char) {
        let private = body.starts_with('?');
        let raw_body = body.trim_start_matches(['>', '<', '=']);
        let body = raw_body.trim_start_matches('?');
        let params: Vec<i64> = if body.is_empty() {
            Vec::new()
        } else {
            body.split(';')
                .map(|p| p.parse::<i64>().unwrap_or(0))
                .collect()
        };
        let p = params.first().copied().unwrap_or(0);
        if private && matches!(p, 47 | 1047 | 1049) && matches!(final_ch, 'h' | 'l') {
            // Alternate-screen switches start (or leave) a fresh screen.
            self.grid = vec![self.blank_row(); self.rows];
            self.x = 0;
            self.y = 0;
            self.pending_wrap = false;
            return;
        }
        match final_ch {
            'H' | 'f' => {
                self.y = (p.max(1) - 1).clamp(0, self.rows.saturating_sub(1) as i64) as usize;
                let cx = params.get(1).copied().unwrap_or(1);
                self.x = (cx.max(1) - 1).clamp(0, self.cols.saturating_sub(1) as i64) as usize;
                self.pending_wrap = false;
            }
            'A' => self.y = self.y.saturating_sub(p.max(1) as usize),
            'B' => {
                self.y = (self.y + p.max(1) as usize).min(self.rows - 1);
            }
            'C' => {
                self.x = (self.x + p.max(1) as usize).min(self.cols - 1);
            }
            'D' => self.x = self.x.saturating_sub(p.max(1) as usize),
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
            'm' => self.parse_sgr(&params),
            _ => {}
        }
    }

    fn parse_sgr(&mut self, params: &[i64]) {
        if params.is_empty() {
            self.pen = CellStyle::default();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            let p = params[i];
            match p {
                0 => self.pen = CellStyle::default(),
                1 => self.pen.bold = true,
                2 => self.pen.dim = true,
                3 => self.pen.italic = true,
                4 => self.pen.underline = true,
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
                38 | 48 => {
                    let is_fg = p == 38;
                    if i + 2 < params.len() && params[i + 1] == 5 {
                        let color = TermColor::Indexed((params[i + 2] & 0xff) as u8);
                        if is_fg {
                            self.pen.fg = Some(color);
                        } else {
                            self.pen.bg = Some(color);
                        }
                        i += 2;
                    } else if i + 4 < params.len() && params[i + 1] == 2 {
                        let color = TermColor::Rgb(
                            params[i + 2].clamp(0, 255) as u8,
                            params[i + 3].clamp(0, 255) as u8,
                            params[i + 4].clamp(0, 255) as u8,
                        );
                        if is_fg {
                            self.pen.fg = Some(color);
                        } else {
                            self.pen.bg = Some(color);
                        }
                        i += 4;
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
        if s.starts_with("\x1b]") {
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
        // ESC ( B, ESC =, ESC 7 and the like: two characters and done.
        self.esc.clear();
    }

    pub fn feed(&mut self, data: &str) {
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
}
