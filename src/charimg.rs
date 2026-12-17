//! `/char-img`: the character card's picture in a square window.
//!
//! The picture is the card PNG itself, read from the characters folder and
//! decoded through the shared [`crate::inlineimg::LoadedImage`] (the same
//! bounded image layer the inline chat renderer uses). Half-block cells
//! (`▀`, the top pixel as foreground and the bottom pixel as background)
//! work in any truecolor terminal, over SSH and in Termux; graphics terminals
//! get full-resolution Kitty / iTerm2 / Sixel output through
//! [`crate::imgproto`]. State lives in `App::image_modal`, drawing in
//! `ui::draw_image_modal`.

use std::sync::Arc;

use anyhow::{Context, Result};
use ratatui::layout::Rect;
use ratatui::style::Color;

pub use crate::imgproto::{detect, Proto, KITTY_DELETE};
use crate::inlineimg::LoadedImage;

pub struct ImageModal {
    pub title: String,
    pub proto: Proto,
    /// Set by the drawing code each frame: where the picture goes (graphics only).
    pub want: Option<Rect>,
    /// Where the picture was last sent to the terminal.
    pub placed: Option<Rect>,
    image: Arc<LoadedImage>,
}

impl ImageModal {
    /// Decode a PNG / JPEG / WebP. Transparent areas are put on black.
    pub fn new(title: &str, bytes: &[u8]) -> Result<ImageModal> {
        let image = crate::inlineimg::decode_bytes(title.to_string(), bytes)
            .map_err(anyhow::Error::msg)
            .context("could not read the card image")?;
        Ok(ImageModal::from_loaded(title, Arc::new(image)))
    }

    /// Show an already-loaded picture (used when a chat image is clicked).
    pub fn from_loaded(title: &str, image: Arc<LoadedImage>) -> ImageModal {
        ImageModal {
            title: title.to_string(),
            proto: detect(),
            want: None,
            placed: None,
            image,
        }
    }

    /// Half-block cells for a `cols` x `rows` cell canvas: the picture is
    /// fitted with its aspect ratio kept, centred on black. Shared and cached
    /// by [`LoadedImage`].
    pub fn block_cells(&self, cols: u32, rows: u32) -> Arc<Vec<Vec<(Color, Color)>>> {
        self.image.centered_blocks(cols, rows, true)
    }

    /// Whether the terminal itself draws the picture.
    pub fn is_graphics(&self) -> bool {
        matches!(self.proto, Proto::Kitty | Proto::Iterm | Proto::Sixel)
    }

    /// The part of `inner` (cells) the picture covers when drawn by a
    /// graphics protocol: its aspect ratio kept, centred.
    pub fn fit(&self, inner: Rect) -> Rect {
        let (iw, ih) = self.image.dimensions();
        let (cols, rows) = crate::inlineimg::fit_cells(
            iw,
            ih,
            inner.width as u32,
            inner.height as u32,
            true,
        );
        let cols = cols.min(inner.width);
        let rows = rows.min(inner.height);
        Rect::new(
            inner.x + (inner.width - cols) / 2,
            inner.y + (inner.height - rows) / 2,
            cols,
            rows,
        )
    }

    /// Terminal bytes that draw the picture over the cells of `r`.
    pub fn escape(&self, r: Rect) -> Vec<u8> {
        self.image.escape_at(self.proto, r, 1).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([(x * 20) as u8, (y * 20) as u8, 90]);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Png,
            )
            .unwrap();
        out
    }

    #[test]
    fn modal_rows_share_the_bounded_image_layer() {
        let bytes = png(8, 4);
        let m = ImageModal::new("card", &bytes).unwrap();
        assert_eq!(m.image.dimensions(), (8, 4));
        let cells = m.block_cells(12, 6);
        // Full canvas: 12 columns x 6 rows, picture centred (black bars).
        assert_eq!(cells.len(), 6);
        assert_eq!(cells[0].len(), 12);
        assert_eq!(cells[0][0], (Color::Rgb(0, 0, 0), Color::Rgb(0, 0, 0)));
        assert!(!m.is_graphics() || !m.escape(Rect::new(0, 0, 4, 2)).is_empty());
    }
}
