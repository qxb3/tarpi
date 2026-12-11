//! The look of the screens: colours, chrome and the small layout choices that
//! go with them.
//!
//! There are two themes, picked with `theme:` in `config.yaml` (or the
//! `/theme` command, which changes it for the current run):
//!
//! * [`Kind::Default`] - the screen tarpi has always had: cyan borders,
//!   inverted name badges, a boxed input field, and prose colours taken from
//!   the terminal's own theme (see `termcolors`).
//! * [`Kind::Modern`] - opencode's TUI, adapted. Your messages hang off a
//!   `┃` rail in a two-column gutter the character's messages share (their
//!   text is indented to the same column, with no marker); the composer is a
//!   solid, borderless panel with a `┃` rail beside the text, the mode as
//!   plain coloured text on its bottom row and the `SEND` label beside it on
//!   that row, in the accent colour; the session line (`/chat`, persona,
//!   model, version) sits under it with the chat totals, there being no title
//!   bar above.
//!   Dialogs and menus are solid, borderless panels. Its greys
//!   are shaded from the terminal's own background, and its colours are the
//!   terminal's palette (see `termcolors`), so it matches the terminal's theme.
//!
//! Everything the UI draws goes through [`Theme`] (or [`current`]), so a new
//! theme only has to fill in the same set of slots. Colours are semantic
//! (`accent`, `muted`, `primary`, ...) rather than "cyan" and "yellow", which
//! is what lets the Modern theme reuse the same components.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::BorderType;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::termcolors;

/// Which of the themes is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Default,
    Modern,
}

impl Kind {
    /// Every theme, in the order `/theme` cycles through them.
    pub const ALL: [Kind; 2] = [Kind::Default, Kind::Modern];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Default => "default",
            Kind::Modern => "modern",
        }
    }

    /// One line about the theme, for `/theme` and the help screen.
    pub fn about(self) -> &'static str {
        match self {
            Kind::Default => "cyan and badges, the screen tarpi has always had",
            Kind::Modern => "opencode's flat TUI: rails, panels, your terminal's colours",
        }
    }

    /// Read a theme name from the config or `/theme`. `opencode` is accepted
    /// as another name for the Modern theme.
    pub fn parse(name: &str) -> Option<Kind> {
        match name.trim().to_lowercase().as_str() {
            "default" => Some(Kind::Default),
            "modern" | "opencode" => Some(Kind::Modern),
            _ => None,
        }
    }

    /// The theme `/theme` switches to, in the order of [`Kind::ALL`].
    pub fn next(self) -> Kind {
        match self {
            Kind::Default => Kind::Modern,
            Kind::Modern => Kind::Default,
        }
    }
}

/// How the input box is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A border all the way around (the Default theme).
    Boxed,
    /// opencode's composer: a shaded, borderless panel with a meta row (the
    /// Modern theme).
    Composer,
}

impl Frame {
    /// Columns a boxed frame takes from the text (a composer is drawn by
    /// hand; use [`Theme::input_inner`]).
    pub fn cols(self) -> u16 {
        match self {
            Frame::Boxed => 2,
            Frame::Composer => 0,
        }
    }
}

/// How a message header shows the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    /// Black on white, bold (the Default theme).
    Badge,
    /// A rail (your messages) or two blank columns, and the plain name (the
    /// Modern theme).
    Plain,
}

/// How the buttons next to the input box are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buttons {
    /// Bordered, label on a coloured background.
    Boxed,
    /// A chip inside the composer's meta row.
    Flat,
}

/// Where the colours of the prose (`*narration*`, `"speech"`, `` `code` ``) come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prose {
    /// Derived from the terminal's own theme, so they match any terminal (see
    /// `termcolors`).
    Terminal,
    /// The theme's own colours.
    Fixed {
        narration: Color,
        speech: Color,
        /// `*narration*` inside `"speech"`, lifted so it stands out from the quote.
        narration_in_speech: Color,
    },
}

