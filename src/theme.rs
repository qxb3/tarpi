//! The look of the screens: colours, chrome and the small layout choices that
//! go with them.
//!
//! Everything is derived from the terminal's own palette (see `termcolors`):
//! default foreground/background and the ANSI colours, adjusted for readable
//! contrast and mixed for quiet surfaces and borders. There are no fixed brand
//! colours here; the same semantic slots adapt to dark and light terminals.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::BorderType;

use crate::termcolors::{self, Palette, Rgb};

/// Semantic text/status roles, shared by every screen.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Accent,
    Error,
    Success,
    Warning,
    Info,
    Special,
    Disabled,
    Muted,
    User,
    Character,
}

/// One theme: every slot the screens draw with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// Focus/accent colour (terminal cyan, readable on the terminal background).
    pub accent: Color,
    /// Alias of `accent`, kept for the older call sites.
    pub primary: Color,
    /// Ordinary text (the terminal's default foreground).
    pub fg: Color,
    /// Secondary text: hints, counters, labels.
    pub muted: Color,
    /// Quietest text: borders, disabled context, faint metadata.
    pub faint: Color,
    /// Readable secondary/disabled text.
    pub soft: Color,
    /// Disabled values.
    pub disabled: Color,
    pub error: Color,
    pub success: Color,
    pub warning: Color,
    /// The `:` command line.
    pub info: Color,
    /// NORMAL mode, the alternate colour.
    pub special: Color,
    /// The user's name / role colour (terminal blue).
    pub user: Color,
    /// The character's name / role colour (terminal green).
    pub character: Color,
    /// Text on an inverted/filled chip.
    pub badge_fg: Color,
    /// Background of an inverted/filled chip.
    pub badge_bg: Color,
    /// A subtle derived surface (modal backdrop, selected panel).
    pub surface: Color,
    /// The quiet colour of box/window borders.
    pub border_fg: Color,
    pub border: BorderType,
}

fn lum(c: Rgb) -> f32 {
    0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32
}

/// How far a macro's colour must be from the background's brightness, so it
/// does not wash out (the cyan on a light terminal).
const MACRO_CONTRAST: f32 = 140.0;

fn channel_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG contrast ratio between two RGB colours.
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let la =
        0.2126 * channel_linear(a.0) + 0.7152 * channel_linear(a.1) + 0.0722 * channel_linear(a.2);
    let lb =
        0.2126 * channel_linear(b.0) + 0.7152 * channel_linear(b.1) + 0.0722 * channel_linear(b.2);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `c` moved towards white (on a dark background) or black (on a light one)
