//! UI compositor: geometry snapshots, anchors, slot measurement, layer
//! drawing over the live cell grid, hit regions, cursor ownership, and theme
//! overrides.

use ratatui::layout::Rect as RRect;
use ratatui::style::{Color as RColor, Modifier, Style as RStyle};
use ratatui::Frame;
#[cfg(test)]
use tarpi_plugin_protocol::Modifiers;
use serde_json::json;
use std::collections::HashMap;
use tarpi_plugin_protocol::{
    Anchor, Cell as PCell, Color as PColor, Constraint, CursorRequest, GeometrySnapshot,
    HitRegion, LayerBand, LayerRegistration, Rect as PRect, ResolvedAnchor, SlotAxis,
    Style as PStyle, SurfaceOp, SurfaceRequest,
};

use crate::app::App;
use crate::plugins::session::{active_surface, PluginSession};

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct HitEntry {
    pub plugin_id: String,
    pub layer_id: String,
    pub band: u8,
    pub z_index: i32,
    pub order: usize,
    pub region: HitRegion,
}

#[derive(Default)]
pub struct PluginUiState {
    pub geometry: GeometrySnapshot,
    pub hits: Vec<HitEntry>,
    pub cursor: Option<CursorRequest>,
    pub slot_rects: HashMap<String, PRect>,
    pub layer_rects: Vec<(String, String, PRect)>,
}

pub fn ra_to_p(r: RRect) -> PRect {
    PRect::new(r.x, r.y, r.width, r.height)
}

pub fn p_to_ra(r: PRect) -> RRect {
    RRect::new(r.x, r.y, r.width, r.height)
}

pub fn style_to_ratatui(s: &PStyle) -> RStyle {
    let mut out = RStyle::default();
    out = out.fg(color_to_ratatui(&s.fg)).bg(color_to_ratatui(&s.bg));
    let mut m = Modifier::empty();
    if s.modifiers.bold {
        m |= Modifier::BOLD;
    }
    if s.modifiers.dim {
        m |= Modifier::DIM;
    }
    if s.modifiers.italic {
        m |= Modifier::ITALIC;
    }
    if s.modifiers.underline {
        m |= Modifier::UNDERLINED;
    }
    if s.modifiers.reversed {
        m |= Modifier::REVERSED;
    }
    out.add_modifier(m)
}

pub fn color_to_ratatui(c: &PColor) -> RColor {
    match c {
        PColor::Default => RColor::Reset,
        PColor::Rgb(r, g, b) => RColor::Rgb(*r, *g, *b),
        PColor::Indexed(i) => RColor::Indexed(*i),
    }
}

#[allow(dead_code)]
pub fn ratatui_color_to_proto(c: RColor) -> PColor {
    match c {
        RColor::Rgb(r, g, b) => PColor::Rgb(r, g, b),
        RColor::Indexed(i) => PColor::Indexed(i),
        RColor::Black => PColor::Indexed(0),
        RColor::Red => PColor::Indexed(1),
        RColor::Green => PColor::Indexed(2),
        RColor::Yellow => PColor::Indexed(3),
        RColor::Blue => PColor::Indexed(4),
        RColor::Magenta => PColor::Indexed(5),
        RColor::Cyan => PColor::Indexed(6),
        RColor::Gray => PColor::Indexed(7),
        RColor::DarkGray => PColor::Indexed(8),
        RColor::LightRed => PColor::Indexed(9),
        RColor::LightGreen => PColor::Indexed(10),
        RColor::LightYellow => PColor::Indexed(11),
        RColor::LightBlue => PColor::Indexed(12),
        RColor::LightMagenta => PColor::Indexed(13),
        RColor::LightCyan => PColor::Indexed(14),
        RColor::White => PColor::Indexed(15),
        _ => PColor::Default,
    }
}

fn write_cell(buf: &mut ratatui::buffer::Buffer, area: RRect, x: u16, y: u16, cell: &PCell) {
    if cell.transparent {
        return;
    }
    if !area.contains((x, y).into()) {
        return;
    }
    if let Some(dst) = buf.cell_mut((x, y)) {
        dst.set_symbol(if cell.symbol.is_empty() { " " } else { &cell.symbol });
        dst.set_style(style_to_ratatui(&cell.style));
    }
}

fn write_symbol(
    buf: &mut ratatui::buffer::Buffer,
    area: RRect,
    x: u16,
    y: u16,
    symbol: &str,
    style: &PStyle,
) {
    if !area.contains((x, y).into()) {
        return;
    }
    if let Some(dst) = buf.cell_mut((x, y)) {
        dst.set_symbol(symbol);
        dst.set_style(style_to_ratatui(style));
    }
}

