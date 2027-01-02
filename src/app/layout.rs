//! What the last draw measured.
//!
//! **Contract:** `ui::draw` never writes this value. It returns a
//! `ui::FrameLayout` carrying a new `Layout`; `App::apply_frame` is the only
//! place that stores it here. Input handlers read the applied layout to know
//! what was where, and the renderer reads the previous layout to keep the
//! view still while text is added below it. They are not chat state: nothing
//! here is saved, synced or sent, and every field is overwritten on the next
//! applied frame.

use ratatui::layout::Rect;

#[derive(Debug, Clone)]
pub struct Layout {
    /// The full transcript hit area (clicks, wheel, swipe).
    pub msg_area: Rect,
    /// Screen column where the centered transcript text starts (swipe/branch
    /// counters are measured from here).
    pub msg_text_x: u16,
    /// The "send" button, while the box shows one.
    pub send_btn: Rect,
    /// The extra "Card save" button, while a card greeting is edited.
    pub card_btn: Rect,
    /// The input box, border included.
    pub input_area: Rect,
    /// Where the text itself starts inside the input box.
    pub input_text_area: Rect,
    /// The attachment strip at the top of the composer (empty when none).
    pub attachment_area: Rect,
    /// Clickable attachment chips `(rect, index)` at the last draw.
    pub attachment_hits: Vec<(Rect, usize)>,
    /// The completion menu, border included (empty when it is shut).
    pub comp_area: Rect,
    /// The spelling menu, border included (empty when it is shut).
    pub spell_area: Rect,
    /// Where the "↓ n lines below" indicator was drawn.
    pub scroll_below_area: Rect,
    /// `(screen row, index)` of each spelling-menu entry.
    pub spell_rows: Vec<(u16, usize)>,
    /// `(screen row, command)` of each completion-menu entry.
    pub comp_rows: Vec<(u16, String)>,
    /// `(slot key, rect)` of plugin `title.left` slots on the header row.
    pub title_slots: Vec<(String, Rect)>,
    /// `(screen row, index)` of each `/import` path-menu entry.
    pub path_rows: Vec<(u16, usize)>,
    /// `(message index, first line, end line)` of every drawn message.
    pub line_map: Vec<(usize, usize, usize)>,
    /// Text rows of the chat visible at the last draw.
    pub viewport_h: usize,
    /// Chat lines at the last draw, to keep the view in place as text is
    /// added below it.
    pub last_total: usize,
    /// Inline-image load generation at the last draw. A change means an
    /// image just rendered, so its height change must not scroll the view.
    pub last_image_gen: u64,
    /// First visible line of the help window (the renderer keeps it in range).
    pub help_scroll: usize,
    /// Text rows the help window shows (PgUp / PgDn).
    pub help_page: usize,
    /// The help search line at the last draw, for mouse taps.
    pub help_query_area: Rect,
    /// `(total text rows, visible text rows)` of the input box.
    pub input_rows: (usize, usize),
    /// First text row the input box shows.
    pub input_first_row: usize,
    /// Width of the input box's text area.
    pub input_w: usize,
    /// First chat line drawn (the chat's scroll offset in lines).
    pub view_start: usize,
    /// Inline pictures the visible chat wants a graphics protocol to draw.
    pub inline_images: Vec<crate::inlineimg::ImagePlacement>,
    /// Clickable rectangles of visible inline pictures (both protocols, so
    /// half-block images open in the picture window too).
    pub image_hits: Vec<crate::inlineimg::ImageHit>,
}

impl Default for Layout {
    /// The values a screen starts with, before the first draw: a 20-row chat,
    /// a 60-column input box and a 10-row help page (what `App::new` used to
    /// hard-code on its own fields).
    fn default() -> Layout {
        Layout {
            msg_area: Rect::default(),
            msg_text_x: 0,
            send_btn: Rect::default(),
            card_btn: Rect::default(),
            input_area: Rect::default(),
            input_text_area: Rect::default(),
            attachment_area: Rect::default(),
            attachment_hits: Vec::new(),
            comp_area: Rect::default(),
            spell_area: Rect::default(),
            scroll_below_area: Rect::default(),
            spell_rows: Vec::new(),
            comp_rows: Vec::new(),
            title_slots: Vec::new(),
            path_rows: Vec::new(),
            line_map: Vec::new(),
            viewport_h: 20,
            last_total: 0,
            last_image_gen: 0,
            help_scroll: 0,
            help_page: 10,
            help_query_area: Rect::default(),
            input_rows: (0, 0),
            input_first_row: 0,
            input_w: 60,
            view_start: 0,
            inline_images: Vec::new(),
            image_hits: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_layout_has_the_starting_sizes() {
        let l = Layout::default();
        assert_eq!(l.viewport_h, 20);
        assert_eq!(l.help_page, 10);
        assert_eq!(l.input_w, 60);
        assert!(l.line_map.is_empty());
        assert_eq!(l.msg_area, Rect::default());
    }
}
