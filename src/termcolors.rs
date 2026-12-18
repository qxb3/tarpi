//! Colours for the prose styling, taken from the terminal's own theme.
//!
//! At start-up (in raw mode, before the event loop reads the keyboard) tarpi
//! asks the terminal for its default foreground (`OSC 10`), background
//! (`OSC 11`), and the palette entries the screens use (`OSC 4;1` to `OSC
//! 4;6`: red, green, yellow, blue, magenta, cyan), then a `DA1` query as the
//! last one: every terminal answers that, so once its reply is in we know no
//! more answers are coming and there is no fixed wait. A terminal that does
//! not answer (or a non-Unix system) costs at most 300 ms once, and the
//! colours then come from `COLORFGBG` (light / dark) with xterm-like values.
//!
//! The prose colours are *derived* from those three values, so they follow
//! whatever theme the terminal is using:
//!
//! * `*narration*`: a neutral grey between the foreground's and the
//!   background's brightness (readable on both dark and light themes), bold;
//! * `"speech"`: the theme's own yellow;
//! * `` `code` ``: the surrounding colours, on a background 5% lighter than the
//!   terminal's (5% darker on a light theme);
//! * speech inside narration (`*he said "hi"*`): the plain speech colour, no
//!   blending;
//! * narration inside speech (`"well *sigh* ok"`): bold, and the speech yellow
//!   lifted towards the foreground, so it is lighter than the quote around it.

use ratatui::style::Color;
use std::sync::OnceLock;

pub type Rgb = (u8, u8, u8);

/// How far the foreground's brightness is faded towards the background's for
/// `*narration*` (0 = plain foreground, 1 = invisible). Higher = greyer and
/// more different from plain text, lower = easier to read.
const NARRATION_FADE: f32 = 0.52;

/// How far the speech yellow is lifted towards the foreground for narration
/// inside speech (`"hello *you*"`), so it stands out from the quote around it
/// (0 = the plain speech colour, 1 = the plain foreground).
const NARRATION_IN_QUOTE_LIFT: f32 = 0.45;

/// How far the terminal's background is shifted for the background of
/// `` `code` `` (0.05 = 5%): towards white on a dark theme, towards black on a
/// light one (white cannot get lighter).
const CODE_BG_SHIFT: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub fg: Rgb,
    /// The foreground/background were reported by the terminal (text
    /// colours / blends may use their RGB values); otherwise the screens
    /// fall back to the terminal's own default and ANSI colour names.
    pub fg_real: bool,
    pub bg_real: bool,
    pub bg: Rgb,
    pub yellow: Rgb,
    /// `yellow` was reported by the terminal. When it was not, plain speech
    /// uses the terminal's indexed yellow (so the theme still applies) and
    /// `yellow` is only used to work out blends.
    pub yellow_real: bool,
    /// The theme's red (`OSC 4;1`), used for the spell checker's underline.
    pub red: Rgb,
    /// `red` was reported by the terminal (otherwise the indexed red is used).
    pub red_real: bool,
    /// The rest of the terminal's palette (`OSC 4;2` to `OSC 4;6`), used for
    /// the screens' colours so they match the terminal's theme.
    pub green: Rgb,
    pub green_real: bool,
    pub blue: Rgb,
    pub blue_real: bool,
    pub magenta: Rgb,
    pub magenta_real: bool,
    pub cyan: Rgb,
    pub cyan_real: bool,
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn luminance(c: Rgb) -> f32 {
    0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32
}

impl Palette {
    /// Colour of `*narration*`: a neutral grey (no tint from the theme's
    /// colours) between the foreground's and the background's brightness.
    pub fn narration(&self) -> Rgb {
        let g = (luminance(self.fg) + (luminance(self.bg) - luminance(self.fg)) * NARRATION_FADE)
            .round()
            .clamp(0.0, 255.0) as u8;
        (g, g, g)
    }