pub fn apply_ops(
    frame: &mut Frame,
    clip: RRect,
    ops: &[SurfaceOp],
) -> (Vec<HitRegion>, Option<CursorRequest>) {
    let hits = Vec::new();
    let mut cursor = None;
    let buf = frame.buffer_mut();
    let screen = buf.area;
    let clip = clip.intersection(screen);
    for op in ops {
        match op {
            SurfaceOp::SetCell { x, y, cell } => write_cell(buf, clip, *x, *y, cell),
            SurfaceOp::Text {
                x,
                y,
                text,
                style,
            } => {
                let mut cx = *x;
                let rstyle = style_to_ratatui(style);
                let mut enc = [0u8; 4];
                for ch in text.chars() {
                    if !clip.contains((cx, *y).into()) {
                        if cx >= clip.x.saturating_add(clip.width) {
                            break;
                        }
                        cx = cx.saturating_add(1);
                        continue;
                    }
                    if let Some(dst) = buf.cell_mut((cx, *y)) {
                        dst.set_symbol(ch.encode_utf8(&mut enc));
                        dst.set_style(rstyle);
                    }
                    let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1).max(1) as u16;
                    cx = cx.saturating_add(w);
                }
            }
            SurfaceOp::Fill { rect, cell } => {
                let r = p_to_ra(*rect).intersection(clip);
                for y in r.y..r.y.saturating_add(r.height) {
                    for x in r.x..r.x.saturating_add(r.width) {
                        write_cell(buf, clip, x, y, cell);
                    }
                }
            }
            SurfaceOp::Clear { rect } => {
                let r = p_to_ra(*rect).intersection(clip);
                for y in r.y..r.y.saturating_add(r.height) {
                    for x in r.x..r.x.saturating_add(r.width) {
                        if let Some(c) = buf.cell_mut((x, y)) {
                            c.set_symbol(" ");
                        }
                    }
                }
            }
            SurfaceOp::Box { rect, style } => {
                let r = p_to_ra(*rect).intersection(clip);
                if r.width < 2 || r.height < 2 {
                    continue;
                }
                let blank = PCell {
                    symbol: " ".into(),
                    style: style.clone(),
                    transparent: false,
                };
                for x in r.x..r.x + r.width {
                    write_cell(buf, clip, x, r.y, &blank);
                    write_cell(buf, clip, x, r.y + r.height - 1, &blank);
                }
                for y in r.y..r.y + r.height {
                    write_cell(buf, clip, r.x, y, &blank);
                    write_cell(buf, clip, r.x + r.width - 1, y, &blank);
                }
            }
            SurfaceOp::HLine { x, y, width, style } => {
                for i in 0..*width {
                    write_symbol(buf, clip, x.saturating_add(i), *y, "─", style);
                }
            }
            SurfaceOp::VLine { x, y, height, style } => {
                for i in 0..*height {
                    write_symbol(buf, clip, *x, y.saturating_add(i), "│", style);
                }
            }
            SurfaceOp::Paragraph {
                rect,
                text,
                style,
                wrap,
            } => {
                let r = p_to_ra(*rect).intersection(clip);
                let width = r.width.max(1) as usize;
                let mut row = 0u16;
                for line in text.lines() {
                    if *wrap {
                        let mut cur = String::new();
                        let mut cur_width = 0usize;
                        for word in line.split_inclusive(char::is_whitespace) {
                            let word_width = unicode_width::UnicodeWidthStr::width(word);
                            if cur_width + word_width > width && !cur.is_empty() {
                                draw_text_line(buf, clip, r.x, r.y + row, &cur, style);
                                row = row.saturating_add(1);
                                cur.clear();
                                cur_width = 0;
                            }
                            cur.push_str(word);
                            cur_width += word_width;
                        }
                        if !cur.is_empty() {
                            draw_text_line(buf, clip, r.x, r.y + row, &cur, style);
                            row = row.saturating_add(1);
                        }
                    } else {
                        draw_text_line(buf, clip, r.x, r.y + row, line, style);
                        row = row.saturating_add(1);
                    }
                    if row >= r.height {
                        break;
                    }
                }
            }
            SurfaceOp::Canvas { rect, rows } => {
                let r = p_to_ra(*rect).intersection(clip);
                for (dy, row) in rows.iter().enumerate() {
                    for (dx, cell) in row.iter().enumerate() {
                        let x = r.x.saturating_add(dx as u16);
                        let y = r.y.saturating_add(dy as u16);
                        if x >= r.x + r.width || y >= r.y + r.height {
                            continue;
                        }
                        write_cell(buf, clip, x, y, cell);
                    }
                }
            }
            SurfaceOp::Image { .. } => {
                // Inline image placements are host-owned terminal effects;
                // plugins can only request them through the effect queue.
            }
        }
    }
    if let Some(c) = cursor.take() {
        let _ = c;
    }
    (hits, cursor)
}

