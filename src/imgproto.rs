//! Terminal image protocols: detection and the escape payloads that draw a
//! picture with them.
//!
//! Four rendering paths cover virtually every terminal:
//! - Kitty graphics (kitty, WezTerm, Ghostty, ...) — full resolution, no temp
//!   files, base64 PNG chunks sent straight to the terminal.
//! - iTerm2 inline images (iTerm2, WezTerm) — full resolution OSC 1337.
//! - Sixel (foot, Windows Terminal, mlterm, contour, ...) — full resolution
//!   with a compact adaptive palette and RLE.
//! - Half-block cells — the universal fallback used by the inline renderer.
//!
//! `TARPI_IMAGE=blocks|kitty|iterm|sixel` overrides detection.

use image::{imageops::FilterType, RgbImage};

/// How a picture reaches the screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Proto {
    /// Coloured half-block cells (1 x 2 points per cell): works everywhere,
    /// but is coarse. The inline renderer draws these as styled characters.
    Blocks,
    /// Sixel graphics (foot, Windows Terminal, mlterm, xterm, ...): full resolution.
    Sixel,
    /// Kitty graphics protocol (kitty, WezTerm, Ghostty, ...): full resolution.
    Kitty,
    /// iTerm2 inline images (iTerm2, WezTerm): full resolution.
    Iterm,
}

/// Pick the best way to show a picture in this terminal. `TARPI_IMAGE`
/// (`blocks`, `kitty`, `iterm` or `sixel`) overrides the detection.
pub fn detect() -> Proto {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    match env("TARPI_IMAGE").to_lowercase().as_str() {
        "blocks" | "block" | "off" => return Proto::Blocks,
        "sixel" => return Proto::Sixel,
        "kitty" => return Proto::Kitty,
        "iterm" | "iterm2" => return Proto::Iterm,
        _ => {}
    }
    // Inside tmux / screen the escape codes do not get through.
    if !env("TMUX").is_empty() || env("TERM").starts_with("screen") {
        return Proto::Blocks;
    }
    let prog = env("TERM_PROGRAM");
    if !env("KITTY_WINDOW_ID").is_empty()
        || env("TERM").contains("kitty")
        || prog == "ghostty"
        || prog == "WezTerm"
    {
        Proto::Kitty
    } else if prog == "iTerm.app" {
        Proto::Iterm
    } else if env("TERM").starts_with("foot")
        || env("TERM").contains("mlterm")
        || env("TERM").contains("konsole")
        || !env("WT_SESSION").is_empty()
        || env("TERM_PROGRAM").eq_ignore_ascii_case("vscode")
        || prog.to_lowercase().contains("contour")
    {
        Proto::Sixel
    } else {
        Proto::Blocks
    }
}

/// Pixel size of a terminal cell; 8 x 16 when the terminal does not say.
pub fn cell_px() -> (f32, f32) {
    match crossterm::terminal::window_size() {
        Ok(w) if w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0 => (
            w.width as f32 / w.columns as f32,
            w.height as f32 / w.rows as f32,
        ),
        _ => (8.0, 16.0),
    }
}

/// A stable cache key for the current cell pixel size.
pub fn cell_px_key() -> (u32, u32) {
    let (w, h) = cell_px();
    (w.to_bits(), h.to_bits())
}

/// Escape code that removes every Kitty picture.
pub const KITTY_DELETE: &[u8] = b"\x1b_Ga=d,d=A,q=2\x1b\\";

pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() / 3 * 4 + 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Decode a base64 payload (standard or URL-safe, whitespace ignored).
pub fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len() * 3 / 4);
    let mut pad = 0usize;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        if pad > 0 {
            return None;
        }
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    let mut i = 0;
    while i + 3 < vals.len() {
        let n = (vals[i] as u32) << 18
            | (vals[i + 1] as u32) << 12
            | (vals[i + 2] as u32) << 6
            | vals[i + 3] as u32;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    match vals.len() - i {
        2 => {
            let n = (vals[i] as u32) << 18 | (vals[i + 1] as u32) << 12;
            out.push((n >> 16) as u8);
        }
        3 => {
            let n = (vals[i] as u32) << 18
                | (vals[i + 1] as u32) << 12
                | (vals[i + 2] as u32) << 6;
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        _ => {}
    }
    Some(out)
}

/// Protocol payload without the cursor-positioning prefix, so the same
/// picture/size can be cached and placed anywhere.
///
/// `kitty_ids` is `(image id, placement id)` for inline images; `None` keeps
/// the plain single-image form used by the picture window.
pub fn payload(
    proto: Proto,
    png: &[u8],
    rgb: &RgbImage,
    cols: u16,
    rows: u16,
    cell: (f32, f32),
    kitty_ids: Option<(u32, u32)>,
) -> Vec<u8> {
    match proto {
        Proto::Blocks => Vec::new(),
        Proto::Kitty => kitty(png, cols.max(1), rows.max(1), kitty_ids),
        Proto::Iterm => iterm(png, cols.max(1), rows.max(1)),
        Proto::Sixel => {
            let (cw, ch) = if cell.0 > 0.0 && cell.1 > 0.0 { cell } else { (8.0, 16.0) };
            let mut pw = (cols.max(1) as f32 * cw).round().max(1.0) as u32;
            let mut ph = (rows.max(1) as f32 * ch).round().max(1.0) as u32;
            // Keep the payload bounded and quick to encode.
            let big = pw.max(ph);
            if big > 1000 {
                pw = pw * 1000 / big;
                ph = ph * 1000 / big;
            }
            let img = image::imageops::resize(rgb, pw.max(1), ph.max(1), FilterType::Triangle);
            sixel(&img)
        }
    }
}

fn kitty(png: &[u8], cols: u16, rows: u16, ids: Option<(u32, u32)>) -> Vec<u8> {
    let data = b64(png);
    let mut out = Vec::with_capacity(data.len() + 128);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    let total = chunks.len();
    for (idx, c) in chunks.into_iter().enumerate() {
        let first = idx == 0;
        let more = if idx + 1 < total { 1 } else { 0 };
        if first {
            out.extend_from_slice(b"\x1b_Ga=T,f=100,");
            if let Some((id, p)) = ids {
                if id != 0 {
                    out.extend_from_slice(format!("i={id},p={p},").as_bytes());
                }
            }
            out.extend_from_slice(
                format!("c={cols},r={rows},C=1,q=2,m={more};").as_bytes(),
            );
        } else {
            out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
        }
        out.extend_from_slice(c);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// Kitty image transmission without placement: upload the picture once to
/// the terminal under `id`; later placements are tiny commands.
pub fn kitty_transmit(png: &[u8], id: u32) -> Vec<u8> {
    let data = b64(png);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    let total = chunks.len();
    let mut out = Vec::with_capacity(data.len() + 128);
    for (idx, c) in chunks.into_iter().enumerate() {
        let more = if idx + 1 < total { 1 } else { 0 };
        if idx == 0 {
            out.extend_from_slice(
                format!("\x1b_Ga=t,f=100,i={id},q=2,m={more};").as_bytes(),
            );
        } else {
            out.extend_from_slice(format!("\x1b_Gm={more};").as_bytes());
        }
        out.extend_from_slice(c);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// Tiny Kitty placement command for an already-transmitted image.
pub fn kitty_place(cols: u16, rows: u16, id: u32, placement: u32) -> Vec<u8> {
    format!("\x1b_Ga=p,i={id},p={placement},c={},r={},C=1,q=2\x1b\\", cols.max(1), rows.max(1))
        .into_bytes()
}

fn iterm(png: &[u8], cols: u16, rows: u16) -> Vec<u8> {
    let mut out = format!(
        "\x1b]1337;File=inline=1;size={};width={cols};height={rows};preserveAspectRatio=0:",
        png.len()
    )
    .into_bytes();
    out.extend_from_slice(b64(png).as_bytes());
    out.push(0x07);
    out
}

/// Encode a picture as a Sixel image with a compact palette (only the
/// colours actually used) and run-length encoded bands.
pub fn sixel(img: &RgbImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    // Quantise into a 6x6x6 cube, then average the real colours per bucket so
    // the palette stays faithful while only used entries are registered.
    let mut buckets = vec![0u8; w * h];
    let mut sums = [[0u64; 3]; 216];
    let mut counts = [0u32; 216];
    for (x, y, p) in img.enumerate_pixels() {
        let q = |v: u8| ((v as u32 * 5 + 127) / 255) as usize;
        let b = q(p[0]) * 36 + q(p[1]) * 6 + q(p[2]);
        buckets[y as usize * w + x as usize] = b as u8;
        sums[b][0] += p[0] as u64;
        sums[b][1] += p[1] as u64;
        sums[b][2] += p[2] as u64;
        counts[b] += 1;
    }
    let mut remap = [255u8; 216];
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for b in 0..216 {
        if counts[b] > 0 {
            remap[b] = palette.len() as u8;
            let n = counts[b] as u64;
            palette.push([
                ((sums[b][0] + n / 2) / n) as u8,
                ((sums[b][1] + n / 2) / n) as u8,
                ((sums[b][2] + n / 2) / n) as u8,
            ]);
        }
    }
    let ncolors = palette.len();
    let mut out = Vec::with_capacity(w * h / 2 + 1024);
    out.extend_from_slice(format!("\x1bPq\"1;1;{w};{h}").as_bytes());
    for (i, c) in palette.iter().enumerate() {
        let pct = |v: u8| ((v as u32 * 100 + 127) / 255).min(100);
        out.extend_from_slice(
            format!("#{i};2;{};{};{}", pct(c[0]), pct(c[1]), pct(c[2])).as_bytes(),
        );
    }
    let mut masks = vec![0u8; ncolors.max(1) * w];
    let mut present = vec![false; ncolors.max(1)];
    for y0 in (0..h).step_by(6) {
        masks.fill(0);
        present.fill(false);
        let band_h = (h - y0).min(6);
        for dy in 0..band_h {
            let row = (y0 + dy) * w;
            for x in 0..w {
                let ci = remap[buckets[row + x] as usize] as usize;
                masks[ci * w + x] |= 1 << dy;
                present[ci] = true;
            }
        }
        for (ci, used) in present.iter().enumerate() {
            if !*used {
                continue;
            }
            out.push(b'#');
            push_uint(&mut out, ci);
            let bits = &masks[ci * w..ci * w + w];
            let mut x = 0usize;
            while x < w {
                let b = bits[x];
                let mut run = 1usize;
                while x + run < w && bits[x + run] == b {
                    run += 1;
                }
                let ch = 63 + b;
                if run > 3 {
                    out.push(b'!');
                    push_uint(&mut out, run);
                    out.push(ch);
                } else {
                    out.extend(std::iter::repeat_n(ch, run));
                }
                x += run;
            }
            out.push(b'$');
        }
        out.push(b'-');
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

fn push_uint(out: &mut Vec<u8>, mut n: usize) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn rgb(w: u32, h: u32) -> RgbImage {
        let mut img = RgbImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgb([(x * 40) as u8, (y * 60) as u8, 120]);
        }
        img
    }

    #[test]
    fn base64_round_trips_with_and_without_padding() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"hello world"] {
            let enc = b64(data);
            assert_eq!(b64_decode(&enc).unwrap(), data);
        }
        assert_eq!(b64_decode("aGVsbG8gd29ybGQ").unwrap(), b"hello world");
        assert_eq!(b64_decode("aGVs\nbG8g d29ybGQ=").unwrap(), b"hello world");
        assert_eq!(
            b64_decode("_-7dzA").unwrap(),
            vec![0xff, 0xee, 0xdd, 0xcc]
        );
    }

    #[test]
    fn sixel_uses_a_compact_palette_and_valid_framing() {
        let mut img = RgbImage::new(8, 7);
        for p in img.pixels_mut() {
            *p = Rgb([255, 0, 0]);
        }
        img.put_pixel(3, 5, Rgb([0, 0, 255]));
        let s = sixel(&img);
        assert!(s.starts_with(b"\x1bPq\"1;1;8;7"));
        assert!(s.ends_with(b"\x1b\\"));
        let text = String::from_utf8_lossy(&s);
        // Two colours -> only two palette registers, not all 216.
        assert!(text.contains(";2;100;0;0"), "{text}");
        assert!(text.contains(";2;0;0;100"), "{text}");
        assert_eq!(text.matches(";2;").count(), 2, "{text}");
        assert!(!text.contains("#2;2;"), "{text}");
    }

    #[test]
    fn kitty_upload_and_place_are_separate_commands() {
        let png = vec![0u8; 9000]; // multi-chunk upload (> 4096 base64 chars)
        let up = kitty_transmit(&png, 42);
        let text = String::from_utf8_lossy(&up);
        assert!(text.contains("\x1b_Ga=t,f=100,i=42,q=2,m=1;"), "{text}");
        assert!(text.contains("\x1b_Gm=0;"), "last chunk ends the upload");
        assert_eq!(text.matches("\x1b_G").count(), 3);
        let place = String::from_utf8_lossy(&kitty_place(4, 2, 42, 7)).to_string();
        assert_eq!(place, "\x1b_Ga=p,i=42,p=7,c=4,r=2,C=1,q=2\x1b\\");
    }

    #[test]
    fn protocols_produce_their_expected_framing() {
        let img = rgb(4, 4);
        let png = {
            let mut v = Vec::new();
            image::DynamicImage::ImageRgb8(img.clone())
                .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
                .unwrap();
            v
        };
        let cell = (8.0, 16.0);
        let kitty = payload(Proto::Kitty, &png, &img, 4, 2, cell, None);
        assert!(kitty.starts_with(b"\x1b_Ga=T,f=100,c=4,r=2"));
        assert!(kitty.ends_with(b"\x1b\\"));
        let iterm = payload(Proto::Iterm, &png, &img, 4, 2, cell, None);
        assert!(iterm.starts_with(b"\x1b]1337;File=inline=1;size="));
        assert!(iterm.windows(16).any(|w| w == b"width=4;height=2"));
        let six = payload(Proto::Sixel, &png, &img, 4, 2, cell, None);
        assert!(six.starts_with(b"\x1bPq"));
        assert!(payload(Proto::Blocks, &png, &img, 4, 2, cell, None).is_empty());
    }
}
