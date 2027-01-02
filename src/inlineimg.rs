//! Images embedded in chat HTML / Markdown (`<img src=...>` and
//! `![alt](url)`).
//!
//! The renderer is deliberately small and fast:
//! - pictures are decoded off the UI thread, once, into a bounded cache
//!   (source bytes, dimensions and decoded pixels are capped);
//! - the source may be an `http(s)` URL, a `data:` URI, a `file://` URL or a
//!   local path;
//! - a terminal protocol payload is encoded lazily, only when the picture is
//!   visible, and cached per size;
//! - Block-protocol pictures are rendered as half-block cells and cached as a
//!   colour grid, so rebuilding the chat frame does not resize or decode
//!   anything;
//! - the universal half-block fallback works in every terminal, including
//!   tmux, SSH and Termux.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use image::{imageops::FilterType, RgbImage};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::imgproto::{self, Proto, SourceRect};

/// Standalone line marker used between the markup parser and the chat
/// layout; it is never shown on screen.
pub const IMAGE_MARKER: char = '\u{FFFC}';

/// Tallest inline picture, in terminal rows.
pub const MAX_IMAGE_ROWS: u32 = 20;

/// Bounds that keep a chat full of pictures lightweight.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
const MAX_SOURCE_DIM: u32 = 8192;
const MAX_STORED_DIM: u32 = 640;
const MAX_CACHE_IMAGES: usize = 32;
const MAX_SIZES_PER_IMAGE: usize = 4;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// One image element found in a message.
#[derive(Clone, Debug, Default)]
pub struct ImageSpec {
    pub src: String,
    pub alt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl ImageSpec {
    pub fn label(&self) -> &str {
        let alt = self.alt.trim();
        if alt.is_empty() {
            "image"
        } else {
            alt
        }
    }
}

/// A picture reserved in the chat transcript for a graphics protocol: the
/// lines for it are blank and the terminal draws over them after the frame.
#[derive(Clone, Debug)]
pub struct ImageSlot {
    /// Line index inside the built message, counted from its header.
    pub line: usize,
    pub key: String,
    pub title: String,
    pub cols: u16,
    pub rows: u16,
    /// Extra left indent (blockquote/list prefixes), in columns.
    pub indent: u16,
    /// `true`: blank rows to be covered by a terminal graphics protocol;
    /// `false`: the half-block cells are already in the text lines.
    pub graphic: bool,
}

/// Where the terminal should draw one inline picture, in screen cells.
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePlacement {
    pub rect: Rect,
    pub key: String,
    /// Set when the viewport clips the picture: `(first visible row,
    /// total rows)`. The terminal draws only that source slice.
    pub crop: Option<(u16, u16)>,
}

/// A visible inline picture's clickable screen rectangle.
#[derive(Clone, Debug)]
pub struct ImageHit {
    pub rect: Rect,
    pub key: String,
    pub title: String,
}

/// Row spans of `rect` not covered by any obstacle that overlaps it
/// horizontally. Obstacles come from higher UI layers (menus): a row they
/// overlap is hidden for the whole picture so the terminal's graphics layer
/// never paints over an overlay.
fn visible_row_spans(rect: Rect, obstacles: &[Rect]) -> Vec<(u16, u16)> {
    if rect.width == 0 || rect.height == 0 {
        return Vec::new();
    }
    let rect_bottom = rect.y.saturating_add(rect.height);
    let rect_right = rect.x.saturating_add(rect.width);
    let mut blocked: Vec<(u16, u16)> = obstacles
        .iter()
        .filter_map(|o| {
            if o.width == 0 || o.height == 0 {
                return None;
            }
            let overlaps_x = o.x < rect_right && rect.x < o.x.saturating_add(o.width);
            if !overlaps_x {
                return None;
            }
            let y0 = rect.y.max(o.y);
            let y1 = rect_bottom.min(o.y.saturating_add(o.height));
            (y0 < y1).then_some((y0, y1))
        })
        .collect();
    if blocked.is_empty() {
        return vec![(rect.y, rect_bottom)];
    }
    blocked.sort_unstable();
    let mut merged: Vec<(u16, u16)> = Vec::new();
    for (a, b) in blocked {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    let mut spans = Vec::new();
    let mut cursor = rect.y;
    for (a, b) in merged {
        if cursor < a {
            spans.push((cursor, a));
        }
        cursor = cursor.max(b);
    }
    if cursor < rect_bottom {
        spans.push((cursor, rect_bottom));
    }
    spans
}

/// Trim inline graphics placements against higher-layer rectangles (the
/// command and spelling menus), splitting or cropping pictures that would
/// otherwise be drawn by the terminal above them.
pub fn clip_placements(placements: Vec<ImagePlacement>, obstacles: &[Rect]) -> Vec<ImagePlacement> {
    if obstacles.iter().all(|r| r.width == 0 || r.height == 0) {
        return placements;
    }
    let mut out = Vec::with_capacity(placements.len());
    for p in placements {
        let full = p.rect.y + p.rect.height;
        for (y0, y1) in visible_row_spans(p.rect, obstacles) {
            let h = y1 - y0;
            if y0 == p.rect.y && y1 == full {
                out.push(p.clone());
                continue;
            }
            let (base_top, total) = match p.crop {
                Some((top, total)) => (top, total),
                None => (0, p.rect.height),
            };
            let top = base_top + (y0 - p.rect.y);
            let crop = if top == 0 && h == total {
                None
            } else {
                Some((top, total))
            };
            out.push(ImagePlacement {
                rect: Rect::new(p.rect.x, y0, p.rect.width, h),
                key: p.key.clone(),
                crop,
            });
        }
    }
    out
}

/// Trim image click targets the same way placements are trimmed, so a click
/// on a menu row never falls through to a hidden picture.
pub fn clip_hits(hits: Vec<ImageHit>, obstacles: &[Rect]) -> Vec<ImageHit> {
    if obstacles.iter().all(|r| r.width == 0 || r.height == 0) {
        return hits;
    }
    let mut out = Vec::with_capacity(hits.len());
    for hit in hits {
        for (y0, y1) in visible_row_spans(hit.rect, obstacles) {
            out.push(ImageHit {
                rect: Rect::new(hit.rect.x, y0, hit.rect.width, y1 - y0),
                key: hit.key.clone(),
                title: hit.title.clone(),
            });
        }
    }
    out
}

/// What the chat layout should put in place of one `<img>`.
pub enum BlockRender {
    /// Pending / failed image: keep the alt text.
    Text(String),
    /// Half-block cells: `(top pixel, bottom pixel)` per column.
    Pixels {
        cells: Arc<Vec<Vec<(Color, Color)>>>,
    },
    /// Blank rows; the terminal draws the picture over them.
    Graphic { cols: u16, rows: u16, key: String },
}

pub fn marker_line(style: Style) -> Vec<(char, Style)> {
    vec![(IMAGE_MARKER, style)]
}

pub fn marker_index(line: &[(char, Style)]) -> Option<usize> {
    line.iter().position(|(c, _)| *c == IMAGE_MARKER)
}

#[cfg(test)]
pub fn is_marker_line(line: &[(char, Style)]) -> bool {
    marker_index(line).is_some()
}

#[derive(Clone)]
pub enum Status {
    Ready(Arc<LoadedImage>),
    Loading,
    Failed,
}

enum EntryState {
    Loading(Instant),
    Ready(Arc<LoadedImage>),
    Failed,
}

struct Entry {
    state: Mutex<EntryState>,
}

#[derive(Clone, Debug)]
pub struct ImageRequest {
    pub key: String,
    pub src: String,
}

struct Registry {
    entries: HashMap<String, Arc<Entry>>,
    order: VecDeque<String>,
    pending: VecDeque<ImageRequest>,
}

fn registry() -> &'static RwLock<Registry> {
    static REG: OnceLock<RwLock<Registry>> = OnceLock::new();
    REG.get_or_init(|| {
        RwLock::new(Registry {
            entries: HashMap::new(),
            order: VecDeque::new(),
            pending: VecDeque::new(),
        })
    })
}

/// Trim the registry to [`MAX_CACHE_IMAGES`], skipping entries that are still
/// loading. A loading entry at the front must not stop eviction of every
/// settled entry behind it: a picture the user scrolled away from can stay
/// loading forever, and blocking eviction there leaks the whole cache.
fn evict_settled(reg: &mut Registry) {
    while reg.order.len() > MAX_CACHE_IMAGES {
        let pos = reg.order.iter().position(|key| match reg.entries.get(key) {
            Some(entry) => !matches!(
                *entry.state.lock().unwrap_or_else(|e| e.into_inner()),
                EntryState::Loading(_)
            ),
            None => true,
        });
        let Some(pos) = pos else {
            break;
        };
        let Some(oldest) = reg.order.remove(pos) else {
            break;
        };
        reg.entries.remove(&oldest);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SizeKey {
    max_pw: u32,
    max_ph: u32,
    center: bool,
    upscale: bool,
    res: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct EscapeKey {
    proto: u8,
    cols: u16,
    rows: u16,
    cw: u32,
    ch: u32,
    placement: u32,
    source: Option<SourceRect>,
    res: u8,
}

type BlockCache = VecDeque<(SizeKey, Arc<Vec<Vec<(Color, Color)>>>)>;

/// A decoded, bounded picture shared by every message that references it.
pub struct LoadedImage {
    key: String,
    png: Vec<u8>,
    rgb: RgbImage,
    blocks: Mutex<BlockCache>,
    escapes: Mutex<VecDeque<(EscapeKey, Arc<Vec<u8>>)>>,
    kitty_upload: Mutex<HashMap<u8, Arc<Vec<u8>>>>,
}

impl LoadedImage {
    fn cell_color(p: &image::Rgb<u8>) -> Color {
        Color::Rgb(p[0], p[1], p[2])
    }

    /// Half-block grid fitted inside a pixel box. With `center`, the picture
    /// is centred on a black canvas of exactly `max_pw` x `max_ph` pixels
    /// (the `/char-img` square window); without it the grid shrinks to the
    /// picture's own fitted size (inline chat images). `res` lowers the
    /// sampling resolution while keeping the rendered cell size unchanged.
    fn half_blocks(
        &self,
        max_pw: u32,
        max_ph: u32,
        center: bool,
        upscale: bool,
        res: u8,
    ) -> Arc<Vec<Vec<(Color, Color)>>> {
        let key = SizeKey {
            max_pw: max_pw.max(1),
            max_ph: max_ph.max(2),
            center,
            upscale,
            res: res.clamp(1, 100),
        };
        if let Some(cached) = self
            .blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
        {
            return cached;
        }
        let (iw, ih) = self.rgb.dimensions();
        let raw_scale =
            (key.max_pw as f32 / iw.max(1) as f32).min(key.max_ph as f32 / ih.max(1) as f32);
        let base_scale = if key.upscale {
            raw_scale
        } else {
            raw_scale.min(1.0)
        };
        let mut pw = ((iw as f32 * base_scale).round() as u32).clamp(1, key.max_pw);
        let mut ph = ((ih as f32 * base_scale).round() as u32).clamp(1, key.max_ph);
        if !key.center {
            ph = ph.max(2);
            if ph % 2 == 1 {
                if ph < key.max_ph {
                    ph += 1;
                } else {
                    ph -= 1;
                }
            }
            ph = ph.max(2);
        }
        pw = pw.max(1);
        let factor = key.res as f32 / 100.0;
        let sw = ((pw as f32 * factor).round() as u32).clamp(1, pw);
        let sh = ((ph as f32 * factor).round() as u32).clamp(1, ph);
        let small = if (sw, sh) == (iw, ih) {
            self.rgb.clone()
        } else {
            // Dispatch through DynamicImage so the generic resize code is
            // monomorphized in the image crate (optimized in debug builds).
            let dynimg = image::DynamicImage::ImageRgb8(self.rgb.clone());
            let down = (iw as f32 / sw as f32).max(ih as f32 / sh as f32);
            if down >= 2.0 {
                dynimg.thumbnail(sw, sh).into_rgb8()
            } else {
                dynimg.resize(sw, sh, FilterType::Triangle).into_rgb8()
            }
        };
        let rows = ph / 2;
        let mut cells: Vec<Vec<(Color, Color)>> = Vec::with_capacity(rows as usize);
        if key.center {
            let (ox, oy) = ((key.max_pw - pw) / 2, (key.max_ph - ph) / 2);
            let mut sq = RgbImage::new(key.max_pw, key.max_ph);
            for y in 0..ph {
                for x in 0..pw {
                    let sx = ((x as u64 * sw as u64) / pw as u64).min(sw.saturating_sub(1) as u64) as u32;
                    let sy = ((y as u64 * sh as u64) / ph as u64).min(sh.saturating_sub(1) as u64) as u32;
                    sq.put_pixel(x + ox, y + oy, *small.get_pixel(sx, sy));
                }
            }
            let out_rows = key.max_ph / 2;
            cells = Vec::with_capacity(out_rows as usize);
            for r in 0..out_rows {
                let mut line = Vec::with_capacity(key.max_pw as usize);
                for x in 0..key.max_pw {
                    let top = Self::cell_color(sq.get_pixel(x, r * 2));
                    let bottom = Self::cell_color(sq.get_pixel(x, r * 2 + 1));
                    line.push((top, bottom));
                }
                cells.push(line);
            }
        } else {
            for r in 0..rows {
                let mut line = Vec::with_capacity(pw as usize);
                for x in 0..pw {
                    let sx = ((x as u64 * sw as u64) / pw as u64).min(sw.saturating_sub(1) as u64) as u32;
                    let y0 = r * 2;
                    let y1 = y0 + 1;
                    let sy0 = ((y0 as u64 * sh as u64) / ph as u64).min(sh.saturating_sub(1) as u64) as u32;
                    let sy1 = ((y1 as u64 * sh as u64) / ph as u64).min(sh.saturating_sub(1) as u64) as u32;
                    let top = Self::cell_color(small.get_pixel(sx, sy0));
                    let bottom = Self::cell_color(small.get_pixel(sx, sy1));
                    line.push((top, bottom));
                }
                cells.push(line);
            }
        }
        let grid = Arc::new(cells);
        let mut cache = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_SIZES_PER_IMAGE {
            cache.pop_front();
        }
        cache.push_back((key, grid.clone()));
        grid
    }

    /// Half-block grid fitted inside `max_cols` x `max_rows` cells. `res`
    /// lowers pixel resolution while keeping the cell size the same.
    fn block_grid(
        &self,
        max_cols: u32,
        max_rows: u32,
        res: u8,
    ) -> Arc<Vec<Vec<(Color, Color)>>> {
        self.half_blocks(
            max_cols.max(1),
            (max_rows.max(1) * 2).max(2),
            false,
            false,
            res,
        )
    }

    /// A centred picture inside a `cols` x `rows` cell canvas (the
    /// `/char-img` and full-screen picture viewer; black bars around).
    pub fn centered_blocks(
        &self,
        cols: u32,
        rows: u32,
        upscale: bool,
    ) -> Arc<Vec<Vec<(Color, Color)>>> {
        self.half_blocks(cols.max(1), (rows.max(1) * 2).max(2), true, upscale, 100)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.rgb.dimensions()
    }

    /// Cell size of a graphics-protocol placement fitted inside the box.
    /// The display size is independent of `chat_img_res`; resolution is
    /// reduced in the payload instead.
    fn graphic_size(&self, max_cols: u32, max_rows: u32) -> (u16, u16) {
        let (iw, ih) = self.rgb.dimensions();
        fit_cells(iw, ih, max_cols, max_rows, false)
    }

    fn scaled_dims(&self, res: u8) -> (u32, u32) {
        let (iw, ih) = self.rgb.dimensions();
        let res = res.clamp(1, 100) as u64;
        let w = ((iw as u64 * res + 50) / 100).clamp(1, iw as u64) as u32;
        let h = ((ih as u64 * res + 50) / 100).clamp(1, ih as u64) as u32;
        (w, h)
    }

    fn resized_rgb(&self, res: u8) -> RgbImage {
        let (iw, ih) = self.rgb.dimensions();
        let (w, h) = self.scaled_dims(res);
        if (w, h) == (iw, ih) {
            return self.rgb.clone();
        }
        let dynimg = image::DynamicImage::ImageRgb8(self.rgb.clone());
        let down = (iw as f32 / w as f32).max(ih as f32 / h as f32);
        if down >= 2.0 {
            dynimg.thumbnail(w, h).into_rgb8()
        } else {
            dynimg.resize(w, h, FilterType::Triangle).into_rgb8()
        }
    }

    fn png_for(&self, res: u8) -> Vec<u8> {
        if res >= 100 {
            self.png.clone()
        } else {
            encode_rgb_png(&self.resized_rgb(res))
        }
    }

    fn kitty_upload(&self, res: u8) -> Arc<Vec<u8>> {
        let res = res.clamp(1, 100);
        if let Some(data) = self
            .kitty_upload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&res)
            .cloned()
        {
            return data;
        }
        let data = if res >= 100 {
            Arc::new(imgproto::kitty_transmit(&self.png, image_id(&self.key)))
        } else {
            let png = self.png_for(res);
            Arc::new(imgproto::kitty_transmit(&png, image_id(&self.key)))
        };
        self.kitty_upload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(res, data.clone());
        data
    }

    /// Pixel slice of a stored picture when only `visible_rows` starting at
    /// `crop.0` (out of `crop.1` total rows) are on screen. Coordinates are
    /// relative to the picture after applying the resolution percentage.
    fn source_rect(
        &self,
        crop: Option<(u16, u16)>,
        visible_rows: u16,
        res: u8,
    ) -> Option<SourceRect> {
        let (top, total_rows) = crop?;
        let total = total_rows.max(1);
        let top = top.min(total);
        let bottom = top.saturating_add(visible_rows.min(total - top));
        if top == 0 && bottom == total {
            return None;
        }
        let (iw, ih) = self.scaled_dims(res);
        let total = total as u64;
        let y = (top as u64 * ih as u64 / total) as u32;
        let y2 = (bottom as u64 * ih as u64 / total) as u32;
        let y = y.min(ih.saturating_sub(1));
        let h = y2.saturating_sub(y).max(1).min(ih - y);
        Some(SourceRect { x: 0, y, w: iw, h })
    }

    fn escape_payload(
        &self,
        proto: Proto,
        cols: u16,
        rows: u16,
        placement_id: u32,
        crop: Option<(u16, u16)>,
        res: u8,
    ) -> Arc<Vec<u8>> {
        let res = res.clamp(1, 100);
        let (cw, ch) = imgproto::cell_px();
        let source = self.source_rect(crop, rows, res);
        let (cw_bits, ch_bits) = (cw.to_bits(), ch.to_bits());
        let key = EscapeKey {
            proto: proto as u8,
            cols,
            rows,
            cw: cw_bits,
            ch: ch_bits,
            placement: if proto == Proto::Kitty {
                placement_id
            } else {
                0
            },
            source,
            res,
        };
        if let Some(cached) = self
            .escapes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
        {
            return cached;
        }
        let kitty_ids = if proto == Proto::Kitty {
            Some((image_id(&self.key), placement_id.max(1)))
        } else {
            None
        };
        let payload = Arc::new(if proto == Proto::Kitty {
            let png;
            let png_ref: &[u8] = if res >= 100 {
                &self.png
            } else {
                png = self.png_for(res);
                &png
            };
            imgproto::payload_region(
                proto,
                png_ref,
                &self.rgb,
                cols,
                rows,
                (cw, ch),
                Some(imgproto::KittyPlacement {
                    ids: kitty_ids,
                    source,
                }),
            )
        } else {
            let scaled;
            let rgb: &RgbImage = if res >= 100 {
                &self.rgb
            } else {
                scaled = self.resized_rgb(res);
                &scaled
            };
            if let Some(src) = source {
                // iTerm2 / Sixel have no source rectangle: crop the (scaled)
                // stored RGB image first and re-encode PNG for iTerm2.
                let cropped =
                    image::imageops::crop_imm(rgb, src.x, src.y, src.w, src.h).to_image();
                let cropped_png = if proto == Proto::Iterm {
                    encode_rgb_png(&cropped)
                } else {
                    Vec::new()
                };
                let png: &[u8] = if proto == Proto::Iterm {
                    &cropped_png
                } else {
                    &self.png
                };
                imgproto::payload_region(
                    proto,
                    png,
                    &cropped,
                    cols,
                    rows,
                    (cw, ch),
                    Some(imgproto::KittyPlacement {
                        ids: kitty_ids,
                        source: None,
                    }),
                )
            } else {
                let scaled_png;
                let png: &[u8] = if proto == Proto::Iterm && res < 100 {
                    scaled_png = encode_rgb_png(rgb);
                    &scaled_png
                } else {
                    &self.png
                };
                imgproto::payload_region(
                    proto,
                    png,
                    rgb,
                    cols,
                    rows,
                    (cw, ch),
                    Some(imgproto::KittyPlacement {
                        ids: kitty_ids,
                        source: None,
                    }),
                )
            }
        });
        let mut cache = self.escapes.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_SIZES_PER_IMAGE {
            cache.pop_front();
        }
        cache.push_back((key, payload.clone()));
        payload
    }

    /// Escape bytes that place this picture at `rect` (cursor move included),
    /// cached per protocol/size.
    pub fn escape_at(&self, proto: Proto, rect: Rect, placement_id: u32) -> Option<Vec<u8>> {
        self.escape_at_region(proto, rect, placement_id, None)
    }

    /// Like [`Self::escape_at`], drawing only the visible source slice when
    /// the viewport clips the picture.
    pub fn escape_at_region(
        &self,
        proto: Proto,
        rect: Rect,
        placement_id: u32,
        crop: Option<(u16, u16)>,
    ) -> Option<Vec<u8>> {
        self.escape_at_region_res(proto, rect, placement_id, crop, 100)
    }

    /// [`Self::escape_at_region`] using a reduced payload resolution while
    /// keeping the same placement `rect`.
    pub fn escape_at_region_res(
        &self,
        proto: Proto,
        rect: Rect,
        placement_id: u32,
        crop: Option<(u16, u16)>,
        res: u8,
    ) -> Option<Vec<u8>> {
        if proto == Proto::Blocks || rect.width == 0 || rect.height == 0 {
            return None;
        }
        let payload = self.escape_payload(
            proto,
            rect.width,
            rect.height,
            placement_id,
            crop,
            res,
        );
        let mut out = format!("\x1b[{};{}H", rect.y + 1, rect.x + 1).into_bytes();
        out.extend_from_slice(&payload);
        Some(out)
    }

}

fn encode_rgb_png(rgb: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = image::DynamicImage::ImageRgb8(rgb.clone())
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

fn image_id(key: &str) -> u32 {
    // FNV-1a: stable across runs, so re-sending the same picture reuses its id.
    let mut h: u32 = 2166136261;
    for b in key.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    let id = h & 0x7fff_ffff;
    if id == 0 {
        1
    } else {
        id
    }
}

/// Bumped whenever a load lands: the chat render cache keys image
/// messages on it, so a finished picture shows at once while repeat
/// frames with no finished load reuse the cached lines.
static IMAGE_GEN: AtomicU64 = AtomicU64::new(0);

/// How many image loads have landed in this process (see `IMAGE_GEN`).
pub fn generation() -> u64 {
    IMAGE_GEN.load(Ordering::Relaxed)
}

/// Resolve a source to a decoded picture. A missing source is queued for a
/// background load and resolves to [`Status::Loading`] until it lands.
/// The hit path takes only a read lock and borrows the key: resolving
/// runs per image per frame, so it allocates nothing when cached.
pub fn resolve(src: &str) -> Status {
    let src = src.trim();
    if src.is_empty() {
        return Status::Failed;
    }
    // One pass to find or create the entry: read lock first, write lock
    // only to insert (double-checked under the write lock).
    let entry = {
        let reg = registry().read().unwrap_or_else(|e| e.into_inner());
        reg.entries.get(src).cloned()
    };
    let entry = match entry {
        Some(e) => e,
        None => {
            let key = src.to_string();
            let mut reg = registry().write().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = reg.entries.get(&key).cloned() {
                e
            } else {
                let entry = Arc::new(Entry {
                    state: Mutex::new(EntryState::Loading(Instant::now())),
                });
                reg.entries.insert(key.clone(), entry.clone());
                reg.order.push_back(key.clone());
                reg.pending.push_back(ImageRequest {
                    key,
                    src: src.to_string(),
                });
                // Evict the oldest settled entries; never evict something still loading.
                evict_settled(&mut reg);
                entry
            }
        }
    };
    let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        EntryState::Ready(img) => Status::Ready(img.clone()),
        EntryState::Failed => Status::Failed,
        EntryState::Loading(started) => {
            // A cancelled task must not leave an image loading forever.
            if started.elapsed() < Duration::from_secs(30) {
                return Status::Loading;
            }
            *state = EntryState::Loading(Instant::now());
            drop(state);
            let mut reg = registry().write().unwrap_or_else(|e| e.into_inner());
            reg.pending.push_back(ImageRequest {
                key: src.to_string(),
                src: src.to_string(),
            });
            Status::Loading
        }
    }
}

/// Requests queued by [`resolve`] during a frame; the app drains them and
/// loads each one off the UI thread.
pub fn take_requests() -> Vec<ImageRequest> {
    let mut reg = registry().write().unwrap_or_else(|e| e.into_inner());
    reg.pending.drain(..).collect()
}

/// Store the outcome of one request.
pub fn complete(key: &str, result: Result<LoadedImage, String>) {
    let entry = {
        let reg = registry().read().unwrap_or_else(|e| e.into_inner());
        reg.entries.get(key).cloned()
    };
    let Some(entry) = entry else {
        return;
    };
    let mut state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
    *state = match result {
        Ok(img) => EntryState::Ready(Arc::new(img)),
        Err(_) => EntryState::Failed,
    };
    drop(state);
    IMAGE_GEN.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
pub fn render_block(spec: &ImageSpec, max_cols: usize, max_rows: usize) -> BlockRender {
    render_block_at(spec, max_cols, max_rows, 100)
}

/// Render an inline chat image with the configured resolution percentage.
pub fn render_block_at(
    spec: &ImageSpec,
    max_cols: usize,
    max_rows: usize,
    res: u8,
) -> BlockRender {
    let mut cols = max_cols.max(1) as u32;
    let mut rows = max_rows.max(1).min(MAX_IMAGE_ROWS as usize) as u32;
    if let Some(w) = spec.width.filter(|w| *w > 0) {
        cols = cols.min(w);
    }
    if let Some(h) = spec.height.filter(|h| *h > 0) {
        rows = rows.min(h);
    }
    let proto = imgproto::detect();
    match resolve(&spec.src) {
        Status::Ready(img) => match proto {
            Proto::Blocks => {
                let grid = img.block_grid(cols, rows, res);
                BlockRender::Pixels { cells: grid }
            }
            _ => {
                let (cols, rows) = img.graphic_size(cols, rows);
                BlockRender::Graphic {
                    cols,
                    rows,
                    key: img.key.clone(),
                }
            }
        },
        Status::Loading => BlockRender::Text(format!("[{} loading\u{2026}]", spec.label())),
        Status::Failed => BlockRender::Text(format!("[{}]", spec.label())),
    }
}

/// Fit a `(w, h)` pixel picture inside `max_cols` x `max_rows` terminal cells,
/// keeping its pixel aspect ratio. `upscale` allows enlarging small pictures
/// (the `/char-img` window); inline chat images stay at most 1:1.
pub fn fit_cells(iw: u32, ih: u32, max_cols: u32, max_rows: u32, upscale: bool) -> (u16, u16) {
    let (cw, ch) = imgproto::cell_px();
    let max_w = max_cols.max(1) as f32 * cw;
    let max_h = max_rows.max(1) as f32 * ch;
    let raw = (max_w / iw.max(1) as f32).min(max_h / ih.max(1) as f32);
    let scale = if upscale { raw } else { raw.min(1.0) };
    let cols = ((iw as f32 * scale / cw).round() as u32).clamp(1, max_cols.max(1));
    let rows = ((ih as f32 * scale / ch).round() as u32).clamp(1, max_rows.max(1));
    (cols as u16, rows as u16)
}

/// Return a ready picture from the cache without starting a load.
pub fn ready(key: &str) -> Option<Arc<LoadedImage>> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    let entry = reg.entries.get(key)?.clone();
    drop(reg);
    let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        EntryState::Ready(img) => Some(img.clone()),
        _ => None,
    }
}

/// Kitty upload bytes for a ready picture (sent once per terminal session).
pub fn kitty_transmit_for(key: &str, res: u8) -> Option<Arc<Vec<u8>>> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    let entry = reg.entries.get(key)?.clone();
    drop(reg);
    let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
    match &*state {
        EntryState::Ready(img) => Some(img.kitty_upload(res)),
        _ => None,
    }
}

/// Kitty placement for the visible slice of an uploaded picture.
pub fn kitty_place_region_for(
    key: &str,
    rect: Rect,
    placement_id: u32,
    crop: Option<(u16, u16)>,
    res: u8,
) -> Option<Vec<u8>> {
    let id = image_id(key);
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    let entry = reg.entries.get(key)?.clone();
    drop(reg);
    let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
    let source = match &*state {
        EntryState::Ready(img) => img.source_rect(crop, rect.height, res),
        _ => return None,
    };
    drop(state);
    let mut out = format!("\x1b[{};{}H", rect.y + 1, rect.x + 1).into_bytes();
    out.extend_from_slice(&imgproto::kitty_place_region(
        rect.width,
        rect.height,
        id,
        placement_id.max(1),
        source,
    ));
    Some(out)
}

/// Escape bytes that place a ready picture at `rect` (cursor move included),
/// drawing only the visible slice when clipped. `placement_id` keeps repeated
/// copies of one picture apart under Kitty.
pub fn escape_region_for(
    key: &str,
    proto: Proto,
    rect: Rect,
    placement_id: u32,
    crop: Option<(u16, u16)>,
    res: u8,
) -> Option<Vec<u8>> {
    if proto == Proto::Blocks || rect.width == 0 || rect.height == 0 {
        return None;
    }
    let img = {
        let reg = registry().read().unwrap_or_else(|e| e.into_inner());
        let entry = reg.entries.get(key)?.clone();
        drop(reg);
        let state = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            EntryState::Ready(img) => img.clone(),
            _ => return None,
        }
    };
    img.escape_at_region_res(proto, rect, placement_id, crop, res)
}