    /// Background of `` `code` ``: the terminal's background 5% lighter, or
    /// 5% darker on a light theme. Without a reported background, keep the
    /// terminal's own default rather than guessing an RGB shade.
    pub fn code_bg(&self) -> Color {
        if !self.bg_real {
            return Color::Reset;
        }
        let target = if luminance(self.bg) > 128.0 {
            (0, 0, 0)
        } else {
            (255, 255, 255)
        };
        rgb(mix(self.bg, target, CODE_BG_SHIFT))
    }

    /// Foreground colour of prose, or `None` for plain text (which keeps the
    /// terminal's own default colour). `quote_outer` tells which of the two
    /// was opened first when both are active.
    pub fn prose_color(&self, italic: bool, quote: bool, quote_outer: bool) -> Option<Color> {
        let speech = || {
            if self.yellow_real {
                rgb(self.yellow)
            } else {
                Color::Yellow
            }
        };
        match (italic, quote) {
            (false, false) => None,
            (true, false) => Some(if self.fg_real && self.bg_real {
                rgb(self.narration())
            } else {
                // No reported fg/bg to blend: use the terminal's own quiet
                // ANSI colour instead of a guessed RGB grey.
                Color::DarkGray
            }),
            (false, true) => Some(speech()),
            (true, true) => {
                if quote_outer && self.yellow_real && self.fg_real {
                    // Narration inside speech: a lighter shade of the speech colour.
                    Some(rgb(mix(self.yellow, self.fg, NARRATION_IN_QUOTE_LIFT)))
                } else if quote_outer {
                    Some(speech())
                } else {
                    // Speech inside narration: the plain speech colour.
                    Some(speech())
                }
            }
        }
    }
}

impl Palette {
    /// The red of the terminal's theme.
    pub fn red_color(&self) -> Color {
        if self.red_real {
            rgb(self.red)
        } else {
            Color::Red
        }
    }

    /// The RGB of a terminal ANSI colour (1 red, 2 green, 3 yellow,
    /// 4 blue, 5 magenta, 6 cyan): reported, or the guess used when it
    /// was not (for working out readable text on top of it).
    pub fn ansi_rgb(&self, idx: u8) -> Rgb {
        self.ansi_pair(idx).0
    }

    fn ansi_pair(&self, idx: u8) -> (Rgb, bool) {
        match idx {
            1 => (self.red, self.red_real),
            2 => (self.green, self.green_real),
            3 => (self.yellow, self.yellow_real),
            4 => (self.blue, self.blue_real),
            5 => (self.magenta, self.magenta_real),
            _ => (self.cyan, self.cyan_real),
        }
    }

    /// Whether the terminal actually reported this ANSI palette entry.
    pub fn ansi_real(&self, idx: u8) -> bool {
        self.ansi_pair(idx).1
    }

    /// The terminal's colour for an ANSI entry: its reported RGB when the
    /// terminal answered, else the named ANSI colour so the terminal's own
    /// palette entry is used directly.
    pub fn ansi_color(&self, idx: u8) -> Color {
        if self.ansi_pair(idx).1 {
            rgb(self.ansi_rgb(idx))
        } else {
            match idx {
                1 => Color::Red,
                2 => Color::Green,
                3 => Color::Yellow,
                4 => Color::Blue,
                5 => Color::Magenta,
                _ => Color::Cyan,
            }
        }
    }
}

/// Guesses when the terminal does not answer.
fn guess(light: bool) -> Palette {
    if light {
        Palette {
            fg: (0, 0, 0),
            fg_real: false,
            bg_real: false,
            bg: (255, 255, 255),
            yellow: (153, 153, 0),
            yellow_real: false,
            red: (205, 49, 49),
            red_real: false,
            green: (0, 205, 0),
            green_real: false,
            blue: (0, 0, 238),
            blue_real: false,
            magenta: (205, 0, 205),
            magenta_real: false,
            cyan: (0, 205, 205),
            cyan_real: false,
        }
    } else {
        Palette {
            fg: (229, 229, 229),
            fg_real: false,
            bg_real: false,
            bg: (0, 0, 0),
            yellow: (205, 205, 0),
            yellow_real: false,
            red: (205, 49, 49),
            red_real: false,
            green: (0, 205, 0),
            green_real: false,
            blue: (0, 0, 238),
            blue_real: false,
            magenta: (205, 0, 205),
            magenta_real: false,
            cyan: (0, 205, 205),
            cyan_real: false,
        }
    }
}