/// One theme: every slot the screens draw with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub kind: Kind,
    /// The agent colour: rails, focused fields, menu labels, the send chip.
    /// The terminal's blue in the Modern theme.
    pub accent: Color,
    /// The filled colour of a chosen row, the `●` marker, chips. The
    /// terminal's blue in the Modern theme.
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
    /// The `:` command line (the terminal's cyan in the Modern theme).
    pub info: Color,
    /// NORMAL mode, the alternate colour (the terminal's magenta in the
    /// Modern theme).
    pub special: Color,
    /// Text on a coloured background.
    pub badge_fg: Color,
    /// A filled badge (the Default title bar).
    pub badge_bg: Color,
    /// The shaded background of a dialog or the composer panel. Not used by
    /// the Default theme (which leaves the terminal's own background).
    pub panel_bg: Color,
    /// One step lighter than `panel_bg`: menus and selected option strips.
    pub element_bg: Color,
    /// One step lighter than `element_bg`: a selected row in the Modern
    /// theme (a quiet grey step, not a filled accent block). Unused by the
    /// Default theme, which reverses its selected rows.
    pub selected_bg: Color,
    pub prose: Prose,
    pub frame: Frame,
    pub border: BorderType,
    pub header: Header,
    /// The title bar starts with the version on a filled badge.
    pub badge_title: bool,
    pub buttons: Buttons,
    /// Windows are filled panels with a title row and no border.
    pub filled_windows: bool,
    /// The status row under the composer is opencode's row: the session line
    /// (which has no title bar above it) and the chat totals.
    pub hint_row: bool,
}

fn lum(c: termcolors::Rgb) -> f32 {
    0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32
}

/// The Modern theme's greys, shaded from the terminal's own background, so
/// the composer and the dialogs sit on it the way opencode's sit on its
/// `#0a0a0a`. The semantic colours are the terminal's palette (see
/// [`Theme::of`]).
fn modern_palette() -> (
    Color,
    Color,
    Color,
    Color,
    Color,
    Color,
    Color,
    Color,
    Color,
) {
    let p = termcolors::palette();
    let light = lum(p.bg) > 128.0;
    let toward: termcolors::Rgb = if light { (0, 0, 0) } else { (255, 255, 255) };
    // One clear step from the panel to the raised element, so a menu on
    // `element` still reads against a dialog's `panel` behind it.
    let panel = termcolors::mix(p.bg, toward, if light { 0.04 } else { 0.08 });
    let element = termcolors::mix(p.bg, toward, if light { 0.07 } else { 0.15 });
    let selected = termcolors::mix(p.bg, toward, if light { 0.11 } else { 0.23 });
    // The text greys step down from the foreground: `muted` is the secondary
    // voice (hints, counters), `soft` is text that is there but not read
    // (disabled values), `faint` is decoration only (dots, quiet borders).
    // Each sits far enough from the background to be told from the next.
    let muted = termcolors::mix(p.bg, p.fg, if light { 0.52 } else { 0.60 });
    let soft = termcolors::mix(p.bg, p.fg, if light { 0.38 } else { 0.40 });
    let faint = termcolors::mix(p.bg, p.fg, if light { 0.16 } else { 0.26 });
    let rgb = |c: termcolors::Rgb| Color::Rgb(c.0, c.1, c.2);
    (
        rgb(panel),
        rgb(element),
        rgb(selected),
        rgb(muted),
        rgb(soft),
        rgb(faint),
        // Speech keeps the terminal's yellow, as in the Default theme: it is
        // the cue that scans a roleplay reply. Narration is a neutral grey
        // between muted and soft; inside speech it is the yellow lifted
        // towards the foreground, so it stands out from the quote.
        p.ansi(3),
        rgb(mix_toward(p.ansi_rgb(3), p.fg, 0.35)),
        rgb(mix_toward(p.bg, p.fg, 0.60)),
    )
}

/// How far a macro's colour must be from the background's brightness, so it
/// does not wash out (the Default theme's cyan on a light terminal).
const MACRO_CONTRAST: f32 = 140.0;