fn is_remote(src: &str) -> bool {
    // Use ASCII prefix checks without slicing at a byte offset that could be
    // inside a multi-byte character (e.g. a non-ASCII host right after `://`).
    src.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || src
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

fn is_data(src: &str) -> bool {
    src.get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
}

fn read_source(src: &str) -> Result<Vec<u8>, String> {
    if is_data(src) {
        return decode_data_uri(src);
    }
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Err("image fetch needs the UI runtime".to_string());
    }
    let path: PathBuf = if lower.starts_with("file://") {
        let rest = &src[7..];
        let rest = if rest
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("localhost/"))
        {
            format!("/{}", &rest[10..])
        } else {
            rest.to_string()
        };
        PathBuf::from(percent_decode_str(&rest))
    } else if let Some(scheme_end) = src.find("://") {
        return Err(format!("unsupported image scheme {}", &src[..scheme_end]));
    } else if let Some(rest) = src.strip_prefix("~/") {
        let home = dirs::home_dir().unwrap_or_default();
        home.join(rest)
    } else {
        // Markdown turns spaces in `<local path>` destinations into `%20`
        // before they reach us; prefer a literal file if one exists, then
        // try the percent-decoded path.
        let direct = PathBuf::from(src);
        if direct.is_file() {
            direct
        } else {
            let decoded = percent_decode_str(src);
            if decoded != src {
                PathBuf::from(decoded)
            } else {
                direct
            }
        }
    };
    let file = std::fs::File::open(&path).map_err(|e| format!("image {}: {e}", path.display()))?;
    if let Ok(meta) = file.metadata() {
        if meta.len() as usize > MAX_IMAGE_BYTES {
            return Err("image file too large".to_string());
        }
    }
    let mut bytes = Vec::new();
    file.take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("image read: {e}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image file too large".to_string());
    }
    Ok(bytes)
}