/// until it stands at least [`MACRO_CONTRAST`] away from `bg`.
fn readable_on(c: Rgb, bg: Rgb) -> Rgb {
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

/// Move `c` towards white (dark background) or black (light background) until
/// it meets `min_ratio` contrast against `bg`.
fn ensure_contrast(mut c: Rgb, bg: Rgb, min_ratio: f32) -> Rgb {
    c = readable_on(c, bg);
    let target = if lum(bg) > 128.0 {
        (0, 0, 0)
    } else {
        (255, 255, 255)
    };
    let mut t = 0.0f32;
    while contrast_ratio(c, bg) < min_ratio && t < 1.0 {
        t = (t + 0.04).min(1.0);
        c = termcolors::mix(readable_on(c, bg), target, t);
    }
    c
}

fn role_color(p: &Palette, idx: u8) -> Color {
    if p.ansi_real(idx) {
        let c = ensure_contrast(p.ansi_rgb(idx), p.bg, 4.5);
        Color::Rgb(c.0, c.1, c.2)
    } else {
        // The terminal did not report this entry: use its named ANSI colour
        // so the terminal's own palette applies (never override it with a
        // guessed RGB value).
        p.ansi_color(idx)
    }
}

fn mix_fg_bg_rgb(p: &Palette, fg_ratio: f32) -> Rgb {
    termcolors::mix(p.bg, p.fg, fg_ratio)
}

fn mix_fg_bg(p: &Palette, fg_ratio: f32) -> Color {
    if p.fg_real && p.bg_real {
        let c = mix_fg_bg_rgb(p, fg_ratio);
        Color::Rgb(c.0, c.1, c.2)
    } else {
        // No known fg/bg to blend: stay on the terminal's own palette.
        match fg_ratio {
            r if r >= 0.7 => Color::Gray,
            r if r >= 0.5 => Color::DarkGray,
            r if r >= 0.2 => Color::DarkGray,
            _ => Color::Reset,
        }
    }
}

impl Theme {
    /// Build the semantic theme for one terminal palette.
    pub fn from_palette(p: Palette) -> Theme {
        let accent = role_color(&p, 6);
        Theme {
            accent,
            primary: accent,
            fg: Color::Reset,
            muted: mix_fg_bg(&p, 0.62),
            faint: mix_fg_bg(&p, 0.34),
            soft: mix_fg_bg(&p, 0.78),
            disabled: if p.fg_real && p.bg_real {
                let c = ensure_contrast(mix_fg_bg_rgb(&p, 0.52), p.bg, 4.5);
                Color::Rgb(c.0, c.1, c.2)
            } else {
                Color::DarkGray
            },
            error: role_color(&p, 1),
            success: role_color(&p, 2),
            warning: role_color(&p, 3),
            info: role_color(&p, 4),
            special: role_color(&p, 5),
            user: role_color(&p, 4),
            character: role_color(&p, 2),
            badge_fg: if p.bg_real {
                Color::Rgb(p.bg.0, p.bg.1, p.bg.2)
            } else {
                Color::Black
            },
            badge_bg: if p.fg_real {
                Color::Rgb(p.fg.0, p.fg.1, p.fg.2)
            } else {
                Color::White
            },
            surface: mix_fg_bg(&p, 0.06),
            border_fg: mix_fg_bg(&p, 0.24),
            border: BorderType::Plain,
        }
    }

    /// The theme for the terminal tarpi is running in.
    pub fn default_theme() -> Theme {
        Theme::from_palette(termcolors::palette())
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
    /// (which keeps the terminal's own colour). The colours are derived from
    /// the terminal's own theme, so they match any terminal (see `termcolors`).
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

    /// Role mapping: every status/role uses these slots, never ad-hoc colours.
    pub fn role_style(&self, role: Role) -> Style {
        Style::default().fg(self.role_color(role))
    }

    pub fn role_color(&self, role: Role) -> Color {
        match role {
            Role::Accent => self.accent,
            Role::Error => self.error,
            Role::Success => self.success,
            Role::Warning => self.warning,
            Role::Info => self.info,
            Role::Special => self.special,
            Role::Disabled => self.disabled,
            Role::Muted => self.muted,
            Role::User => self.user,
            Role::Character => self.character,
        }
    }

    /// A `{{macro}}` template placeholder in prose and the editors: a
    /// foreground colour of its own, away from the text around it, and bold so
    /// it stays distinct even when the terminal's accent colour is faint.
    pub fn macro_style(&self) -> Style {
        Style::default()
            .fg(self.macro_color())
            .add_modifier(Modifier::BOLD)
    }

    fn macro_color(&self) -> Color {
        // The accent is already contrast-adjusted when derived from reported
        // terminal colours, or a named ANSI colour when they were not.
        self.accent
    }

    /// Selected text of a tab, focused field or dialog button: accent text
    /// and bold weight.
    pub fn menu_selected(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    /// A selected vertical list row: the same inverted accent highlight the
    /// pointer gives hovered buttons and rows.
    pub fn row_selected(&self) -> Style {
        self.button_hover(self.menu_selected())
    }

    /// A matched term inside a `/search` result snippet: warning colour,
    /// bold and underlined so it stands out from the surrounding context.
    pub fn search_match(&self) -> Style {
        Style::default()
            .fg(self.warning)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// A button under the pointer: its own text style, inverted so the
    /// highlight is clear on both dark and light terminals.
    pub fn button_hover(&self, base: Style) -> Style {
        base.add_modifier(Modifier::REVERSED)
    }

    /// Text selection (VISUAL mode / selecting a word): the one place a
    /// filled highlight is still used.
    pub fn highlight(&self) -> Style {
        // Reverse video keeps the terminal's own default fg/bg pair (and
        // works on light and dark terminals alike).
        Style::default().add_modifier(Modifier::REVERSED)
    }

    /// The quiet border of a boxed window/panel: terminal cyan while it has
    /// focus, a low-contrast blend otherwise.
    pub fn window_border(&self, focused: bool) -> Style {
        Style::default().fg(if focused { self.accent } else { self.border_fg })
    }

    /// The line of keys on the bottom edge of a window.
    pub fn hint_style(&self) -> Style {
        Style::default().fg(self.muted)
    }

    /// A quiet secondary button label.
    pub fn secondary_button(&self) -> Style {
        Style::default().fg(self.muted)
    }

    /// A primary action label: accent text, bold (no heavy filled block).
    pub fn button_style(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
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
/// otherwise the theme for the terminal palette.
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

pub fn fg() -> Color {
    current().fg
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

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn palette(
        fg: Rgb,
        bg: Rgb,
        cyan: Rgb,
        yellow: Rgb,
        red: Rgb,
        green: Rgb,
        blue: Rgb,
        magenta: Rgb,
    ) -> Palette {
        Palette {
            fg,
            fg_real: true,
            bg_real: true,
            bg,
            yellow,
            yellow_real: true,
            red,
            red_real: true,
            green,
            green_real: true,
            blue,
            blue_real: true,
            magenta,
            magenta_real: true,
            cyan,
            cyan_real: true,
        }
    }

    fn dark() -> Palette {
        palette(
            (229, 229, 229),
            (0, 0, 0),
            (0, 205, 205),
            (205, 205, 0),
            (205, 49, 49),
            (0, 205, 0),
            (36, 114, 200),
            (205, 0, 205),
        )
    }

    fn light() -> Palette {
        palette(
            (0, 0, 0),
            (255, 255, 255),
            (0, 205, 205),
            (153, 153, 0),
            (205, 49, 49),
            (0, 150, 0),
            (36, 114, 200),
            (170, 0, 170),
        )
    }

    #[test]
    fn theme_is_terminal_derived_not_a_fixed_palette() {
        let d = Theme::from_palette(dark());
        let l = Theme::from_palette(light());
        assert_ne!(
            d.muted, l.muted,
            "light and dark derive different quiet text"
        );
        assert_ne!(
            d.surface, l.surface,
            "surfaces adapt to the terminal background"
        );
        assert_eq!(d.border, BorderType::Plain);
        assert_eq!(d.fg, Color::Reset);
        // Prose still follows the terminal.
        let p = termcolors::palette();
        assert_eq!(
            d.prose_color(true, false, false),
            p.prose_color(true, false, false)
        );
    }

    #[test]
    fn role_colours_meet_contrast_on_dark_and_light() {
        for p in [dark(), light()] {
            let t = Theme::from_palette(p);
            for role in [
                Role::Accent,
                Role::Error,
                Role::Success,
                Role::Warning,
                Role::Info,
                Role::Special,
                Role::User,
                Role::Character,
                Role::Muted,
                Role::Disabled,
            ] {
                let c = match t.role_color(role) {
                    Color::Rgb(r, g, b) => (r, g, b),
                    other => panic!("role {role:?} is {other:?}, expected terminal-derived RGB"),
                };
                assert!(
                    contrast_ratio(c, p.bg) >= 4.5,
                    "role {role:?} {c:?} on bg {:?}: {:.2}",
                    p.bg,
                    contrast_ratio(c, p.bg)
                );
            }
        }
    }

    #[test]
    fn unreported_terminals_keep_their_ansi_colour_names() {
        // No OSC replies: roles stay named ANSI colours (the terminal's own
        // palette), never guessed RGB values.
        let mut p = dark();
        p.fg_real = false;
        p.bg_real = false;
        p.cyan_real = false;
        p.red_real = false;
        p.green_real = false;
        p.yellow_real = false;
        p.blue_real = false;
        p.magenta_real = false;
        let t = Theme::from_palette(p);
        assert_eq!(t.accent, Color::Cyan);
        assert_eq!(t.error, Color::Red);
        assert_eq!(t.success, Color::Green);
        assert_eq!(t.warning, Color::Yellow);
        assert_eq!(t.user, Color::Blue);
        assert_eq!(t.character, Color::Green);
        assert_eq!(t.fg, Color::Reset);
        assert_eq!(t.muted, Color::DarkGray);
        assert_eq!(t.surface, Color::Reset);
        assert_eq!(t.border_fg, Color::DarkGray);
    }

    #[test]
    fn macros_stay_readable_on_a_light_background() {
        let cyan = termcolors::palette().ansi_rgb(6);
        assert_eq!(readable_on(cyan, (0, 0, 0)), cyan);
        let dark = readable_on(cyan, (255, 255, 255));
        assert!(lum(dark) < lum(cyan));
        assert!(255.0 - lum(dark) >= MACRO_CONTRAST);
    }

    #[test]
    fn windows_leave_room_for_their_frame() {
        let t = Theme::default_theme();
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
