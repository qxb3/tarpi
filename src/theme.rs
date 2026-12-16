//! The look of the screens: colours, chrome and the small layout choices that
//! go with them.
//!
//! There is one theme: cyan borders, a boxed input field, a badge title bar,
//! and prose colours taken from the terminal's own theme (see `termcolors`).
//! Everything the UI draws goes through [`Theme`] (or [`current`]), so the
//! slots are semantic (`accent`, `muted`, `primary`, ...) rather than named
//! after colours.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::BorderType;

use crate::termcolors;

/// One theme: every slot the screens draw with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// The agent colour: rails, focused fields, menu labels, the send chip.
    pub accent: Color,
    /// The filled colour of a chosen row, the `●` marker, chips.
    pub primary: Color,
    /// Ordinary text (the terminal's default colour).
    pub fg: Color,
    /// Secondary text: hints, counters, the model.
    pub muted: Color,
    /// Quieter still: the row between messages, the dots between title parts,
    /// the border of a quiet window.
    pub faint: Color,
    /// Text that is there but is not read much (disabled values, "(empty)").
    pub soft: Color,
    pub error: Color,
    pub success: Color,
    pub warning: Color,
    /// The `:` command line.
    pub info: Color,
    /// NORMAL mode, the alternate colour.
    pub special: Color,
    /// Text on a coloured background.
    pub badge_fg: Color,
    /// A filled badge (the title bar).
    pub badge_bg: Color,
    pub border: BorderType,
}

fn lum(c: termcolors::Rgb) -> f32 {
    0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32
}

/// How far a macro's colour must be from the background's brightness, so it
/// does not wash out (the cyan on a light terminal).
const MACRO_CONTRAST: f32 = 140.0;

/// `c` moved towards white (on a dark background) or black (on a light one)
/// until it stands at least [`MACRO_CONTRAST`] away from `bg`.
fn readable_on(c: termcolors::Rgb, bg: termcolors::Rgb) -> termcolors::Rgb {
    let lc = lum(c);
    let lb = lum(bg);
    if (lc - lb).abs() >= MACRO_CONTRAST {
        return c;
    }
    if lb > 128.0 {
        let target = (lb - MACRO_CONTRAST).max(0.0);
        if lc <= target {
            return c;
        }
        let t = (1.0 - target / lc).clamp(0.0, 1.0);
        termcolors::mix(c, (0, 0, 0), t)
    } else {
        let target = (lb + MACRO_CONTRAST).min(255.0);
        if lc >= target {
            return c;
        }
        let t = ((target - lc) / (255.0 - lc.min(254.0))).clamp(0.0, 1.0);
        termcolors::mix(c, (255, 255, 255), t)
    }
}

impl Theme {
    /// The theme: the whole "look" in one place.
    pub fn default_theme() -> Theme {
        Theme {
            accent: Color::Cyan,
            primary: Color::Cyan,
            fg: Color::Reset,
            muted: Color::DarkGray,
            faint: Color::Rgb(52, 52, 52),
            soft: Color::Gray,
            error: Color::Red,
            success: Color::Green,
            warning: Color::Yellow,
            info: Color::LightBlue,
            special: Color::Magenta,
            badge_fg: Color::Black,
            badge_bg: Color::Rgb(255, 255, 255),
            border: BorderType::Plain,
        }
    }

    // ---- the input box -------------------------------------------------