fn decode_data_uri(src: &str) -> Result<Vec<u8>, String> {
    let rest = &src[5..];
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| "malformed data URI".to_string())?;
    let bytes = if meta.to_ascii_lowercase().contains(";base64") {
        if data.len() > MAX_IMAGE_BYTES * 4 / 3 + 8 {
            return Err("inline image too large".to_string());
        }
        crate::base64::decode(data).ok_or_else(|| "bad base64 in data URI".to_string())?
    } else {
        percent_decode_bytes(data.as_bytes())
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("inline image too large".to_string());
    }
    Ok(bytes)
}

fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            if let (Some(a), Some(b)) = (hex(input[i + 1]), hex(input[i + 2])) {
                out.push((a << 4) | b);
                i += 3;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn percent_decode_str(input: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(input.as_bytes())).into_owned()
}

/// Decode picture bytes into the shared bounded image representation (used
/// by `/char-img` and the inline chat renderer).
pub fn decode_bytes(key: String, bytes: &[u8]) -> Result<LoadedImage, String> {
    decode_image(key, bytes.to_vec())
}

/// Whether a source picture fits the decode bounds: a picture larger than
/// this is refused before allocating its pixels.
fn dimensions_allowed(w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && w <= MAX_SOURCE_DIM
        && h <= MAX_SOURCE_DIM
        && w as u64 * h as u64 <= MAX_IMAGE_PIXELS
}

