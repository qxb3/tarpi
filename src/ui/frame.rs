//! What one render pass measured, returned to `App` instead of mutating it
//! while drawing.

use ratatui::layout::Rect;

use crate::app::Layout;
use crate::cardedit::Hit;

/// Complete output of one frame: the measured screen layout, any view
/// adjustment (scroll/reveal), and the measured geometry of the active modal.
#[derive(Debug, Clone)]
pub struct FrameLayout {
    pub layout: Layout,
    pub scroll: usize,
    pub reveal_consumed: bool,
    pub modal: ModalRender,
    /// Click targets of the inline `ask` prompt, when one replaced the box.
    pub ask: AskBoxRender,
}

impl Default for FrameLayout {
    fn default() -> Self {
        FrameLayout {
            layout: Layout::default(),
            scroll: 0,
            reveal_consumed: false,
            modal: ModalRender::None,
            ask: AskBoxRender::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AskBoxRender {
    /// `(screen rect, item index)` of each visible choice / custom row.
    pub rows: Vec<(Rect, usize)>,
}

/// Render-only measurements for the window on top.
#[derive(Debug, Clone, Default)]
pub enum ModalRender {
    #[default]
    None,
    Card(CardRender),
    Picker(PickerRender),
    Prompt(PromptRender),
    PosEdit(PosEditRender),
    Search(SearchRender),
    ImportAsk(AskRender),
    LoreAsk(AskRender),
    GreetAsk(AskRender),
    GreetEdit(GreetEditRender),
    Image(ImageRender),
}

#[derive(Debug, Clone, Default)]
pub struct CardRender {
    pub text_w: usize,
    pub view_w: usize,
    pub hscroll: usize,
    pub text_x: u16,
    pub view_h: usize,
    pub scroll: usize,
    pub cursor_xy: Option<(u16, u16)>,
    pub cancel_btn: Rect,
    pub save_btn: Rect,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, Default)]
pub struct PickerRender {
    pub window: Rect,
    pub rows: Rect,
    pub page: usize,
    pub sel: usize,
    pub first: usize,
}

#[derive(Debug, Clone, Default)]
pub struct PromptRender {
    pub wrapped: Vec<String>,
    pub wrapped_w: usize,
    pub page: usize,
    pub scroll: usize,
}

#[derive(Debug, Clone, Default)]
pub struct PresetRender {
    pub page: usize,
    pub sel: usize,
    pub scroll: usize,
    pub rows_rect: Rect,
    pub filter_rect: Rect,
}

#[derive(Debug, Clone, Default)]
pub struct PosEditRender {
    pub window: Rect,
    pub rows_area: Rect,
}

#[derive(Debug, Clone, Default)]
pub struct SearchRender {
    pub rows: Rect,
    pub first: usize,
    pub page: usize,
    pub sel: usize,
    pub query_area: Rect,
}

#[derive(Debug, Clone, Default)]
pub struct AskRender {
    pub window: Rect,
    pub yes_area: Rect,
    pub no_area: Rect,
}

#[derive(Debug, Clone, Default)]
pub struct GreetEditRender {
    pub window: Rect,
    pub save_area: Rect,
    pub cancel_area: Rect,
    pub scroll: usize,
    pub hscroll: usize,
    pub text_w: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ImageRender {
    pub want: Option<Rect>,
}