/// How far an accent colour must stand from the background's brightness, so
/// a one-column rail or a panel title in it does not vanish (a terminal's
/// pure blue is very dark on a dark theme). Less than a macro needs, because
/// the accent also fills the selected rows: it should stay saturated.
const ACCENT_CONTRAST: f32 = 95.0;

/// `c` moved towards white (on a dark background) or black (on a light one)
/// until it stands at least [`MACRO_CONTRAST`] away from `bg`.
fn readable_on(c: termcolors::Rgb, bg: termcolors::Rgb) -> termcolors::Rgb {
    readable_on_with(c, bg, MACRO_CONTRAST)
}

/// [`readable_on`], with the distance from `bg` asked for.
fn readable_on_with(c: termcolors::Rgb, bg: termcolors::Rgb, need: f32) -> termcolors::Rgb {
    let lc = lum(c);
    let lb = lum(bg);
    if (lc - lb).abs() >= need {
        return c;
    }
    if lb > 128.0 {
        let target = (lb - need).max(0.0);
        if lc <= target {
            return c;
        }
        let t = (1.0 - target / lc).clamp(0.0, 1.0);
        termcolors::mix(c, (0, 0, 0), t)
    } else {
        let target = (lb + need).min(255.0);
        if lc >= target {
            return c;
        }
        let t = ((target - lc) / (255.0 - lc.min(254.0))).clamp(0.0, 1.0);
        termcolors::mix(c, (255, 255, 255), t)
    }
}

/// Black or white text, whichever reads on `c` (a filled chip, a chosen row).
fn on_color(c: termcolors::Rgb) -> Color {
    if lum(c) > 150.0 {
        Color::Rgb(10, 10, 10)
    } else {
        Color::Rgb(250, 250, 250)
    }
}

/// `a` pulled `t` of the way to `b` (a small helper for the palettes above).
fn mix_toward(a: termcolors::Rgb, b: termcolors::Rgb, t: f32) -> termcolors::Rgb {
    termcolors::mix(a, b, t)
}

impl Theme {
    /// The theme of a kind: the whole "look" in one place.
    pub fn of(kind: Kind) -> Theme {
        match kind {
            Kind::Default => Theme {
                kind,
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
                panel_bg: Color::Reset,
                element_bg: Color::Reset,
                selected_bg: Color::Reset,
                prose: Prose::Terminal,
                frame: Frame::Boxed,
                border: BorderType::Plain,
                header: Header::Badge,
                badge_title: true,
                buttons: Buttons::Boxed,
                filled_windows: false,
                hint_row: false,
            },
            Kind::Modern => {
                let (
                    panel_bg,
                    element_bg,
                    selected_bg,
                    muted,
                    soft,
                    faint,
                    speech,
                    nr_in_speech,
                    narration,
                ) = modern_palette();
                // The colours are the terminal's own palette, so the screens
                // match the rest of the terminal's theme: blue accent and
                // highlights, magenta NORMAL mode, and its red/green/yellow/
                // cyan for errors, success, warnings and the `:` line. The
                // blue is lifted towards white or black when the terminal's
                // own would vanish on its background (pure blue on black);
                // it stays the terminal's blue everywhere it already reads.
                let p = termcolors::palette();
                let accent_rgb = readable_on_with(p.ansi_rgb(4), p.bg, ACCENT_CONTRAST);
                let accent = Color::Rgb(accent_rgb.0, accent_rgb.1, accent_rgb.2);
                let primary = accent;
                let special = p.ansi(5);
                let error = p.ansi(1);
                let warning = p.ansi(3);
                let success = p.ansi(2);
                let info = p.ansi(6);
                Theme {
                    kind,
                    accent,
                    primary,
                    fg: Color::Reset,
                    muted,
                    faint,
                    soft,
                    error,
                    success,
                    warning,
                    info,
                    special,
                    badge_fg: on_color(accent_rgb),
                    badge_bg: primary,
                    panel_bg,
                    element_bg,
                    selected_bg,
                    prose: Prose::Fixed {
                        narration,
                        speech,
                        narration_in_speech: nr_in_speech,
                    },
                    frame: Frame::Composer,
                    border: BorderType::Plain,
                    header: Header::Plain,
                    badge_title: false,
                    buttons: Buttons::Flat,
                    filled_windows: true,
                    hint_row: true,
                }
            }
        }
    }