fn decode_image(key: String, bytes: Vec<u8>) -> Result<LoadedImage, String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image too large".to_string());
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| format!("image format: {e}"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| format!("image dimensions: {e}"))?;
    if !dimensions_allowed(w, h) {
        return Err("image dimensions too large".to_string());
    }
    let decoded = image::load_from_memory(&bytes).map_err(|e| format!("image decode: {e}"))?;
    // Composite transparency onto black only when the picture has an alpha
    // channel; opaque PNG / JPEG / WebP decode straight to RGB.
    let mut rgb = if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        let (dw, dh) = rgba.dimensions();
        let mut out = RgbImage::new(dw, dh);
        for (x, y, p) in rgba.enumerate_pixels() {
            let a = p[3] as u32;
            let c = |v: u8| ((v as u32 * a) / 255) as u8;
            out.put_pixel(x, y, image::Rgb([c(p[0]), c(p[1]), c(p[2])]));
        }
        out
    } else {
        decoded.into_rgb8()
    };
    rgb = if w > MAX_STORED_DIM || h > MAX_STORED_DIM {
        let scale = (MAX_STORED_DIM as f32 / w as f32).min(MAX_STORED_DIM as f32 / h as f32);
        let nw = ((w as f32 * scale).round() as u32).clamp(1, MAX_STORED_DIM);
        let nh = ((h as f32 * scale).round() as u32).clamp(1, MAX_STORED_DIM);
        // Large downscales (common for generated art) use the sampling
        // thumbnailer: much faster than a full convolution with virtually
        // identical results at this scale. Dispatch through DynamicImage so
        // the generic resize code lives in the optimized image crate.
        let factor = (w as f32 / nw as f32).max(h as f32 / nh as f32);
        let dynimg = image::DynamicImage::ImageRgb8(rgb);
        if factor >= 2.0 {
            dynimg.thumbnail(nw, nh).into_rgb8()
        } else {
            dynimg.resize(nw, nh, FilterType::Triangle).into_rgb8()
        }
    } else {
        rgb
    };
    let downscaled = w > MAX_STORED_DIM || h > MAX_STORED_DIM;
    let png = if bytes.starts_with(b"\x89PNG") && !downscaled {
        bytes
    } else {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(rgb.clone())
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(|e| format!("image encode: {e}"))?;
        out
    };
    Ok(LoadedImage {
        key,
        png,
        rgb,
        blocks: Mutex::new(VecDeque::new()),
        escapes: Mutex::new(VecDeque::new()),
        kitty_upload: Mutex::new(HashMap::new()),
    })
}