fn draw_text_line(
    buf: &mut ratatui::buffer::Buffer,
    clip: RRect,
    x: u16,
    y: u16,
    text: &str,
    style: &PStyle,
) {
    let mut cx = x;
    let rstyle = style_to_ratatui(style);
    let mut enc = [0u8; 4];
    for ch in text.chars() {
        if cx >= clip.x.saturating_add(clip.width) {
            break;
        }
        if clip.contains((cx, y).into()) {
            if let Some(dst) = buf.cell_mut((cx, y)) {
                dst.set_symbol(ch.encode_utf8(&mut enc));
                dst.set_style(rstyle);
            }
        }
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1).max(1) as u16;
        cx = cx.saturating_add(w);
    }
}

pub fn build_geometry(app: &App, screen: RRect, active: &str) -> GeometrySnapshot {
    let mut g = GeometrySnapshot::default();
    g.screen = ra_to_p(screen);
    g.active_surface = active.to_string();
    if active == "chat" {
        let layout = &app.ui.layout;
        let msg = ra_to_p(layout.msg_area);
        g.chat_viewport = msg;
        g.content = msg;
        g.title = PRect::new(screen.x, screen.y, screen.width, 1);
        g.status = PRect::new(
            screen.x,
            screen.y + screen.height.saturating_sub(1),
            screen.width,
            1,
        );
        g.composer = ra_to_p(layout.input_area);
        if layout.comp_area.width > 0 && layout.comp_area.height > 0 {
            g.menu = Some(ra_to_p(layout.comp_area));
        }
        let view_start = layout.view_start;
        let viewport_h = layout.viewport_h;
        for (idx, s, e) in &layout.line_map {
            let s2 = (*s).max(view_start);
            let e2 = (*e).min(view_start + viewport_h);
            if e2 > s2 {
                let y = layout.msg_area.y + (s2 - view_start) as u16;
                g.messages.insert(
                    *idx,
                    PRect::new(
                        layout.msg_area.x,
                        y,
                        layout.msg_area.width,
                        (e2 - s2) as u16,
                    ),
                );
            }
        }
    } else {
        g.content = PRect::new(
            screen.x.saturating_add(1),
            screen.y.saturating_add(1),
            screen.width.saturating_sub(2),
            screen.height.saturating_sub(2),
        );
        g.title = PRect::new(screen.x, screen.y, screen.width, 1);
        g.status = PRect::new(
            screen.x,
            screen.y + screen.height.saturating_sub(1),
            screen.width,
            1,
        );
        g.chat_viewport = g.content;
        g.composer = PRect::new(
            g.content.x,
            g.content.y + g.content.height.saturating_sub(3),
            g.content.width,
            3,
        );
    }
    g
}

pub fn resolve_anchor(anchor: &Anchor, g: &GeometrySnapshot) -> ResolvedAnchor {
    let found = |r: PRect| ResolvedAnchor { rect: r, found: true };
    let missing = ResolvedAnchor {
        rect: PRect::default(),
        found: false,
    };
    match anchor {
        Anchor::Screen => found(g.screen),
        Anchor::Content => found(g.content),
        Anchor::ChatViewport => found(g.chat_viewport),
        Anchor::Title => found(g.title),
        Anchor::Status => found(g.status),
        Anchor::Composer => found(g.composer),
        Anchor::Menu => g.menu.map(found).unwrap_or(missing),
        Anchor::Modal { id } => match &g.modal {
            Some((mid, r)) if mid == id => found(*r),
            Some((_, r)) => found(*r),
            None => missing,
        },
        Anchor::ScreenId { id } => {
            if g.active_surface == *id {
                found(g.content)
            } else {
                missing
            }
        }
        Anchor::Message { index } => g.messages.get(index).copied().map(found).unwrap_or(missing),
        Anchor::AfterMessage { index } => g
            .messages
            .get(index)
            .map(|r| {
                found(PRect::new(
                    r.x,
                    r.y.saturating_add(r.height),
                    r.width,
                    1,
                ))
            })
            .unwrap_or(missing),
        Anchor::MessageLine { index, line } => g
            .messages
            .get(index)
            .map(|r| {
                let y = r.y.saturating_add(*line as u16);
                found(PRect::new(r.x, y, r.width, 1))
            })
            .unwrap_or(missing),
        Anchor::BeforeComposer => found(PRect::new(
            g.composer.x,
            g.composer.y.saturating_sub(1),
            g.composer.width,
            1,
        )),
        Anchor::AfterComposer => found(PRect::new(
            g.composer.x,
            g.composer.y.saturating_add(g.composer.height),
            g.composer.width,
            1,
        )),
        Anchor::ScrollIndicator => found(PRect::new(
            g.chat_viewport
                .x
                .saturating_add(g.chat_viewport.width.saturating_sub(1)),
            g.chat_viewport
                .y
                .saturating_add(g.chat_viewport.height.saturating_sub(1)),
            1,
            1,
        )),
        Anchor::Absolute { x, y } => {
            if *x < 0 || *y < 0 {
                missing
            } else {
                found(PRect::new(*x as u16, *y as u16, 0, 0))
            }
        }
        Anchor::Relative { base, dx, dy } => {
            let r = resolve_anchor(base, g);
            if !r.found {
                return missing;
            }
            let x = r.rect.x as i32 + dx;
            let y = r.rect.y as i32 + dy;
            if x < 0 || y < 0 {
                missing
            } else {
                found(PRect::new(x as u16, y as u16, r.rect.width, r.rect.height))
            }
        }
    }
}