    /// The theme the screens draw with right now.
    pub fn current() -> Theme {
        Theme::of(current_kind())
    }

    pub fn is_modern(&self) -> bool {
        self.kind == Kind::Modern
    }

    // ---- the input box -------------------------------------------------

    /// Where the text of the input goes and how much room it has, inside the
    /// input area the screen laid out.
    pub fn input_inner(&self, area: Rect) -> Rect {
        match self.frame {
            Frame::Boxed => Rect::new(
                area.x + 1,
                area.y + 1,
                area.width.saturating_sub(2),
                area.height.saturating_sub(2),
            ),
            // Inside the two-column padding, above the meta row.
            Frame::Composer => Rect::new(
                area.x + 2,
                area.y,
                area.width.saturating_sub(4),
                area.height
                    .saturating_sub(self.composer_chrome())
                    .max(1),
            ),
        }
    }

    /// Rows a window's own frame takes around its content: a border all
    /// around in the Default theme, or a padding row under the title and the
    /// hint row in the Modern theme (a second padding row when the window has
    /// no hints).
    pub fn window_chrome(&self, title: bool, hint: bool) -> u16 {
        match self.frame {
            Frame::Boxed => 2,
            Frame::Composer => {
                u16::from(title) + u16::from(hint) + if hint { 1 } else { 2 }
            }
        }
    }

    /// Rows the composer adds around the text: the footer band under it (a
    /// blank row, the badge's row and one row of padding under it). On a tall
    /// terminal the components also leave a row of padding above the text.
    pub fn composer_chrome(&self) -> u16 {
        match self.frame {
            Frame::Boxed => 2,
            Frame::Composer => 3,
        }
    }

    // ---- prose ---------------------------------------------------------

    /// Colour of `*narration*` and `"speech"`, or `None` for plain text
    /// (which keeps the terminal's own colour). `quote_outer` says which of
    /// the two was opened first when both are active.
    pub fn prose_color(&self, italic: bool, quote: bool, quote_outer: bool) -> Option<Color> {
        match self.prose {
            Prose::Terminal => termcolors::palette().prose_color(italic, quote, quote_outer),
            Prose::Fixed {
                narration,
                speech,
                narration_in_speech,
            } => match (italic, quote) {
                (false, false) => None,
                (true, false) => Some(narration),
                (false, true) => Some(speech),
                (true, true) => Some(if quote_outer {
                    narration_in_speech
                } else {
                    speech
                }),
            },
        }
    }

    /// Background of `` `code` ``: the terminal's background, nudged.
    pub fn code_bg(&self) -> Color {
        termcolors::palette().code_bg()
    }

    /// The underline of a misspelled word.
    pub fn spell_color(&self) -> Color {
        match self.kind {
            Kind::Default => termcolors::palette().red_color(),
            Kind::Modern => self.error,
        }
    }

    // ---- reusable styles -----------------------------------------------

    pub fn muted_style(&self) -> Style {
        Style::default().fg(self.muted)
    }

    /// A `{{macro}}` template placeholder in prose and the editors: a
    /// foreground colour of its own, away from the text around it. It is the
    /// theme's primary, moved towards black or white when that would wash out
    /// on the terminal's background (the Default theme's cyan on a light
    /// terminal), so it reads in every theme.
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

    /// A row highlighted by the keyboard in a menu. The Default theme fills
    /// it with the primary colour and writes near-black on it. The Modern
    /// theme keeps the fill quiet — one grey step above the panel — and lets
    /// the accent text carry the selection, so a menu is a grey list with one
    /// lit row, not a saturated block.
    pub fn menu_selected(&self) -> Style {
        match self.kind {
            Kind::Default => Style::default()
                .fg(self.badge_fg)
                .bg(self.primary)
                .add_modifier(Modifier::BOLD),
            Kind::Modern => Style::default()
                .fg(self.accent)
                .bg(self.selected_bg)
                .add_modifier(Modifier::BOLD),
        }
    }

