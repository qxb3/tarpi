//! Screenshot export for the live harness.
//!
//! The pty is driven as a small dark terminal: we answer the app's OSC
//! colour queries with the same palette the renderer uses, capture the full
//! styled screen grid, and turn it into a terminal-looking SVG (and PNG when
//! `rsvg-convert` is available).

use crate::screen::{CellStyle, Screen, Snapshot, TermColor};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

pub type Rgb = (u8, u8, u8);

/// Default terminal foreground/background used for the harness terminal.
pub const FG: Rgb = (0xd9, 0xe0, 0xea);
pub const BG: Rgb = (0x0f, 0x14, 0x19);

/// A calm dark terminal palette: readable contrast, consistent with the
/// app's cyan/white badges and its prose colours derived from the terminal.
pub const PALETTE: [Rgb; 16] = [
    (0x1c, 0x23, 0x2c), // black
    (0xf0, 0x71, 0x78), // red
    (0x9e, 0xce, 0x6a), // green
    (0xe6, 0xc0, 0x7b), // yellow
    (0x7a, 0xa2, 0xf7), // blue
    (0xc7, 0x92, 0xea), // magenta
    (0x5c, 0xcf, 0xe6), // cyan
    (0xd9, 0xe0, 0xea), // white
    (0x5c, 0x67, 0x73), // bright black
    (0xff, 0x8b, 0x92), // bright red
    (0xb5, 0xe8, 0x90), // bright green
    (0xff, 0xd5, 0x80), // bright yellow
    (0x91, 0xb4, 0xff), // bright blue
    (0xd9, 0xa5, 0xf5), // bright magenta
    (0x7f, 0xdb, 0xef), // bright cyan
    (0xff, 0xff, 0xff), // bright white
];

/// Everything tarpi asks the terminal about its colours (`OSC 10`, `OSC 11`,
/// `OSC 4;1..6`). A scenario can choose a light or dark scheme per session.
#[derive(Clone, Copy)]
pub struct TerminalPalette {
    pub fg: Rgb,
    pub bg: Rgb,
    pub palette: [Rgb; 16],
}

pub const DARK: TerminalPalette = TerminalPalette {
    fg: FG,
    bg: BG,
    palette: PALETTE,
};

pub const LIGHT: TerminalPalette = TerminalPalette {
    fg: (0x1f, 0x23, 0x28),
    bg: (0xf5, 0xf7, 0xf9),
    palette: [
        (0x1f, 0x23, 0x28), // black
        (0xcf, 0x22, 0x2e), // red
        (0x2e, 0x7d, 0x32), // green
        (0x9a, 0x67, 0x00), // yellow
        (0x1f, 0x5f, 0xd0), // blue
        (0x8b, 0x3f, 0xc4), // magenta
        (0x00, 0x7c, 0x91), // cyan
        (0x6c, 0x75, 0x7d), // white
        (0x5c, 0x67, 0x73), // bright black
        (0xd7, 0x3a, 0x45), // bright red
        (0x3f, 0x91, 0x46), // bright green
        (0xb5, 0x78, 0x00), // bright yellow
        (0x31, 0x70, 0xe0), // bright blue
        (0xa3, 0x52, 0xd9), // bright magenta
        (0x0a, 0x91, 0xa8), // bright cyan
        (0x9a, 0xa0, 0xa6), // bright white
    ],
};

const CELL_W: f32 = 9.0;
const CELL_H: f32 = 21.0;
const FONT_SIZE: f32 = 14.5;
const TITLE_H: f32 = 26.0;
const PAD_X: f32 = 16.0;
const PAD_TOP: f32 = 13.0;
const PAD_BOTTOM: f32 = 14.0;
const MARGIN: f32 = 12.0;
const RADIUS: f32 = 10.0;

fn x16(v: u8) -> String {
    format!("{:02x}", v)
}

fn osc_color(index: &str, c: Rgb) -> String {
    format!(
        "\x1b]{};rgb:{}/{}/{}\x1b\\",
        index,
        x16(c.0),
        x16(c.1),
        x16(c.2)
    )
}

/// Answers the colour/device queries tarpi sends to its terminal. Without
/// these, the app has to fall back after 300 ms and may guess wrong.
#[cfg(test)]
pub fn terminal_replies(data: &str) -> String {
    terminal_replies_for(data, &DARK)
}