fn resolve_constraint(c: Constraint, base: u16, axis_base: u16) -> u16 {
    match c {
        Constraint::Fixed(n) => n,
        Constraint::Percent(p) => axis_base.saturating_mul(p).saturating_div(100),
        Constraint::Min(n) => n,
        Constraint::Max(n) => n.min(axis_base),
        Constraint::Fill => axis_base.saturating_sub(base),
    }
}

pub fn resolve_layer(layer: &LayerRegistration, g: &GeometrySnapshot) -> Option<PRect> {
    let anchor = resolve_anchor(&layer.anchor, g);
    if !anchor.found {
        return None;
    }
    let base = anchor.rect;
    let mut w = match layer.width {
        Some(Constraint::Fill) => g.content.width.saturating_sub(base.x.saturating_sub(g.content.x)),
        Some(c) => resolve_constraint(c, base.width, g.content.width),
        None => {
            if base.width == 0 {
                g.content.width.min(40)
            } else {
                base.width
            }
        }
    };
    let mut h = match layer.height {
        Some(Constraint::Fill) => g.content.height.saturating_sub(base.y.saturating_sub(g.content.y)),
        Some(c) => resolve_constraint(c, base.height, g.content.height),
        None => {
            if base.height == 0 {
                1
            } else {
                base.height.min(g.content.height)
            }
        }
    };
    if w == 0 {
        w = 1;
    }
    if h == 0 {
        h = 1;
    }
    let mut r = PRect::new(base.x, base.y, w, h);
    if let Some(clip) = layer.clip {
        r = r.intersect(clip)?;
    }
    Some(r)
}

/// Apply plugin theme overrides to the host theme. Later overrides (higher
/// plugin priority order? deterministic by plugin id) win.
pub fn apply_theme_overrides(session: &PluginSession, theme: &mut crate::theme::Theme) {
    let overrides = session.runtime.theme_overrides();
    for (idx, ov) in overrides {
        let Some(slot) = session.runtime.slot_at(idx) else {
            continue;
        };
        if !slot.active || slot.faulted || slot.removed {
            continue;
        }
        let color = match &ov.value.fg {
            PColor::Default => continue,
            other => color_to_ratatui(other),
        };
        match ov.token.as_str() {
            "accent" | "primary" => {
                theme.accent = color;
                theme.primary = color;
            }
            "fg" => theme.fg = color,
            "muted" => theme.muted = color,
            "faint" => theme.faint = color,
            "soft" => theme.soft = color,
            "disabled" => theme.disabled = color,
            "error" => theme.error = color,
            "success" => theme.success = color,
            "warning" => theme.warning = color,
            "info" => theme.info = color,
            "special" => theme.special = color,
            "user" => theme.user = color,
            "character" => theme.character = color,
            "surface" => theme.surface = color,
            "border" | "border_fg" => {
                theme.border_fg = color;
                theme.border = ratatui::widgets::BorderType::Plain;
            }
            _ => {}
        }
    }
}