async fn fetch_remote(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let mut resp = tokio::time::timeout(
        FETCH_TIMEOUT,
        http.get(url).header("User-Agent", "tarpi").send(),
    )
    .await
    .map_err(|_| "image fetch timed out".to_string())?
    .map_err(|e| format!("image fetch: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("image HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_IMAGE_BYTES {
            return Err("image too large".to_string());
        }
    }
    let mut out = Vec::new();
    loop {
        let next = tokio::time::timeout(FETCH_TIMEOUT, resp.chunk())
            .await
            .map_err(|_| "image fetch timed out".to_string())?;
        match next {
            Ok(Some(chunk)) => {
                if out.len() + chunk.len() > MAX_IMAGE_BYTES {
                    return Err("image too large".to_string());
                }
                out.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(format!("image fetch: {e}")),
        }
    }
    Ok(out)
}

/// Fetch (if remote), decode and return a picture. Blocking work runs on the
/// blocking pool so the UI loop stays responsive.
pub async fn load_request(
    http: &reqwest::Client,
    req: ImageRequest,
) -> Result<LoadedImage, String> {
    let key = req.key.clone();
    let bytes = if is_remote(&req.src) {
        fetch_remote(http, &req.src).await?
    } else {
        return tokio::task::spawn_blocking(move || {
            let bytes = read_source(&req.src)?;
            decode_image(key, bytes)
        })
        .await
        .map_err(|e| format!("image load {}", crate::services::describe_join_failure(e)))?;
    };
    tokio::task::spawn_blocking(move || decode_image(key, bytes))
        .await
        .map_err(|e| format!("image decode {}", crate::services::describe_join_failure(e)))?
}

/// Synchronous local/data decode, used when no UI inbox/runtime is attached
/// (tests). Remote sources report an error instead of blocking.
pub fn load_request_sync(req: ImageRequest) -> Result<LoadedImage, String> {
    let bytes = read_source(&req.src)?;
    decode_image(req.key, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_data_uri(tag: &str) -> String {
        let mut img = RgbImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        img.put_pixel(1, 0, image::Rgb([0, 255, 0]));
        img.put_pixel(0, 1, image::Rgb([0, 0, 255]));
        img.put_pixel(1, 1, image::Rgb([255, 255, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        format!(
            "data:image/png;name={tag};base64,{}",
            crate::base64::encode(&png)
        )
    }

    fn load_now(src: &str) {
        let _ = resolve(src);
        let req = ImageRequest {
            key: src.to_string(),
            src: src.to_string(),
        };
        complete(src, load_request_sync(req));
    }

    #[test]
    fn data_uri_loads_and_produces_cached_half_blocks() {
        let src = png_data_uri("blocks");
        load_now(&src);
        let spec = ImageSpec {
            src: src.clone(),
            alt: "dot".to_string(),
            width: None,
            height: None,
        };
        let img = match resolve(&src) {
            Status::Ready(img) => img,
            _ => panic!("image did not become ready"),
        };
        assert_eq!(img.rgb.dimensions(), (2, 2));
        let grid = img.block_grid(20, 10, 100);
        assert_eq!(grid.len(), 1);
        assert_eq!(grid[0].len(), 2);
        assert_eq!(grid[0][0], (Color::Rgb(255, 0, 0), Color::Rgb(0, 0, 255)));
        // Second call is cached (same Arc).
        let again = img.block_grid(20, 10, 100);
        assert!(Arc::ptr_eq(&grid, &again));
        // In the default (non-graphics) terminal the layout gets pixel cells.
        if imgproto::detect() == Proto::Blocks {
            match render_block(&spec, 40, MAX_IMAGE_ROWS as usize) {
                BlockRender::Pixels { cells } => {
                    assert_eq!(cells.len(), 1);
                    assert_eq!(cells[0].len(), 2);
                }
                _ => panic!("expected pixel block"),
            }
        }
    }

    fn png_data_uri_size(tag: &str, w: u32, h: u32) -> String {
        let mut img = RgbImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([(x % 256) as u8, (y % 256) as u8, 120]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        format!(
            "data:image/png;name={tag};base64,{}",
            crate::base64::encode(&png)
        )
    }

    #[test]
    fn chat_image_resolution_keeps_size_and_lowers_sampling_resolution() {
        let src = png_data_uri_size("res", 64, 64);
        load_now(&src);
        let img = match resolve(&src) {
            Status::Ready(img) => img,
            _ => panic!("image did not become ready"),
        };
        let full = img.block_grid(20, 10, 100);
        let half = img.block_grid(20, 10, 50);
        assert_eq!((full.len(), full[0].len()), (10, 20));
        assert_eq!((half.len(), half[0].len()), (full.len(), full[0].len()));
        assert!(full.as_ref() != half.as_ref(), "lower res samples differently");
        assert_eq!(img.graphic_size(20, 10), (8, 4));
        assert_eq!(img.scaled_dims(100), (64, 64));
        assert_eq!(img.scaled_dims(50), (32, 32));
        let low_png = img.png_for(50);
        let decoded = image::load_from_memory(&low_png).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (32, 32));

        let spec = ImageSpec {
            src: src.clone(),
            alt: "res".into(),
            width: None,
            height: None,
        };
        let dims = |r: BlockRender| match r {
            BlockRender::Pixels { cells } => (cells.len(), cells[0].len()),
            BlockRender::Graphic { cols, rows, .. } => (rows as usize, cols as usize),
            BlockRender::Text(_) => panic!("expected rendered image"),
        };
        let full = dims(render_block_at(&spec, 20, 10, 100));
        let half = dims(render_block_at(&spec, 20, 10, 50));
        assert_eq!(half, full, "display size is unchanged by resolution");
    }

    #[test]
    fn percent_encoded_local_paths_from_markdown_are_read() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-inline-space-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("my shot.png");
        let bytes = b"\x89PNG\r\n\x1a\nrest";
        std::fs::write(&path, bytes).unwrap();
        let encoded = path.to_string_lossy().replace(' ', "%20");
        assert_eq!(read_source(&encoded).unwrap(), bytes);
        // A literal `%20` filename wins over decoding when it exists.
        let literal = dir.join("a%20b.png");
        std::fs::write(&literal, b"literal").unwrap();
        assert_eq!(
            read_source(&literal.to_string_lossy()).unwrap(),
            b"literal"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn high_resolution_art_passes_the_pixel_bounds() {
        // Large generated art (e.g. 3456x6144 WebP from chat) must be
        // accepted and downscaled rather than silently falling back to
        // "[image]".
        assert!(dimensions_allowed(3456, 6144));
        assert!(dimensions_allowed(4096, 4096));
        assert!(!dimensions_allowed(MAX_SOURCE_DIM, MAX_SOURCE_DIM));
        assert!(!dimensions_allowed(8193, 100));
        assert!(!dimensions_allowed(0, 100));
        assert!(!dimensions_allowed(u32::MAX, u32::MAX));
    }

    #[test]
    fn bad_and_oversized_sources_fall_back_cleanly() {
        let bad = ImageSpec {
            src: "data:image/png;base64,not-an-image".to_string(),
            alt: "broken".to_string(),
            ..Default::default()
        };
        // First sight queues a background load and shows a loading label.
        match render_block(&bad, 40, 20) {
            BlockRender::Text(t) => assert_eq!(t, "[broken loading\u{2026}]"),
            _ => panic!("pending image should show a loading label"),
        }
        complete(&bad.src, Err("bad image".to_string()));
        match render_block(&bad, 40, 20) {
            BlockRender::Text(t) => assert_eq!(t, "[broken]"),
            _ => panic!("bad image should fall back to alt text"),
        }
        assert!(read_source("ftp://example.com/x.png").is_err());
        let empty = ImageSpec::default();
        match render_block(&empty, 40, 20) {
            BlockRender::Text(t) => assert_eq!(t, "[image]"),
            _ => panic!("empty src falls back"),
        }
    }

    #[test]
    fn loaded_image_escapes_for_each_graphics_protocol() {
        let src = png_data_uri("escapes");
        load_now(&src);
        let rect = Rect::new(5, 4, 4, 3);
        let kitty = escape_region_for(&src, Proto::Kitty, rect, 2, None, 100).unwrap();
        assert!(kitty.starts_with(b"\x1b[5;6H\x1b_Ga=T,f=100,i="));
        assert!(String::from_utf8_lossy(&kitty).contains(",c=4,r=3,"));
        assert!(kitty.ends_with(b"\x1b\\"));
        let iterm = escape_region_for(&src, Proto::Iterm, rect, 2, None, 100).unwrap();
        assert!(iterm.starts_with(b"\x1b[5;6H\x1b]1337;File=inline=1;"));
        let sixel = escape_region_for(&src, Proto::Sixel, rect, 2, None, 100).unwrap();
        assert!(sixel.starts_with(b"\x1b[5;6H\x1bPq"));
        assert!(escape_region_for(&src, Proto::Blocks, rect, 2, None, 100).is_none());
        // Unknown keys never panic.
        assert!(
            escape_region_for("data:image/png;base64,unknown", Proto::Kitty, rect, 1, None, 100)
                .is_none()
        );
    }

    #[test]
    fn clipped_graphics_placements_use_only_the_visible_slice() {
        let src = png_data_uri("crop");
        load_now(&src);
        let rect = Rect::new(1, 2, 6, 1);
        let place =
            String::from_utf8_lossy(&kitty_place_region_for(&src, rect, 3, Some((1, 2)), 100).unwrap())
                .to_string();
        // Second half of a 2x2 picture: source y=1 h=1, displayed in 1 row.
        assert!(place.contains(",p=3,x=0,y=1,w=2,h=1,c=6,r=1,"), "{place}");
        // A fully visible crop stays a plain placement.
        let full = String::from_utf8_lossy(
            &kitty_place_region_for(&src, Rect::new(1, 2, 2, 2), 3, Some((0, 2)), 100).unwrap(),
        )
        .to_string();
        assert!(!full.contains("x="), "{full}");
        for proto in [Proto::Iterm, Proto::Sixel] {
            let esc = escape_region_for(&src, proto, rect, 2, Some((1, 2)), 100).unwrap();
            assert!(esc.starts_with(b"\x1b[3;2H"));
        }
    }

    #[test]
    fn kitty_upload_is_cached_and_placements_are_tiny() {
        let src = png_data_uri("kitty-parts");
        load_now(&src);
        let a = kitty_transmit_for(&src, 100).unwrap();
        let b = kitty_transmit_for(&src, 100).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let text = String::from_utf8_lossy(&a);
        assert!(text.contains("\x1b_Ga=t,f=100,i="));
        let rect = Rect::new(1, 2, 6, 4);
        let place = String::from_utf8_lossy(&kitty_place_region_for(&src, rect, 3, None, 100).unwrap())
            .to_string();
        assert!(place.starts_with("\x1b[3;2H\x1b_Ga=p,i="));
        assert!(place.ends_with(&format!(
            ",p=3,c=6,r=4,C=1,q=2,z={}\x1b\\",
            crate::imgproto::KITTY_Z_UNDER_TEXT
        )));
        assert!(kitty_transmit_for("data:image/png;base64,unknown", 100).is_none());
    }

    #[test]
    fn placements_and_hits_are_trimmed_around_overlay_rectangles() {
        let p = ImagePlacement {
            rect: Rect::new(5, 2, 10, 6),
            key: "pic".to_string(),
            crop: Some((3, 12)),
        };
        // A menu over the bottom two rows trims the picture and keeps the
        // source crop length (the total row count).
        let bottom = clip_placements(vec![p.clone()], &[Rect::new(0, 6, 8, 4)]);
        assert_eq!(bottom.len(), 1);
        assert_eq!(bottom[0].rect, Rect::new(5, 2, 10, 4));
        assert_eq!(bottom[0].crop, Some((3, 12)));
        // A rectangle only to the right does not touch the picture.
        assert_eq!(
            clip_placements(vec![p.clone()], &[Rect::new(20, 2, 5, 6)]),
            vec![p.clone()]
        );
        // A middle obstacle splits it into two placements with adjusted
        // source offsets.
        let split = clip_placements(vec![p.clone()], &[Rect::new(5, 4, 10, 1)]);
        assert_eq!(split.len(), 2);
        assert_eq!(split[0].rect, Rect::new(5, 2, 10, 2));
        assert_eq!(split[0].crop, Some((3, 12)));
        assert_eq!(split[1].rect, Rect::new(5, 5, 10, 3));
        assert_eq!(split[1].crop, Some((6, 12)));
        // A full-screen overlay hides the picture completely.
        assert!(clip_placements(vec![p.clone()], &[Rect::new(0, 0, 80, 24)]).is_empty());
        // Click targets are trimmed the same way.
        let hit = ImageHit {
            rect: p.rect,
            key: p.key.clone(),
            title: "pic".to_string(),
        };
        let hits = clip_hits(vec![hit], &[Rect::new(0, 6, 8, 4)]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rect, Rect::new(5, 2, 10, 4));
    }

    #[test]
    fn markdown_image_lines_render_in_the_chat_layout() {
        let src = png_data_uri("layout");
        // Queue and finish the load before laying out the message.
        load_now(&src);
        let md = format!("before\n\n![dot]({src})\n\nafter");
        let (lines, header, slots) = crate::ui::message_lines_with_images(
            false,
            "Bot",
            &md,
            30,
            None,
            None,
            false,
            false,
            None,
            crate::markup::MarkupMode::Render,
            &[],
        );
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("before") && text.contains("after"), "{text}");
        assert_eq!(header, 1);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].title, "dot");
        assert!(slots[0].rows >= 1 && slots[0].cols >= 1);
        if imgproto::detect() == Proto::Blocks {
            assert!(text.contains('\u{2580}'), "half-block rows missing: {text}");
            assert!(!slots[0].graphic);
        } else {
            assert!(slots[0].graphic);
        }
    }

    #[test]
    fn html_and_markdown_images_carry_specs() {
        let src = "data:image/png;base64,AAAA";
        let md = format!("![a cat]({src})");
        let doc = crate::markup::render_document(&md, crate::markup::MarkupMode::Render);
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].src, src);
        assert_eq!(doc.images[0].alt, "a cat");
        assert!(doc.lines.iter().any(|l| is_marker_line(l)));
        let html = format!("<p>before</p><img src=\"{src}\" alt=\"pic\" width=\"40\">");
        let doc = crate::markup::render_document(&html, crate::markup::MarkupMode::Render);
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].width, Some(40));
        // The text-only compatibility API still shows alt text.
        let plain = crate::markup::render(&md, crate::markup::MarkupMode::Render);
        let text: String = plain
            .iter()
            .flat_map(|l| l.iter().map(|(c, _)| *c))
            .collect();
        assert_eq!(text, "[a cat]");
    }
    #[test]
    fn cache_eviction_keeps_working_when_the_oldest_entry_is_loading() {
        let mut reg = Registry {
            entries: HashMap::new(),
            order: VecDeque::new(),
            pending: VecDeque::new(),
        };
        for i in 0..=MAX_CACHE_IMAGES {
            let key = format!("cache-evict-{i}");
            let state = if i == 0 {
                EntryState::Loading(Instant::now())
            } else {
                EntryState::Failed
            };
            reg.entries.insert(
                key.clone(),
                Arc::new(Entry {
                    state: Mutex::new(state),
                }),
            );
            reg.order.push_back(key);
        }
        evict_settled(&mut reg);
        assert_eq!(reg.order.len(), MAX_CACHE_IMAGES);
        assert!(
            reg.entries.contains_key("cache-evict-0"),
            "loading entry kept"
        );
        assert!(
            !reg.entries.contains_key("cache-evict-1"),
            "oldest settled entry evicted even behind a loading one"
        );
        assert!(reg
            .entries
            .contains_key(&format!("cache-evict-{MAX_CACHE_IMAGES}")));
    }

    #[test]
    fn remote_urls_with_non_ascii_hosts_are_detected() {
        assert!(is_remote("http://\u{e9}xample.test/a.png"));
        assert!(is_remote("HTTPS://example.test/a.png"));
        assert!(is_remote("http://"));
        assert!(!is_remote("ftp://example.test/a.png"));
        assert!(!is_remote("/tmp/http://x"));
    }
}