pub fn terminal_replies_for(data: &str, scheme: &TerminalPalette) -> String {
    let mut out = String::new();
    if data.contains("\x1b]10;?") {
        out.push_str(&osc_color("10", scheme.fg));
    }
    if data.contains("\x1b]11;?") {
        out.push_str(&osc_color("11", scheme.bg));
    }
    for (n, c) in (1..=6).zip(scheme.palette.iter().skip(1)) {
        let query = format!("\x1b]4;{};?", n);
        if data.contains(&query) {
            out.push_str(&osc_color(&format!("4;{}", n), *c));
        }
    }
    if data.contains("\x1b[c") || data.contains("\x1b[0c") {
        out.push_str("\x1b[?62;22c");
    }
    out
}

fn indexed_rgb(i: u8) -> Rgb {
    match i {
        0..=15 => PALETTE[i as usize],
        16..=231 => {
            let n = i as u16 - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let level = |v: u16| -> u8 {
                if v == 0 {
                    0
                } else {
                    (55 + 40 * v) as u8
                }
            };
            (level(r), level(g), level(b))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
    }
}

pub fn resolve(c: Option<TermColor>, default: Rgb) -> Rgb {
    match c {
        None => default,
        Some(TermColor::Indexed(i)) => indexed_rgb(i),
        Some(TermColor::Rgb(r, g, b)) => (r, g, b),
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn resolved_colors(style: &CellStyle) -> (Rgb, Rgb) {
    let mut fg = resolve(style.fg, FG);
    let mut bg = resolve(style.bg, BG);
    if style.reverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if style.dim {
        fg = mix(fg, bg, 0.38);
    }
    (fg, bg)
}

pub fn render_svg(title: &str, snap: &Snapshot) -> String {
    let screen_w = snap.cols as f32 * CELL_W;
    let screen_h = snap.rows as f32 * CELL_H;
    let win_w = screen_w + PAD_X * 2.0;
    let win_h = TITLE_H + PAD_TOP + screen_h + PAD_BOTTOM;
    let canvas_w = win_w + MARGIN * 2.0;
    let canvas_h = win_h + MARGIN * 2.0;
    let content_x = MARGIN + PAD_X;
    let content_y = MARGIN + TITLE_H + PAD_TOP;
    let baseline = FONT_SIZE * 1.04;

    let mut s = String::new();
    let _ = writeln!(
        s,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{canvas_w}" height="{canvas_h}" viewBox="0 0 {canvas_w} {canvas_h}">"#
    );
    let _ = writeln!(
        s,
        r#"<defs><clipPath id="win"><rect x="{MARGIN}" y="{MARGIN}" width="{win_w}" height="{win_h}" rx="{RADIUS}"/></clipPath></defs>"#
    );
    let _ = writeln!(
        s,
        r##"<rect width="{canvas_w}" height="{canvas_h}" fill="#070b10"/>"##
    );
    let _ = writeln!(
        s,
        r##"<g clip-path="url(#win)"><rect x="{MARGIN}" y="{MARGIN}" width="{win_w}" height="{win_h}" fill="{}"/>"##,
        hex(BG)
    );
    let _ = writeln!(
        s,
        r##"<rect x="{MARGIN}" y="{MARGIN}" width="{win_w}" height="{TITLE_H}" fill="#151b23"/>"##
    );
    // Subtle separator between title bar and terminal body.
    let sep_y = MARGIN + TITLE_H;
    let _ = writeln!(
        s,
        r##"<line x1="{MARGIN}" y1="{sep_y}" x2="{}" y2="{sep_y}" stroke="#232d3a" stroke-width="1"/>"##,
        MARGIN + win_w
    );
    // Traffic lights.
    for (i, color) in ["#f07178", "#e6c07b", "#9ece6a"].iter().enumerate() {
        let cx = MARGIN + 17.0 + i as f32 * 15.0;
        let cy = MARGIN + TITLE_H / 2.0;
        let _ = writeln!(
            s,
            r##"<circle cx="{cx}" cy="{cy}" r="4.2" fill="{color}" opacity="0.9"/>"##
        );
    }
    let _ = writeln!(
        s,
        r##"<text x="{}" y="{}" font-family="'JetBrains Mono','Noto Sans Mono','Adwaita Mono','Noto Sans Symbols 2','Noto Sans Symbols','Noto Sans',monospace" font-size="12" fill="#8b97aa" text-anchor="middle">{}</text>"##,
        MARGIN + win_w / 2.0,
        MARGIN + TITLE_H / 2.0 + 4.0,
        xml_escape(title)
    );

    // Cell backgrounds. Draw contiguous runs of the same non-default colour.
    for (row, cells) in snap.cells.iter().enumerate() {
        let y = content_y + row as f32 * CELL_H;
        let mut col = 0usize;
        while col < cells.len() {
            let (_, bg) = resolved_colors(&cells[col].style);
            if bg == BG {
                col += 1;
                continue;
            }
            let start = col;
            while col < cells.len() && resolved_colors(&cells[col].style).1 == bg {
                col += 1;
            }
            let x = content_x + start as f32 * CELL_W;
            let w = (col - start) as f32 * CELL_W;
            let _ = writeln!(
                s,
                r##"<rect x="{x}" y="{y}" width="{w}" height="{CELL_H}" fill="{}"/>"##,
                hex(bg)
            );
        }
    }

    // Text, one positioned cell at a time so wide/fallback glyphs cannot
    // shift the rest of the row.
    let _ = writeln!(
        s,
        r##"<g font-family="'JetBrains Mono','Noto Sans Mono','Adwaita Mono','Noto Sans Symbols 2','Noto Sans Symbols','Noto Sans',monospace" font-size="{FONT_SIZE}" xml:space="preserve">"##
    );
    for (row, cells) in snap.cells.iter().enumerate() {
        let y = content_y + row as f32 * CELL_H + baseline;
        for (col, cell) in cells.iter().enumerate() {
            if cell.text.trim().is_empty() {
                continue;
            }
            let (fg, _) = resolved_colors(&cell.style);
            let x = content_x + col as f32 * CELL_W;
            let mut attrs = String::new();
            if cell.style.bold {
                attrs.push_str(r#" font-weight="700""#);
            }
            if cell.style.italic {
                attrs.push_str(r#" font-style="italic""#);
            }
            let mut deco = Vec::new();
            if cell.style.underline {
                deco.push("underline");
            }
            if cell.style.strike {
                deco.push("line-through");
            }
            if !deco.is_empty() {
                let _ = write!(attrs, r#" text-decoration="{}""#, deco.join(" "));
            }
            let _ = writeln!(
                s,
                r##"<text x="{x}" y="{y}" fill="{}"{attrs}>{}</text>"##,
                hex(fg),
                xml_escape(&cell.text)
            );
        }
    }
    let _ = writeln!(s, "</g>");
    let _ = writeln!(
        s,
        r##"<rect x="{MARGIN}" y="{MARGIN}" width="{win_w}" height="{win_h}" rx="{RADIUS}" fill="none" stroke="#2a3441" stroke-width="1"/>"##
    );
    let _ = writeln!(s, "</g>");
    let _ = writeln!(s, "</svg>");
    s
}

struct Entry {
    scenario: String,
    name: String,
    stem: String,
    cols: usize,
    rows: usize,
    png: bool,
}

struct Config {
    dir: PathBuf,
    entries: Mutex<Vec<Entry>>,
}

static CONFIG: OnceLock<Option<Config>> = OnceLock::new();

pub fn configure(dir: Option<PathBuf>) {
    let Some(dir) = dir else {
        let _ = CONFIG.set(None);
        return;
    };
    let _ = fs::create_dir_all(&dir);
    let _ = CONFIG.set(Some(Config {
        dir,
        entries: Mutex::new(Vec::new()),
    }));
}

fn config() -> Option<&'static Config> {
    CONFIG.get().and_then(|c| c.as_ref())
}

pub fn enabled() -> bool {
    config().is_some()
}

fn sanitize(s: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "screen".to_string()
    } else {
        out
    }
}

fn convert_png(svg: &Path, png: &Path) -> bool {
    let ok = Command::new("rsvg-convert")
        .arg("-o")
        .arg(png)
        .arg(svg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ok && png.exists()
}

pub fn capture(scenario: &str, name: &str, snap: &Snapshot) {
    let Some(cfg) = config() else { return };
    let scenario_s = sanitize(scenario);
    let name_s = sanitize(name);
    let stem = format!("{scenario_s}__{name_s}");
    let svg_path = cfg.dir.join(format!("{stem}.svg"));
    let png_path = cfg.dir.join(format!("{stem}.png"));
    let title = format!("tarpi — {name_s} — {}×{}", snap.cols, snap.rows);
    let svg = render_svg(&title, snap);
    if let Err(e) = fs::write(&svg_path, svg) {
        let _g = crate::ctx::PRINT_LOCK.lock().unwrap();
        println!("  [shot error] {stem}: {e}");
        return;
    }
    let png = convert_png(&svg_path, &png_path);
    let mut entries = cfg.entries.lock().unwrap();
    if let Some(existing) = entries.iter_mut().find(|e| e.stem == stem) {
        existing.cols = snap.cols;
        existing.rows = snap.rows;
        existing.png = png;
    } else {
        entries.push(Entry {
            scenario: scenario.to_string(),
            name: name.to_string(),
            stem,
            cols: snap.cols,
            rows: snap.rows,
            png,
        });
    }
    drop(entries);
    {
        let _g = crate::ctx::PRINT_LOCK.lock().unwrap();
        println!(
            "  [shot] {} ({}×{}){}",
            name,
            snap.cols,
            snap.rows,
            if png { "" } else { " [svg only]" }
        );
    }
}

/// Screenshot a non-interactive CLI output (help, lists) as a terminal.
pub fn capture_text(name: &str, text: &str) {
    if !enabled() {
        return;
    }
    let body = text.trim_end_matches(['\r', '\n']);
    let raw: Vec<&str> = if body.is_empty() {
        vec![""]
    } else {
        body.lines().collect()
    };
    // A terminal wraps CLI output at its width; keep the screenshots tidy.
    const WRAP_COLS: usize = 100;
    let mut lines: Vec<String> = Vec::new();
    for line in raw {
        if line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let end = (start + WRAP_COLS).min(chars.len());
            lines.push(chars[start..end].iter().collect());
            start = end;
        }
    }
    let cols = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(20);
    let rows = lines.len().max(1);
    let mut scr = Screen::new(cols, rows);
    let mut data = String::new();
    for (i, line) in lines.iter().enumerate() {
        let _ = write!(data, "\x1b[{};1H{}", i + 1, line);
    }
    scr.feed(&data);
    capture(&crate::ctx::current_name(), name, &scr.snapshot());
}

pub fn count() -> usize {
    config()
        .map(|c| c.entries.lock().unwrap().len())
        .unwrap_or(0)
}

pub fn write_index() -> Option<PathBuf> {
    let cfg = config()?;
    let mut entries = cfg.entries.lock().unwrap();
    entries.sort_by(|a, b| {
        a.scenario
            .cmp(&b.scenario)
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut md = String::new();
    md.push_str("# UI screenshots\n\n");
    md.push_str("Generated by `live-harness --screenshots <dir>`.\n\n");
    let mut current = String::new();
    for e in entries.iter() {
        if e.scenario != current {
            current = e.scenario.clone();
            let _ = writeln!(md, "\n## {}\n", current);
        }
        let ext = if e.png { "png" } else { "svg" };
        let _ = writeln!(
            md,
            "- [{}]({}.{}), {}×{}",
            e.name, e.stem, ext, e.cols, e.rows
        );
    }
    let path = cfg.dir.join("INDEX.md");
    let _ = fs::write(&path, md);
    Some(path)
}

pub fn dir() -> Option<PathBuf> {
    config().map(|c| c.dir.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Screen;

    #[test]
    fn terminal_replies_answer_the_palette_queries() {
        let r = terminal_replies(
            "\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]4;1;?\x1b\\\x1b]4;6;?\x1b\\\x1b[c",
        );
        assert!(r.contains("\x1b]10;rgb:d9/e0/ea\x1b\\"));
        assert!(r.contains("\x1b]11;rgb:0f/14/19\x1b\\"));
        assert!(r.contains("\x1b]4;1;rgb:f0/71/78\x1b\\"));
        assert!(r.contains("\x1b]4;6;rgb:5c/cf/e6\x1b\\"));
        assert!(r.contains("\x1b[?62;22c"));
    }

    #[test]
    fn renders_styles_uses_truecolor_and_reverse() {
        let mut scr = Screen::new(12, 2);
        scr.feed("\x1b[1;4;38;2;255;0;0;48;5;4mhi\x1b[0;7mrev\x1b[0m");
        let svg = render_svg("test", &scr.snapshot());
        assert!(svg.contains("#ff0000"));
        assert!(svg.contains(r##"font-weight="700""##));
        assert!(svg.contains(r##"text-decoration="underline""##));
        assert!(svg.contains(">r<"));
        // Reversed cells swap the default colors (bright fg background, dark text).
        assert!(svg.contains(r##"fill="#0f1419""##));
        assert!(svg.contains(r##"fill="#d9e0ea""##));
    }
}