    /// Where the text of the input goes and how much room it has, inside the
    /// input area the screen laid out (a border all the way around).
    pub fn input_inner(&self, area: Rect) -> Rect {
        Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(2),
            area.height.saturating_sub(2),
        )
    }

    /// Rows a window's own frame takes around its content: a border all
    /// around.
    pub fn window_chrome(&self, _title: bool, _hint: bool) -> u16 {
        2
    }

    // ---- prose ---------------------------------------------------------

    /// Colour of `*narration*` and `"speech"`, or `None` for plain text
    /// (which keeps the terminal's own colour). `quote_outer` says which of
    /// the two was opened first when both are active. The colours are
    /// derived from the terminal's own theme, so they match any terminal
    /// (see `termcolors`).
    pub fn prose_color(&self, italic: bool, quote: bool, quote_outer: bool) -> Option<Color> {
        termcolors::palette().prose_color(italic, quote, quote_outer)
    }

    /// Background of `` `code` ``: the terminal's background, nudged.
    pub fn code_bg(&self) -> Color {
        termcolors::palette().code_bg()
    }

    /// The underline of a misspelled word.
    pub fn spell_color(&self) -> Color {
        termcolors::palette().red_color()
    }

    // ---- reusable styles -----------------------------------------------

    pub fn muted_style(&self) -> Style {
        Style::default().fg(self.muted)
    }

    /// A `{{macro}}` template placeholder in prose and the editors: a
    /// foreground colour of its own, away from the text around it. It is the
    /// theme's primary, moved towards black or white when that would wash out
    /// on the terminal's background (the cyan on a light terminal), so it
    /// reads everywhere.
    pub fn macro_style(&self) -> Style {
        Style::default().fg(self.macro_color())
    }

    /// The actual RGB of [`macro_style`](Theme::macro_style)'s colour.
    fn macro_color(&self) -> Color {
        let p = termcolors::palette();
        let base = match self.primary {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Cyan | Color::LightCyan => p.ansi_rgb(6),
            Color::Blue | Color::LightBlue => p.ansi_rgb(4),
            Color::Magenta | Color::LightMagenta => p.ansi_rgb(5),
            Color::Green | Color::LightGreen => p.ansi_rgb(2),
            Color::Yellow | Color::LightYellow => p.ansi_rgb(3),
            Color::Red | Color::LightRed => p.ansi_rgb(1),
            _ => p.ansi_rgb(6),
        };
        let c = readable_on(base, p.bg);
        Color::Rgb(c.0, c.1, c.2)
    }

    /// A row highlighted by the keyboard in a menu: filled with the primary
    /// colour, near-black text on it.
    pub fn menu_selected(&self) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(self.primary)
            .add_modifier(Modifier::BOLD)
    }

    /// A row highlighted in a list or a text selection.
    pub fn highlight(&self) -> Style {
        Style::default().add_modifier(Modifier::REVERSED)
    }

    // ---- widgets -------------------------------------------------------

    /// The border of a boxed window: the accent when it has the focus, quiet
    /// otherwise.
    pub fn window_border(&self, focused: bool) -> Style {
        if focused {
            Style::default().fg(self.accent)
        } else {
            Style::default().fg(self.muted)
        }
    }

    /// The line of keys on the bottom edge of a window: plain.
    pub fn hint_style(&self) -> Style {
        Style::default()
    }

    /// The Cancel button of a form: a grey block.
    pub fn secondary_button(&self) -> Style {
        Style::default().fg(Color::White).bg(Color::DarkGray)
    }

    /// The colour of a button: buttons are filled with it.
    pub fn button_style(&self, color: Color) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(color)
            .add_modifier(Modifier::BOLD)
    }
}

thread_local! {
    /// The scoped theme for the current render pass (a value, never a
    /// process-global setting).
    static SCOPED: std::cell::Cell<Option<Theme>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with `theme` as the scoped theme, restoring the previous scope on
/// exit. Rendering tests and callers can inject a theme without a global lock.
pub fn scoped<R>(theme: Theme, f: impl FnOnce() -> R) -> R {
    let prev = SCOPED.with(|c| c.replace(Some(theme)));
    let out = f();
    SCOPED.with(|c| c.set(prev));
    out
}

/// The theme the next frame draws with: the scoped theme when one is active,
/// otherwise the default theme.
pub fn current() -> Theme {
    SCOPED
        .with(|c| c.get())
        .unwrap_or_else(Theme::default_theme)
}

// The same slots as plain functions, for the screens that only need one
// colour in a style (the `/api`, `/formatting` and `/lore` managers).
pub fn accent() -> Color {
    current().accent
}

pub fn muted() -> Color {
    current().muted
}

pub fn soft() -> Color {
    current().soft
}

pub fn error() -> Color {
    current().error
}

pub fn success() -> Color {
    current().success
}

pub fn warning() -> Color {
    current().warning
}

pub fn info() -> Color {
    current().info
}

pub fn special() -> Color {
    current().special
}

pub fn badge_fg() -> Color {
    current().badge_fg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_keeps_the_old_look() {
        let t = Theme::default_theme();
        assert_eq!(t.accent, Color::Cyan);
        assert_eq!(t.badge_bg, Color::Rgb(255, 255, 255));
        assert_eq!(t.badge_fg, Color::Black);
        assert_eq!(t.border, BorderType::Plain);
        // The prose colours still follow the terminal.
        let p = termcolors::palette();
        assert_eq!(
            t.prose_color(true, false, false),
            p.prose_color(true, false, false)
        );
        assert_eq!(
            t.prose_color(false, true, false),
            p.prose_color(false, true, false)
        );
    }

    #[test]
    fn macros_stay_readable_on_a_light_background() {
        let cyan = termcolors::palette().ansi_rgb(6);
        // On a dark terminal the colour is left alone.
        assert_eq!(readable_on(cyan, (0, 0, 0)), cyan);
        // On a light one it is darkened until it stands out.
        let dark = readable_on(cyan, (255, 255, 255));
        assert!(lum(dark) < lum(cyan));
        assert!(255.0 - lum(dark) >= MACRO_CONTRAST);
    }

    #[test]
    fn windows_leave_room_for_their_frame() {
        let t = Theme::default_theme();
        // A border all around.
        assert_eq!(t.window_chrome(true, true), 2);
        assert_eq!(t.window_chrome(false, false), 2);
        let area = Rect::new(0, 0, 20, 7);
        let inner = t.input_inner(area);
        assert_eq!(inner.x, 1);
        assert_eq!(inner.y, 1);
        assert_eq!(inner.width, 18);
        assert_eq!(inner.height, 5);
    }
}