/// `COLORFGBG` ("15;0" or "15;default;0"): the last field is the background's
/// palette index; 7 and 9-15 are light.
fn colorfgbg_is_light() -> bool {
    std::env::var("COLORFGBG")
        .ok()
        .and_then(|v| {
            v.rsplit(';')
                .next()
                .and_then(|b| b.trim().parse::<u8>().ok())
        })
        .map(|b| b == 7 || (9..=15).contains(&b))
        .unwrap_or(false)
}

/// `rgb:RRRR/GGGG/BBBB` (1 to 4 hex digits per channel) right after `marker`.
fn find_color(reply: &str, marker: &str) -> Option<Rgb> {
    let i = reply.find(marker)? + marker.len();
    let rest = reply[i..].strip_prefix("rgb:")?;
    let end = rest
        .find(|c: char| !(c.is_ascii_hexdigit() || c == '/'))
        .unwrap_or(rest.len());
    let mut parts = rest[..end].split('/');
    let chan = |s: &str| -> Option<u8> {
        if s.is_empty() || s.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(s, 16).ok()?;
        let max = 16u32.pow(s.len() as u32) - 1;
        Some(((v * 255 + max / 2) / max) as u8)
    };
    let c = (
        chan(parts.next()?)?,
        chan(parts.next()?)?,
        chan(parts.next()?)?,
    );
    if parts.next().is_some() {
        return None;
    }
    Some(c)
}

/// Build the palette from the terminal's raw reply text.
fn from_reply(reply: &str) -> Palette {
    let fg = find_color(reply, "\x1b]10;");
    let bg = find_color(reply, "\x1b]11;");
    let yellow = find_color(reply, "\x1b]4;3;");
    let red = find_color(reply, "\x1b]4;1;");
    let green = find_color(reply, "\x1b]4;2;");
    let blue = find_color(reply, "\x1b]4;4;");
    let magenta = find_color(reply, "\x1b]4;5;");
    let cyan = find_color(reply, "\x1b]4;6;");
    let light = match bg {
        Some(b) => luminance(b) > 128.0,
        None => colorfgbg_is_light(),
    };
    let base = guess(light);
    let mut p = Palette {
        fg: fg.unwrap_or(base.fg),
        fg_real: fg.is_some(),
        bg_real: bg.is_some(),
        bg: bg.unwrap_or(base.bg),
        yellow: yellow.unwrap_or(base.yellow),
        yellow_real: yellow.is_some(),
        red: red.unwrap_or(base.red),
        red_real: red.is_some(),
        green: green.unwrap_or(base.green),
        green_real: green.is_some(),
        blue: blue.unwrap_or(base.blue),
        blue_real: blue.is_some(),
        magenta: magenta.unwrap_or(base.magenta),
        magenta_real: magenta.is_some(),
        cyan: cyan.unwrap_or(base.cyan),
        cyan_real: cyan.is_some(),
    };
    // A theme that reports the same colour for both would make narration
    // vanish: fall back to the guess for the pair.
    if p.fg == p.bg {
        p.fg = base.fg;
        p.bg = base.bg;
        p.fg_real = false;
        p.bg_real = false;
    }
    p
}

/// The DA1 answer (`ESC [ ? ... c`) is the last one we asked for.
#[cfg(unix)]
fn has_da1_reply(buf: &[u8]) -> bool {
    let s = String::from_utf8_lossy(buf);
    match s.find("\x1b[?") {
        Some(i) => s[i..].contains('c'),
        None => false,
    }
}