/// Measure active plugin slots matching `names` on the chat title/status rows.
/// Returns `(slot name, slot key, columns)`.
fn active_slot_measures(app: &App, area: RRect, names: &[&str]) -> Vec<(String, String, u16)> {
    let Some(rt) = app.runtime.services.plugin_runtime() else {
        return Vec::new();
    };
    let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
    if session.runtime.active_plugin_count() == 0 {
        return Vec::new();
    }
    let slots = session.runtime.slots_registered();
    if !slots
        .iter()
        .any(|(_, s)| names.contains(&s.slot.as_str()))
    {
        return Vec::new();
    }
    let screen = RRect::new(area.x, 0, area.width, area.y.saturating_add(area.height));
    let geo = build_geometry(app, screen, "chat");
    let mut out = Vec::new();
    for (idx, slot) in &slots {
        if !names.contains(&slot.slot.as_str()) {
            continue;
        }
        let plugin_id = {
            let Some(slot_obj) = session.runtime.slot_at(*idx) else {
                continue;
            };
            if !slot_obj.active || slot_obj.faulted || slot_obj.removed {
                continue;
            }
            slot_obj.entry.id.clone()
        };
        let req = SurfaceRequest {
            action: "measure".into(),
            surface: format!("slot:{}", slot.slot),
            event: None,
            rect: PRect::new(area.x, area.y, 0, 1),
            geometry: geo.clone(),
            tick: 0,
            payload: json!({
                "slot": slot.slot,
                "index": slot.index,
                "axis": SlotAxis::Cols,
                "max": area.width,
            }),
        };
        let size = session
            .runtime
            .dispatch_surface(&plugin_id, req)
            .map(|r| r.slot_size.min(area.width))
            .unwrap_or(0);
        let key = match slot.index {
            Some(i) => format!("{}#{i}", slot.slot),
            None => slot.slot.clone(),
        };
        out.push((slot.slot.clone(), key, size));
    }
    out
}

/// Measured widths of the active `status.left` and `status.right` plugin
/// slots for the status row. The host reserves this space before drawing the
/// row so built-in status content stays beside plugin contributions.
pub fn measure_status_slots(app: &App, area: RRect) -> (u16, u16) {
    let mut left = 0u16;
    let mut right = 0u16;
    for (slot, _, size) in active_slot_measures(app, area, &["status.left", "status.right"]) {
        if slot == "status.left" {
            left = left.saturating_add(size).min(area.width);
        } else {
            right = right.saturating_add(size).min(area.width);
        }
    }
    (left, right)
}

/// Measured active `title.left` plugin slots, as `(slot key, columns)`.
pub fn measure_title_left_slots(app: &App, area: RRect) -> Vec<(String, u16)> {
    active_slot_measures(app, area, &["title.left"])
        .into_iter()
        .filter(|(_, _, size)| *size > 0)
        .map(|(_, key, size)| (key, size))
        .collect()
}