    /// A row highlighted in a list or a text selection.
    pub fn highlight(&self) -> Style {
        match self.kind {
            Kind::Default => Style::default().add_modifier(Modifier::REVERSED),
            Kind::Modern => Style::default()
                .fg(self.fg)
                .bg(self.selected_bg)
                .add_modifier(Modifier::BOLD),
        }
    }

    /// The name in a message header (the marker and rail are drawn apart).
    pub fn name_style(&self, _is_user: bool, editing: bool) -> Style {
        let mut style = match self.header {
            Header::Badge => Style::default()
                .fg(self.badge_fg)
                .bg(self.badge_bg)
                .add_modifier(Modifier::BOLD),
            Header::Plain => Style::default().fg(self.fg).add_modifier(Modifier::BOLD),
        };
        if editing {
            style = match self.kind {
                Kind::Default => style.add_modifier(Modifier::REVERSED),
                Kind::Modern => style.add_modifier(Modifier::UNDERLINED),
            };
        }
        style
    }

    // ---- widgets -------------------------------------------------------

    /// The border of a boxed window: the accent when it has the focus, quiet otherwise.
    pub fn window_border(&self, focused: bool) -> Style {
        if focused {
            Style::default().fg(self.accent)
        } else if self.is_modern() {
            Style::default().fg(self.faint)
        } else {
            Style::default().fg(self.muted)
        }
    }

    /// The line of keys on the bottom edge of a window: plain in the Default
    /// theme (which only ever had plain hints there), quiet in the Modern one.
    pub fn hint_style(&self) -> Style {
        match self.kind {
            Kind::Default => Style::default(),
            Kind::Modern => Style::default().fg(self.muted),
        }
    }

    /// The Cancel button of a form: a grey block (Default), or a quiet chip (Modern).
    pub fn secondary_button(&self) -> Style {
        match self.kind {
            Kind::Default => Style::default().fg(Color::White).bg(Color::DarkGray),
            Kind::Modern => Style::default().fg(self.muted).bg(self.element_bg),
        }
    }

    /// The colour of a button: modern buttons are filled with it.
    pub fn button_style(&self, color: Color) -> Style {
        Style::default()
            .fg(self.badge_fg)
            .bg(color)
            .add_modifier(Modifier::BOLD)
    }
}

// ---------------------------------------------------------- the live theme

static KIND: AtomicU8 = AtomicU8::new(0);

pub fn current_kind() -> Kind {
    if KIND.load(Ordering::Relaxed) == 1 {
        Kind::Modern
    } else {
        Kind::Default
    }
}

pub fn set(kind: Kind) {
    KIND.store(
        match kind {
            Kind::Default => 0,
            Kind::Modern => 1,
        },
        Ordering::Relaxed,
    );
}