#[cfg(unix)]
fn ask_terminal() -> Option<String> {
    use std::io::{IsTerminal, Write};
    use std::time::{Duration, Instant};

    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return None;
    }
    let mut out = std::io::stdout();
    out.write_all(
        b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\
          \x1b]4;1;?\x1b\\\x1b]4;2;?\x1b\\\x1b]4;3;?\x1b\\\
          \x1b]4;4;?\x1b\\\x1b]4;5;?\x1b\\\x1b]4;6;?\x1b\\\x1b[c",
    )
    .ok()?;
    out.flush().ok()?;

    let deadline = Instant::now() + Duration::from_millis(300);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let mut pfd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pollfd and we pass a count of 1.
        let r = unsafe { libc::poll(&mut pfd, 1, left.as_millis().max(1) as libc::c_int) };
        if r <= 0 {
            break;
        }
        let mut tmp = [0u8; 256];
        // SAFETY: `tmp` is a valid writable buffer of the length we pass.
        let n = unsafe { libc::read(0, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n as usize]);
        if has_da1_reply(&buf) {
            break;
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(not(unix))]
fn ask_terminal() -> Option<String> {
    None
}

/// Whether the terminal can display truecolour RGB values. When it cannot,
/// only the terminal's own ANSI palette entries are used (so its theme is
/// respected and nothing is approximated into a fixed RGB shade).
fn truecolor_supported() -> bool {
    let has = |name: &str, needles: &[&str]| {
        std::env::var(name)
            .ok()
            .map(|v| v.to_lowercase())
            .is_some_and(|v| needles.iter().any(|n| v.contains(n)))
    };
    has("COLORTERM", &["truecolor", "24bit"])
        || has(
            "TERM",
            &[
                "truecolor",
                "24bit",
                "direct",
                "kitty",
                "wezterm",
                "foot",
                "alacritty",
                "ghostty",
            ],
        )
        || std::env::var_os("WT_SESSION").is_some()
}
static PALETTE: OnceLock<Palette> = OnceLock::new();

/// Ask the terminal for its colours. Call once, in raw mode, before the
/// event loop starts reading input. Safe to skip: `palette()` then uses the
/// guess.
pub fn detect() {
    // Already known (the screen is set up again for every menu round): do not
    // ask the terminal a second time.
    if PALETTE.get().is_some() {
        return;
    }
    let p = match ask_terminal() {
        Some(reply) if truecolor_supported() => from_reply(&reply),
        _ => guess(colorfgbg_is_light()),
    };
    let _ = PALETTE.set(p);
}

/// The detected terminal palette, or the light/dark guess when detection
/// has not run yet. Reading the fallback must not store it in `PALETTE`:
/// callers (e.g. `App::new`) may ask for a theme before `detect()` runs,
/// and doing so must not stop `detect()` from publishing the real colours.
fn stored_or_guess(slot: &OnceLock<Palette>) -> Palette {
    slot.get()
        .copied()
        .unwrap_or_else(|| guess(colorfgbg_is_light()))
}