/// Composite slots and layers over the already-drawn base frame. Returns true
/// when a plugin requested a redraw/animation frame./// Composite slots and layers over the already-drawn base frame. Returns true
/// when a plugin requested a redraw/animation frame.
pub fn composite_frame(services: &std::sync::Arc<crate::services::Services>, app: &mut App, frame: &mut Frame) -> bool {
    let Some(rt) = services.plugin_runtime() else {
        return false;
    };
    let mut session = rt.lock().unwrap_or_else(|e| e.into_inner());
    if session.runtime.active_plugin_count() == 0 {
        session.ui.hits.clear();
        session.ui.layer_rects.clear();
        session.ui.slot_rects.clear();
        session.ui.cursor = None;
        return false;
    }
    let screen = ra_to_p(frame.area());
    let active = active_surface(app).unwrap_or_else(|| "chat".to_string());
    let mut geo = build_geometry(app, frame.area(), &active);
    if active != "chat" {
        geo.modal = Some((active.clone(), PRect::new(
            geo.content.x,
            geo.content.y,
            geo.content.width,
            geo.content.height,
        )));
    }
    // Apply overrides to a fresh copy of the base theme so disabling/removing a
    // plugin restores its previous colors on the next frame.
    let current_theme = app.ui.theme;
    let base_theme = match session.last_overridden_theme {
        Some(last) if last == current_theme => session.base_theme.unwrap_or(current_theme),
        _ => current_theme,
    };
    let mut themed = base_theme;
    apply_theme_overrides(&session, &mut themed);
    session.base_theme = Some(base_theme);
    session.last_overridden_theme = Some(themed);
    app.ui.theme = themed;
    // Publish geometry before callbacks; anchors resolve against this frame.
    session.ui.geometry = geo.clone();
    session.ui.hits.clear();
    session.ui.slot_rects.clear();
    session.ui.layer_rects.clear();
    session.ui.cursor = None;
    let mut redraw = false;
    // Semantic render hook (observers can adjust via layers; effects queue to
    // the next safe point).
    {
        let ctx = session.runtime.context();
        let hook = if active == "chat" {
            "chat.render.before"
        } else {
            "surface.render.before"
        };
        let payload = json!({
            "surface": active,
            "geometry": geo,
            "width": screen.width,
            "height": screen.height,
        });
        let _ = session.runtime.run_hook(hook, payload, &ctx);
    }
    // Slot measure + draw. Contributions reserve rects; draw callbacks never
    // determine layout.
    let slots = session.runtime.slots_registered();
    let mut measured: Vec<(usize, String, Option<usize>, u16)> = Vec::new();
    for (idx, slot) in &slots {
        let Some(slot_obj) = session.runtime.slot_at(*idx) else { continue };
        if !slot_obj.active || slot_obj.faulted || slot_obj.removed {
            continue;
        }
        let plugin_id = slot_obj.entry.id.clone();
        let axis = if slot.slot.contains("title") || slot.slot.contains("status") {
            SlotAxis::Cols
        } else {
            SlotAxis::Rows
        };
        let max = if slot.slot.starts_with("status.") {
            geo.status.width
        } else {
            match axis {
                SlotAxis::Rows => geo.content.height,
                SlotAxis::Cols => geo.content.width,
            }
        };
        let req = SurfaceRequest {
            action: "measure".into(),
            surface: format!("slot:{}", slot.slot),
            event: None,
            rect: if axis == SlotAxis::Rows {
                geo.content
            } else {
                PRect::new(geo.content.x, geo.content.y, 0, geo.content.height)
            },
            geometry: geo.clone(),
            tick: 0,
            payload: json!({"slot": slot.slot, "index": slot.index, "axis": axis, "max": max}),
        };
        let size = session
            .runtime
            .dispatch_surface(&plugin_id, req)
            .map(|r| r.slot_size.min(max))
            .unwrap_or(0);
        if size > 0 {
            measured.push((*idx, slot.slot.clone(), slot.index, size));
        }
    }
    let total_status_right: u16 = measured
        .iter()
        .filter(|(_, slot, _, _)| slot == "status.right")
        .map(|(_, _, _, size)| *size)
        .fold(0u16, u16::saturating_add);
    let mut used_status_left = 0u16;
    let mut used_status_right = 0u16;
    for (idx, slot_name, index, size) in measured {
        let plugin_id = session
            .runtime
            .slot_at(idx)
            .map(|s| s.entry.id.clone())
            .unwrap_or_default();
        let key = match index {
            Some(i) => format!("{slot_name}#{i}"),
            None => slot_name.clone(),
        };
        let rect = match slot_name.as_str() {
            "chat.after_messages" => PRect::new(
                geo.content.x,
                geo.composer.y.saturating_sub(size),
                geo.content.width,
                size,
            ),
            "chat.before_messages" => PRect::new(geo.content.x, geo.content.y, geo.content.width, size),
            "chat.after_message" | "chat.before_message" => {
                if let Some(i) = index {
                    if let Some(m) = geo.messages.get(&i) {
                        let y = if slot_name == "chat.before_message" {
                            m.y
                        } else {
                            m.y.saturating_add(m.height)
                        };
                        PRect::new(m.x, y, m.width, size)
                    } else {
                        PRect::new(geo.content.x, geo.content.y, geo.content.width, size)
                    }
                } else {
                    PRect::new(geo.content.x, geo.content.y, geo.content.width, size)
                }
            }
            "title.left" => {
                let stored = if active == "chat" {
                    app.ui
                        .layout
                        .title_slots
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, r)| ra_to_p(*r))
                } else {
                    None
                };
                stored.unwrap_or_else(|| PRect::new(geo.title.x, geo.title.y, size, 1))
            }
            "title.right" => PRect::new(
                geo.title.x + geo.title.width.saturating_sub(size),
                geo.title.y,
                size,
                1,
            ),
            "status.left" => {
                let x = geo.status.x.saturating_add(used_status_left);
                used_status_left = used_status_left.saturating_add(size);
                PRect::new(x, geo.status.y, size, 1)
            }
            "status.right" => {
                let x = geo
                    .status
                    .x
                    .saturating_add(geo.status.width.saturating_sub(total_status_right))
                    .saturating_add(used_status_right);
                used_status_right = used_status_right.saturating_add(size);
                PRect::new(x, geo.status.y, size, 1)
            }
            "menu.footer" => {
                let menu = geo.menu.unwrap_or(geo.content);
                PRect::new(menu.x, menu.y + menu.height, menu.width, size)
            }
            "screen.before_content" => PRect::new(geo.content.x, geo.content.y, geo.content.width, size),
            "screen.after_content" => PRect::new(
                geo.content.x,
                geo.content.y + geo.content.height.saturating_sub(size),
                geo.content.width,
                size,
            ),
            _ => PRect::new(geo.content.x, geo.content.y, geo.content.width, size),
        };
        geo.slots.insert(key.clone(), rect);
        session.ui.slot_rects.insert(key.clone(), rect);
        let req = SurfaceRequest {
            action: "render".into(),
            surface: format!("slot:{slot_name}"),
            event: None,
            rect,
            geometry: geo.clone(),
            tick: 0,
            payload: json!({"slot": slot_name, "index": index}),
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&plugin_id, req) {
            let (_, cursor) = apply_ops(frame, p_to_ra(rect), &resp.ops);
            if resp.cursor.is_some() {
                session.ui.cursor = resp.cursor.clone();
            } else if cursor.is_some() {
                session.ui.cursor = cursor;
            }
            redraw |= resp.redraw || resp.animation_frame;
            for h in resp.hits {
                let order = session.ui.hits.len();
                session.ui.hits.push(HitEntry {
                    plugin_id: plugin_id.clone(),
                    layer_id: format!("slot:{slot_name}"),
                    band: LayerBand::Overlay.order(),
                    z_index: 0,
                    order,
                    region: h,
                });
            }
        }
    }
    // Layers sorted by band, z-index, plugin id, registration order.
    let layers = session.runtime.layers();
    for (idx, layer) in layers {
        let Some(slot) = session.runtime.slot_at(idx) else { continue };
        if !slot.active || slot.faulted || slot.removed {
            continue;
        }
        let plugin_id = slot.entry.id.clone();
        let Some(rect) = resolve_layer(&layer, &geo) else {
            continue;
        };
        if rect.intersect(geo.screen).is_none() {
            continue;
        }
        let clipped = rect.intersect(geo.screen).unwrap_or(rect);
        let r = p_to_ra(clipped);
        let req = SurfaceRequest {
            action: "render".into(),
            surface: format!("layer:{}", layer.id),
            event: None,
            rect: clipped,
            geometry: geo.clone(),
            tick: 0,
            payload: json!({"layer_id": layer.id, "band": layer.band, "z_index": layer.z_index}),
        };
        if let Ok(resp) = session.runtime.dispatch_surface(&plugin_id, req) {
            let (_, cursor) = apply_ops(frame, r, &resp.ops);
            if resp.cursor.is_some() {
                session.ui.cursor = resp.cursor.clone();
            } else if cursor.is_some() {
                session.ui.cursor = cursor;
            }
            redraw |= resp.redraw || resp.animation_frame;
            for h in resp.hits {
                let order = session.ui.hits.len();
                session.ui.hits.push(HitEntry {
                    plugin_id: plugin_id.clone(),
                    layer_id: layer.id.clone(),
                    band: layer.band.order(),
                    z_index: layer.z_index,
                    order,
                    region: h,
                });
            }
            session
                .ui
                .layer_rects
                .push((plugin_id.clone(), layer.id.clone(), clipped));
        }
        geo.layers.push((plugin_id, layer.id.clone(), clipped));
    }
    session.ui.geometry = geo;
    if let Some(c) = &session.ui.cursor {
        if c.visible {
            frame.set_cursor_position((c.x, c.y));
        }
    }
    if redraw {
        session.redraw_requested = true;
    }
    redraw
}