/// The theme the next frame draws with.
pub fn current() -> Theme {
    Theme::current()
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
    fn names_round_trip() {
        for k in Kind::ALL {
            assert_eq!(Kind::parse(k.name()), Some(k));
        }
        assert_eq!(Kind::parse(" MODERN "), Some(Kind::Modern));
        assert_eq!(Kind::parse("opencode"), Some(Kind::Modern));
        assert_eq!(Kind::parse("noir"), None);
        assert_eq!(Kind::parse(""), None);
    }

    #[test]
    fn theme_cycles_through_all_of_them() {
        let mut k = Kind::Default;
        let mut seen = vec![k];
        for _ in 1..Kind::ALL.len() {
            k = k.next();
            seen.push(k);
        }
        assert_eq!(seen, Kind::ALL.to_vec());
        assert_eq!(k.next(), Kind::Default);
    }

    #[test]
    fn default_theme_keeps_the_old_look() {
        let t = Theme::of(Kind::Default);
        assert_eq!(t.accent, Color::Cyan);
        assert_eq!(t.badge_bg, Color::Rgb(255, 255, 255));
        assert_eq!(t.badge_fg, Color::Black);
        assert_eq!(t.frame, Frame::Boxed);
        assert_eq!(t.header, Header::Badge);
        assert!(t.badge_title);
        assert_eq!(t.buttons, Buttons::Boxed);
        assert!(!t.filled_windows && !t.hint_row);
        // The prose colours still follow the terminal.
        assert_eq!(t.prose, Prose::Terminal);
    }

    #[test]
    fn modern_theme_is_opencode_chrome() {
        let t = Theme::of(Kind::Modern);
        assert_eq!(t.frame, Frame::Composer);
        assert_eq!(t.header, Header::Plain);
        assert!(!t.badge_title);
        assert_eq!(t.buttons, Buttons::Flat);
        assert!(t.filled_windows && t.hint_row);
        assert!(matches!(t.prose, Prose::Fixed { .. }));
        let p = termcolors::palette();
        // Narration is a neutral grey, speech is the terminal's yellow (the
        // Default theme's cue, kept), and speech nested in narration is the
        // plain speech colour.
        let narration = t.prose_color(true, false, false).unwrap();
        let speech = t.prose_color(false, true, false).unwrap();
        assert_ne!(narration, speech);
        assert_eq!(speech, p.ansi(3));
        assert_eq!(t.prose_color(true, true, false), Some(speech));
        // The grey text steps down faint < soft < muted, each nearer the
        // background than the one above.
        let dist = |c: Color| match c {
            Color::Rgb(r, g, b) => (lum((r, g, b)) - lum(p.bg)).abs(),
            _ => panic!("modern greys are RGB"),
        };
        assert!(dist(t.faint) < dist(t.soft));
        assert!(dist(t.soft) < dist(t.muted));
        assert!(t.panel_bg != Color::Reset && t.element_bg != Color::Reset);
        // The shaded steps climb panel < element < selected.
        assert!(dist(t.panel_bg) < dist(t.element_bg));
        assert!(dist(t.element_bg) < dist(t.selected_bg));
        // The shaded panels sit between the terminal's background and its text.
        assert_ne!(t.panel_bg, t.element_bg);
        assert_ne!(t.panel_bg, Color::Reset);
        // The colours are the terminal's own palette: the blue is the
        // terminal's, lifted only until it reads on the background.
        let lifted = readable_on_with(p.ansi_rgb(4), p.bg, ACCENT_CONTRAST);
        assert_eq!(t.accent, Color::Rgb(lifted.0, lifted.1, lifted.2));
        assert_eq!(t.primary, t.accent);
        assert!(
            (lum(lifted) - lum(p.bg)).abs() >= ACCENT_CONTRAST,
            "the accent stands off the background"
        );
        assert_eq!(t.special, p.ansi(5));
        assert_eq!(t.error, p.ansi(1));
        assert_eq!(t.warning, p.ansi(3));
        assert_eq!(t.success, p.ansi(2));
        assert_eq!(t.info, p.ansi(6));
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
        let modern = Theme::of(Kind::Modern);
        // A title, a hint and a padding row under the title.
        assert_eq!(modern.window_chrome(true, true), 3);
        // No title, or no hint: the same three rows, with padding instead.
        assert_eq!(modern.window_chrome(false, true), 2);
        assert_eq!(modern.window_chrome(false, false), 2);
        // The Default theme has a border all around.
        assert_eq!(Theme::of(Kind::Default).window_chrome(true, true), 2);
    }

    #[test]
    fn composer_leaves_room_for_its_chrome() {
        let t = Theme::of(Kind::Modern);
        // A blank row, the send row and one padding row under it.
        assert_eq!(t.composer_chrome(), 3);
        let area = Rect::new(0, 0, 20, 7);
        let inner = t.input_inner(area);
        assert_eq!(inner.x, 2);
        assert_eq!(inner.y, 0);
        assert_eq!(inner.width, 16);
        assert_eq!(inner.height, 4);
    }
}