pub fn palette() -> Palette {
    stored_or_guess(&PALETTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies_of_any_digit_count() {
        let r = "\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:00/00/00\x07\x1b]4;3;rgb:c/a/0\x1b\\\x1b[?62;c";
        assert_eq!(find_color(r, "\x1b]10;"), Some((255, 255, 255)));
        assert_eq!(find_color(r, "\x1b]11;"), Some((0, 0, 0)));
        assert_eq!(find_color(r, "\x1b]4;3;"), Some((204, 170, 0)));
    }

    #[test]
    fn reply_gives_theme_red() {
        let p = from_reply("\x1b]4;1;rgb:e0e0/6c6c/7575\x07");
        assert_eq!(p.red, (224, 108, 117));
        assert!(p.red_real);
        assert_eq!(p.red_color(), Color::Rgb(224, 108, 117));
        assert_eq!(guess(false).red_color(), Color::Red);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(find_color("\x1b]10;rgb:zz/00/00\x07", "\x1b]10;"), None);
        assert_eq!(find_color("\x1b]10;rgb:00/00\x07", "\x1b]10;"), None);
        assert_eq!(find_color("nothing", "\x1b]10;"), None);
    }

    #[test]
    fn mix_ends_and_middle() {
        assert_eq!(mix((0, 0, 0), (200, 100, 50), 0.0), (0, 0, 0));
        assert_eq!(mix((0, 0, 0), (200, 100, 50), 1.0), (200, 100, 50));
        assert_eq!(mix((0, 0, 0), (200, 100, 50), 0.5), (100, 50, 25));
    }

    #[test]
    fn reply_gives_theme_colours() {
        let p = from_reply("\x1b]10;rgb:dcdc/dcdc/dcdc\x07\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b]4;3;rgb:e5e5/c0c0/7b7b\x07");
        assert_eq!(p.fg, (220, 220, 220));
        assert_eq!(p.bg, (30, 30, 46));
        assert_eq!(p.yellow, (229, 192, 123));
        assert!(p.yellow_real);
    }

    #[test]
    fn narration_in_speech_is_lighter_than_speech() {
        // Dark theme: white foreground on black, pure yellow speech.
        let p = from_reply("\x1b]10;rgb:ffff/ffff/ffff\x07\x1b]11;rgb:0000/0000/0000\x07\x1b]4;3;rgb:ffff/ffff/0000\x07");
        let n = |c: Option<Color>| match c {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => panic!("expected rgb"),
        };
        let quote = n(p.prose_color(false, true, false));
        let narr_in_quote = n(p.prose_color(true, true, true));
        assert!(luminance(narr_in_quote) > luminance(quote));
        assert_ne!(narr_in_quote, quote);
        // Speech inside narration is just the plain speech colour.
        assert_eq!(
            p.prose_color(true, true, false),
            p.prose_color(false, true, false)
        );
    }

    #[test]
    fn narration_is_a_neutral_grey_between_fg_and_bg() {
        let p = from_reply("\x1b]10;rgb:dcdc/dcdc/ffff\x07\x1b]11;rgb:1e1e/1e1e/2e2e\x07");
        let (r, g, b) = p.narration();
        assert!(r == g && g == b);
        assert!(r > 30 && r < 220);
    }

    #[test]
    fn plain_text_keeps_terminal_default() {
        assert_eq!(guess(false).prose_color(false, false, false), None);
    }

    #[test]
    fn unreported_terminal_gets_no_guessed_rgb_prose() {
        let p = guess(false);
        assert_eq!(p.prose_color(true, false, false), Some(Color::DarkGray));
        assert_eq!(p.code_bg(), Color::Reset);
        assert_eq!(p.prose_color(false, true, false), Some(Color::Yellow));
    }

    #[test]
    fn unreported_yellow_stays_indexed() {
        assert_eq!(
            guess(false).prose_color(false, true, false),
            Some(Color::Yellow)
        );
    }

    #[test]
    fn reading_before_detect_does_not_freeze_the_fallback_palette() {
        // App::new builds its theme before setup_terminal asks the terminal
        // for its colours. That early read must leave the slot empty so
        // detect() can publish the real palette (and prose colours follow).
        let slot: OnceLock<Palette> = OnceLock::new();
        let _fallback = stored_or_guess(&slot);
        assert!(slot.get().is_none(), "fallback was stored as if detected");
        let real = from_reply(
            "\x1b]10;rgb:ffff/ffff/ffff\x07\x1b]11;rgb:0000/0000/0000\x07\x1b]4;3;rgb:ffff/ffff/0000\x07",
        );
        slot.set(real).unwrap();
        assert_eq!(stored_or_guess(&slot), real);
        assert!(real.yellow_real);
    }
}