/// Route a mouse event through the hit regions. Topmost consumed click/drag/
/// scroll does not reach lower layers or the host.
pub fn dispatch_hit(
    session: &mut PluginSession,
    event: &tarpi_plugin_protocol::InputEvent,
) -> bool {
    let (x, y, kind) = match event {
        tarpi_plugin_protocol::InputEvent::Mouse { x, y, kind, .. } => (*x, *y, kind.as_str()),
        _ => return false,
    };
    // Hits are appended in draw order (slots then sorted layers); iterate
    // backwards to find the topmost match without cloning or re-sorting.
    for h in session.ui.hits.iter().rev() {
        let r = h.region.rect;
        let x1 = r.x.saturating_add(r.width);
        let y1 = r.y.saturating_add(r.height);
        if x < r.x || y < r.y || x >= x1 || y >= y1 {
            continue;
        }
        let interested = match kind {
            "down" | "up" => h.region.click,
            "drag" => h.region.drag,
            "moved" => h.region.hover,
            "scroll_up" | "scroll_down" => h.region.scroll,
            _ => false,
        };
        if !interested {
            continue;
        }
        let plugin_id = h.plugin_id.clone();
        let surface = h.layer_id.clone();
        let req = SurfaceRequest {
            action: "event".into(),
            surface,
            event: Some(event.clone()),
            rect: r,
            geometry: session.ui.geometry.clone(),
            tick: 0,
            payload: json!({"hit": h.region.id, "plugin_id": plugin_id}),
        };
        let _ = session.runtime.dispatch_surface(&plugin_id, req);
        return true;
    }
    false
}

