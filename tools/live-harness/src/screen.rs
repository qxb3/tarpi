//! Terminal screen emulator: the text grid of what the app drew on the
//! pty (colours are irrelevant to the live scenarios and are parsed
//! only to be skipped). Ported from `tools/harness.py`'s `Screen`.

use unicode_width::UnicodeWidthChar;

pub struct Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<(String, String)>>,
    x: usize,
    y: usize,
    pending_wrap: bool,
    esc: String,
    pen_fg: String,
    pen_bg: String,
    pen_underline: bool,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            grid: vec![vec![(" ".to_string(), String::new()); cols]; rows],
            x: 0,
            y: 0,
            pending_wrap: false,
            esc: String::new(),
            pen_fg: String::new(),
            pen_bg: String::new(),
            pen_underline: false,
        }
    }

    pub fn text(&self) -> String {
        self.grid
            .iter()
            .map(|row| {
                row.iter()
                    .map(|(c, _)| c.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn pen_sig(&self) -> String {
        format!("{}|{}|{}", self.pen_fg, self.pen_bg, self.pen_underline as u8)
    }

    /// Non-blank cells as (text, style-signature), for style assertions
    /// (the spellcheck scenario).
    pub fn styled_cells(&self) -> Vec<(String, String)> {
        self.grid
            .iter()
            .flatten()
            .filter(|(c, _)| !c.trim().is_empty())
            .cloned()
            .collect()
    }

    fn blank_row(&self) -> Vec<(String, String)> {
        vec![(" ".to_string(), String::new()); self.cols]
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
                let (txt, sig) = self.grid[self.y][px].clone();
                self.grid[self.y][px] = (format!("{txt}{ch}"), sig);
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
        let sig = self.pen_sig();
        self.grid[self.y][self.x] = (ch.to_string(), sig.clone());
        for k in 1..w {
            if self.x + k < self.cols {
                self.grid[self.y][self.x + k] = (String::new(), sig.clone());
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
            self.grid[y][x] = (" ".to_string(), String::new());
        }
    }

    fn csi(&mut self, body: &str, final_ch: char) {
        let body = body.trim_start_matches(['?', '>', '<', '=']);
        let params: Vec<i64> = if body.is_empty() {
            Vec::new()
        } else {
            body.split(';')
                .map(|p| p.parse::<i64>().unwrap_or(0))
                .collect()
        };
        let p = params.first().copied().unwrap_or(0);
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
        let mut i = 0;
        while i < params.len() {
            let p = params[i];
            match p {
                0 => {
                    self.pen_fg.clear();
                    self.pen_bg.clear();
                    self.pen_underline = false;
                }
                4 => self.pen_underline = true,
                24 => self.pen_underline = false,
                30..=37 | 90..=97 => self.pen_fg = p.to_string(),
                39 => self.pen_fg.clear(),
                40..=47 | 100..=107 => self.pen_bg = p.to_string(),
                49 => self.pen_bg.clear(),
                38 | 48 => {
                    let is_fg = p == 38;
                    let target = if is_fg { &mut self.pen_fg } else { &mut self.pen_bg };
                    if i + 2 < params.len() && params[i + 1] == 5 {
                        *target = format!("{};5;{}", p, params[i + 2]);
                        i += 2;
                    } else if i + 4 < params.len() && params[i + 1] == 2 {
                        *target = format!(
                            "{};2;{};{};{}",
                            p, params[i + 2], params[i + 3], params[i + 4]
                        );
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