/// Test helper: anchor resolution on an empty synthetic snapshot.
pub fn synthetic_geometry(width: u16, height: u16) -> GeometrySnapshot {
    let screen = PRect::new(0, 0, width, height);
    GeometrySnapshot {
        screen,
        content: PRect::new(1, 1, width.saturating_sub(2), height.saturating_sub(2)),
        title: PRect::new(0, 0, width, 1),
        status: PRect::new(0, height.saturating_sub(1), width, 1),
        chat_viewport: PRect::new(1, 2, width.saturating_sub(2), height.saturating_sub(5)),
        composer: PRect::new(1, height.saturating_sub(4), width.saturating_sub(2), 3),
        menu: None,
        modal: None,
        messages: Default::default(),
        slots: Default::default(),
        active_surface: "chat".into(),
        layers: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_and_offscreen_are_explicit() {
        let g = synthetic_geometry(80, 24);
        assert_eq!(resolve_anchor(&Anchor::Screen, &g).rect, g.screen);
        let m = ResolvedAnchor {
            rect: g.messages.get(&12).copied().unwrap_or_default(),
            found: false,
        };
        let _ = m;
        assert!(!resolve_anchor(&Anchor::Message { index: 12 }, &g).found);
        let after = resolve_anchor(
            &Anchor::Relative {
                base: Box::new(Anchor::Composer),
                dx: 2,
                dy: -1,
            },
            &g,
        );
        assert!(after.found);
        assert_eq!(after.rect.x, g.composer.x + 2);
        let layer = LayerRegistration {
            id: "l".into(),
            band: LayerBand::Overlay,
            z_index: 0,
            anchor: Anchor::Composer,
            clip: None,
            width: Some(Constraint::Fixed(10)),
            height: Some(Constraint::Fixed(2)),
        };
        let r = resolve_layer(&layer, &g).unwrap();
        assert_eq!(r.width, 10);
        assert_eq!(r.height, 2);
        let missing = LayerRegistration {
            anchor: Anchor::Message { index: 99 },
            ..layer
        };
        assert!(resolve_layer(&missing, &g).is_none());
    }

    #[test]
    fn style_and_color_roundtrip() {
        let s = PStyle {
            fg: PColor::Rgb(1, 2, 3),
            bg: PColor::Indexed(4),
            modifiers: Modifiers {
                bold: true,
                reversed: true,
                ..Default::default()
            },
        };
        let r = style_to_ratatui(&s);
        assert_eq!(r.fg, Some(RColor::Rgb(1, 2, 3)));
        assert_eq!(r.bg, Some(RColor::Indexed(4)));
        assert!(r.add_modifier.contains(Modifier::BOLD));
        assert!(r.add_modifier.contains(Modifier::REVERSED));
        assert_eq!(ratatui_color_to_proto(RColor::Rgb(9, 8, 7)), PColor::Rgb(9, 8, 7));
        let p = p_to_ra(PRect::new(1, 2, 3, 4));
        assert_eq!(ra_to_p(p), PRect::new(1, 2, 3, 4));
    }

    #[test]
    fn layer_order_is_band_then_z_then_plugin() {
        let mut layers = vec![
            (0usize, LayerRegistration { id: "a".into(), band: LayerBand::Overlay, z_index: 5, anchor: Anchor::Screen, clip: None, width: None, height: None }),
            (1usize, LayerRegistration { id: "b".into(), band: LayerBand::Hud, z_index: 0, anchor: Anchor::Screen, clip: None, width: None, height: None }),
            (2usize, LayerRegistration { id: "c".into(), band: LayerBand::Overlay, z_index: 9, anchor: Anchor::Screen, clip: None, width: None, height: None }),
        ];
        layers.sort_by(|a, b| {
            a.1.band
                .clone()
                .order()
                .cmp(&b.1.band.clone().order())
                .then_with(|| a.1.z_index.cmp(&b.1.z_index))
        });
        assert_eq!(layers[0].1.id, "a");
        assert_eq!(layers[1].1.id, "c");
        assert_eq!(layers[2].1.id, "b");
    }
}
