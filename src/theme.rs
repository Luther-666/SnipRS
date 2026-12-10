use std::f32::consts::PI;

use crate::raster::{
    Color, PointF, RectI, draw_capsule_canvas, fill_rect_canvas, fill_rounded_rect_canvas,
    stroke_rect_1px_canvas,
};
use crate::win_gdi::SurfaceCanvas;

// ============================================================================
// Untitled UI Dark Mode Color Tokens
// ============================================================================

pub const BG_APP: Color = Color::rgb(13, 13, 15);
pub const BG_SIDEBAR: Color = Color::rgb(19, 19, 22);
pub const BG_SURFACE: Color = Color::rgb(24, 24, 28);
pub const BG_ELEVATED: Color = Color::rgb(28, 28, 33);
pub const BG_HOVER: Color = Color::rgb(34, 34, 39);
pub const BG_ACTIVE: Color = Color::rgb(38, 38, 45);

pub const BORDER_SUBTLE: Color = Color::rgb(38, 38, 43);
pub const BORDER_STRONG: Color = Color::rgb(46, 46, 54);

pub const TEXT_PRIMARY: Color = Color::rgb(244, 244, 245);
pub const TEXT_SECONDARY: Color = Color::rgb(161, 161, 170);
pub const TEXT_MUTED: Color = Color::rgb(113, 113, 122);

pub const STATUS_GREEN: Color = Color::rgb(34, 197, 94);
pub const ACCENT_FOCUS: Color = Color::rgb(59, 130, 246);
pub const DANGER: Color = Color::rgb(239, 68, 68);

const BORDER_HOVER: Color = Color::rgb(63, 63, 74);
const BORDER_ACTIVE: Color = Color::rgb(74, 74, 88);
const ACCENT_FOCUS_HOVER: Color = Color::rgb(78, 146, 250);

// ============================================================================
// Procedural Monochrome Vector Icons (14–16px)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Brand,
    Editor,
    Recent,
    Settings,
    CollapseLeft,
    ExpandRight,
    RectSnip,
    WindowSnip,
    Freeform,
    Fullscreen,
    ColorPicker,
    Folder,
    Pin,
    Search,
    Refresh,
    Copy,
    Save,
    Open,
    Ocr,
    Check,
    Tray,
}

#[inline]
fn pt(cx: i32, cy: i32, dx: f32, dy: f32) -> PointF {
    PointF {
        x: cx as f32 + 0.5 + dx,
        y: cy as f32 + 0.5 + dy,
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn seg(
    canvas: &mut SurfaceCanvas<'_>,
    cx: i32,
    cy: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    color: Color,
) {
    draw_capsule_canvas(
        canvas,
        pt(cx, cy, x0, y0),
        pt(cx, cy, x1, y1),
        radius,
        color,
    );
}

fn polyline(
    canvas: &mut SurfaceCanvas<'_>,
    cx: i32,
    cy: i32,
    pts: &[(f32, f32)],
    closed: bool,
    radius: f32,
    color: Color,
) {
    if pts.len() < 2 {
        return;
    }
    for pair in pts.windows(2) {
        seg(
            canvas, cx, cy, pair[0].0, pair[0].1, pair[1].0, pair[1].1, radius, color,
        );
    }
    if closed && let (Some(&last), Some(&first)) = (pts.last(), pts.first()) {
        seg(
            canvas, cx, cy, last.0, last.1, first.0, first.1, radius, color,
        );
    }
}

fn draw_circle_filled(
    canvas: &mut SurfaceCanvas<'_>,
    fcx: f32,
    fcy: f32,
    radius: f32,
    color: Color,
) {
    if radius <= 0.0 || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    let x0 = ((fcx - radius - 1.5).floor() as i32).max(0);
    let y0 = ((fcy - radius - 1.5).floor() as i32).max(0);
    let x1 = ((fcx + radius + 1.5).ceil() as i32).min(canvas.width as i32);
    let y1 = ((fcy + radius + 1.5).ceil() as i32).min(canvas.height as i32);

    for py in y0..y1 {
        let dy = py as f32 + 0.5 - fcy;
        let dy2 = dy * dy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - fcx;
            let dist = (dx * dx + dy2).sqrt() - radius;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = ((cov * f32::from(color.a)).round() as u32).min(255) as u8;
                canvas.blend_pixel_rgba(px, py, color.r, color.g, color.b, a);
            }
        }
    }
}

fn draw_circle_ring(
    canvas: &mut SurfaceCanvas<'_>,
    fcx: f32,
    fcy: f32,
    radius: f32,
    half_stroke: f32,
    color: Color,
) {
    if radius <= 0.0 || half_stroke <= 0.0 || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    let outer = radius + half_stroke + 1.5;
    let x0 = ((fcx - outer).floor() as i32).max(0);
    let y0 = ((fcy - outer).floor() as i32).max(0);
    let x1 = ((fcx + outer).ceil() as i32).min(canvas.width as i32);
    let y1 = ((fcy + outer).ceil() as i32).min(canvas.height as i32);

    for py in y0..y1 {
        let dy = py as f32 + 0.5 - fcy;
        let dy2 = dy * dy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - fcx;
            let d = ((dx * dx + dy2).sqrt() - radius).abs();
            let cov = (half_stroke + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = ((cov * f32::from(color.a)).round() as u32).min(255) as u8;
                canvas.blend_pixel_rgba(px, py, color.r, color.g, color.b, a);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_arc(
    canvas: &mut SurfaceCanvas<'_>,
    cx: i32,
    cy: i32,
    radius: f32,
    start_deg: f32,
    sweep_deg: f32,
    stroke_r: f32,
    color: Color,
) {
    let steps = 16usize;
    let mut prev = None;
    for i in 0..=steps {
        let frac = i as f32 / steps as f32;
        let rad = (start_deg + sweep_deg * frac) * (PI / 180.0);
        let p = (rad.cos() * radius, rad.sin() * radius);
        if let Some((px, py)) = prev {
            seg(canvas, cx, cy, px, py, p.0, p.1, stroke_r, color);
        }
        prev = Some(p);
    }
}

/// Draw a crisp 14–16px monochrome vector icon centered at `(cx, cy)`.
pub fn draw_icon(canvas: &mut SurfaceCanvas<'_>, icon: IconKind, cx: i32, cy: i32, color: Color) {
    if canvas.width == 0 || canvas.height == 0 {
        return;
    }
    let fcx = cx as f32 + 0.5;
    let fcy = cy as f32 + 0.5;
    let s = 0.62; // ~1.25px crisp monochrome stroke

    match icon {
        IconKind::Brand => {
            // 6-ray geometric asterisk / crop star mark
            let r = 6.2;
            let hr = 0.85;
            for deg in [0.0f32, 60.0, 120.0] {
                let rad = deg * (PI / 180.0);
                let dx = rad.cos() * r;
                let dy = rad.sin() * r;
                seg(canvas, cx, cy, -dx, -dy, dx, dy, hr, color);
            }
            draw_circle_filled(canvas, fcx, fcy, 1.8, color);
        }
        IconKind::Editor => {
            // Minimalist edit pencil + baseline
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-5.2, 5.2),
                    (-4.0, 1.4),
                    (2.8, -5.4),
                    (5.4, -2.8),
                    (-1.4, 4.0),
                ],
                true,
                s,
                color,
            );
            seg(canvas, cx, cy, 1.2, -3.8, 3.8, -1.2, s, color);
            seg(canvas, cx, cy, -1.0, 5.5, 5.5, 5.5, s, color);
        }
        IconKind::Recent => {
            // Minimalist clock icon
            draw_circle_ring(canvas, fcx, fcy, 5.8, s, color);
            seg(canvas, cx, cy, 0.0, -3.6, 0.0, 0.2, s, color);
            seg(canvas, cx, cy, 0.0, 0.2, 2.8, 1.8, s, color);
        }
        IconKind::Settings => {
            // Crisp 8-tooth minimalist gear
            draw_circle_ring(canvas, fcx, fcy, 4.3, s, color);
            draw_circle_ring(canvas, fcx, fcy, 1.8, 0.55, color);
            for i in 0..8 {
                let rad = (i as f32) * (PI / 4.0);
                let c = rad.cos();
                let sn = rad.sin();
                seg(
                    canvas,
                    cx,
                    cy,
                    c * 4.5,
                    sn * 4.5,
                    c * 6.3,
                    sn * 6.3,
                    0.7,
                    color,
                );
            }
        }
        IconKind::CollapseLeft => {
            // Double left chevron <<
            polyline(
                canvas,
                cx,
                cy,
                &[(0.4, -4.2), (-3.6, 0.0), (0.4, 4.2)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(4.6, -4.2), (0.6, 0.0), (4.6, 4.2)],
                false,
                s,
                color,
            );
        }
        IconKind::ExpandRight => {
            // Double right chevron >>
            polyline(
                canvas,
                cx,
                cy,
                &[(-4.6, -4.2), (-0.6, 0.0), (-4.6, 4.2)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(-0.4, -4.2), (3.6, 0.0), (-0.4, 4.2)],
                false,
                s,
                color,
            );
        }
        IconKind::RectSnip => {
            // 4 corner crop brackets + subtle center crosshair
            let x = 5.8;
            let y = 4.8;
            let k = 2.8;
            polyline(
                canvas,
                cx,
                cy,
                &[(-x, -y + k), (-x, -y), (-x + k, -y)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, -y), (x, -y), (x, -y + k)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(-x, y - k), (-x, y), (-x + k, y)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, y), (x, y), (x, y - k)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, -2.0, 0.0, 2.0, 0.0, 0.55, color);
            seg(canvas, cx, cy, 0.0, -2.0, 0.0, 2.0, 0.55, color);
        }
        IconKind::WindowSnip => {
            // Window frame with title bar + 2 control dots
            polyline(
                canvas,
                cx,
                cy,
                &[(-6.0, -4.8), (6.0, -4.8), (6.0, 4.8), (-6.0, 4.8)],
                true,
                s,
                color,
            );
            seg(canvas, cx, cy, -6.0, -1.8, 6.0, -1.8, s, color);
            draw_circle_filled(canvas, fcx - 3.6, fcy - 3.3, 0.85, color);
            draw_circle_filled(canvas, fcx - 1.4, fcy - 3.3, 0.85, color);
        }
        IconKind::Freeform => {
            // Smooth closed lasso loop + short knot tail
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-5.4, 0.4),
                    (-5.0, -3.2),
                    (-1.4, -5.2),
                    (3.2, -4.4),
                    (5.6, -1.2),
                    (4.4, 2.4),
                    (0.8, 3.6),
                    (-3.4, 3.0),
                ],
                true,
                s,
                color,
            );
            draw_circle_filled(canvas, fcx - 1.4, fcy + 3.4, 1.1, color);
            seg(canvas, cx, cy, -1.4, 3.6, -0.2, 6.0, s, color);
        }
        IconKind::Fullscreen => {
            // 4 outward-pointing corner expand arrows
            let x = 5.8;
            let y = 5.0;
            let k = 3.0;
            polyline(
                canvas,
                cx,
                cy,
                &[(-x, -y + k), (-x, -y), (-x + k, -y)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, -x, -y, -2.4, -1.8, s, color);

            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, -y), (x, -y), (x, -y + k)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, x, -y, 2.4, -1.8, s, color);

            polyline(
                canvas,
                cx,
                cy,
                &[(-x, y - k), (-x, y), (-x + k, y)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, -x, y, -2.4, 1.8, s, color);

            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, y), (x, y), (x, y - k)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, x, y, 2.4, 1.8, s, color);
        }
        IconKind::ColorPicker => {
            // Diagonal eyedropper pipette
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-5.6, 5.6),
                    (-4.2, 2.2),
                    (1.0, -3.0),
                    (3.0, -1.0),
                    (-2.2, 4.2),
                ],
                true,
                s,
                color,
            );
            seg(canvas, cx, cy, -0.2, -4.2, 4.2, 0.2, s, color);
            polyline(
                canvas,
                cx,
                cy,
                &[(1.6, -3.6), (3.8, -5.6), (5.6, -3.8), (3.6, -1.6)],
                false,
                s,
                color,
            );
        }
        IconKind::Folder => {
            // Crisp folder silhouette with top-left tab
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-6.0, -4.8),
                    (-1.4, -4.8),
                    (0.2, -3.0),
                    (6.0, -3.0),
                    (6.0, 4.8),
                    (-6.0, 4.8),
                ],
                true,
                s,
                color,
            );
        }
        IconKind::Pin => {
            // Diagonal pushpin / thumbtack
            seg(canvas, cx, cy, -5.6, 5.6, -1.6, 1.6, s, color);
            seg(canvas, cx, cy, -3.8, -0.6, 0.6, 3.8, s, color);
            seg(canvas, cx, cy, -2.6, 0.6, 1.6, -3.6, s, color);
            seg(canvas, cx, cy, -0.6, 2.6, 3.6, -1.6, s, color);
            seg(canvas, cx, cy, 0.8, -4.8, 4.8, -0.8, s, color);
        }
        IconKind::Search => {
            // Magnifying glass
            draw_circle_ring(canvas, fcx - 1.2, fcy - 1.2, 4.2, s, color);
            seg(canvas, cx, cy, 2.0, 2.0, 5.8, 5.8, 0.72, color);
        }
        IconKind::Refresh => {
            // Circular clockwise refresh arc + arrowhead
            draw_arc(canvas, cx, cy, 5.0, -45.0, 285.0, s, color);
            polyline(
                canvas,
                cx,
                cy,
                &[(1.2, -5.4), (4.4, -3.6), (4.8, -6.4)],
                false,
                s,
                color,
            );
        }
        IconKind::Copy => {
            // Overlapping front and back sheets
            polyline(
                canvas,
                cx,
                cy,
                &[(-1.6, -1.6), (5.2, -1.6), (5.2, 5.4), (-1.6, 5.4)],
                true,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-3.2, 2.0),
                    (-5.2, 2.0),
                    (-5.2, -5.2),
                    (1.8, -5.2),
                    (1.8, -3.2),
                ],
                false,
                s,
                color,
            );
        }
        IconKind::Save => {
            // Minimalist floppy disk
            polyline(
                canvas,
                cx,
                cy,
                &[
                    (-5.4, -5.4),
                    (3.0, -5.4),
                    (5.4, -3.0),
                    (5.4, 5.4),
                    (-5.4, 5.4),
                ],
                true,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(-2.8, -5.4), (-2.8, -1.6), (2.2, -1.6), (2.2, -5.4)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(-3.0, 5.4), (-3.0, 1.4), (3.0, 1.4), (3.0, 5.4)],
                false,
                s,
                color,
            );
        }
        IconKind::Open => {
            // Open / load box with upward arrow
            polyline(
                canvas,
                cx,
                cy,
                &[(-5.6, 0.8), (-5.6, 5.2), (5.6, 5.2), (5.6, 0.8)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, 0.0, 2.0, 0.0, -5.2, s, color);
            polyline(
                canvas,
                cx,
                cy,
                &[(-3.0, -2.2), (0.0, -5.2), (3.0, -2.2)],
                false,
                s,
                color,
            );
        }
        IconKind::Ocr => {
            // Corner scanner brackets enclosing 3 short text lines
            let x = 5.8;
            let y = 5.4;
            let k = 2.6;
            polyline(
                canvas,
                cx,
                cy,
                &[(-x, -y + k), (-x, -y), (-x + k, -y)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, -y), (x, -y), (x, -y + k)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(-x, y - k), (-x, y), (-x + k, y)],
                false,
                s,
                color,
            );
            polyline(
                canvas,
                cx,
                cy,
                &[(x - k, y), (x, y), (x, y - k)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, -2.8, -2.2, 2.8, -2.2, 0.55, color);
            seg(canvas, cx, cy, -2.8, 0.2, 2.8, 0.2, 0.55, color);
            seg(canvas, cx, cy, -2.8, 2.6, 1.0, 2.6, 0.55, color);
        }
        IconKind::Check => {
            // Crisp checkmark
            polyline(
                canvas,
                cx,
                cy,
                &[(-5.0, 0.4), (-1.4, 4.0), (5.2, -3.6)],
                false,
                0.75,
                color,
            );
        }
        IconKind::Tray => {
            // Tray receptacle + downward arrow
            polyline(
                canvas,
                cx,
                cy,
                &[(-5.6, 0.8), (-5.6, 5.0), (5.6, 5.0), (5.6, 0.8)],
                false,
                s,
                color,
            );
            seg(canvas, cx, cy, 0.0, -5.4, 0.0, 1.8, s, color);
            polyline(
                canvas,
                cx,
                cy,
                &[(-3.0, -1.0), (0.0, 2.0), (3.0, -1.0)],
                false,
                s,
                color,
            );
        }
    }
}

// ============================================================================
// Untitled UI Surface & Control Primitives
// ============================================================================

/// Draw a dark surface panel with crisp 1px border (flat or rounded).
pub fn draw_panel(
    canvas: &mut SurfaceCanvas<'_>,
    rect: RectI,
    radius: i32,
    bg: Color,
    border: Color,
) {
    if rect.is_empty() || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    if radius <= 0 {
        fill_rect_canvas(canvas, rect, bg);
        stroke_rect_1px_canvas(canvas, rect, border);
    } else {
        fill_rounded_rect_canvas(canvas, rect, radius as f32, bg, Some(border));
    }
}

/// Draw an Untitled UI outlined dark button.
pub fn draw_outlined_button(
    canvas: &mut SurfaceCanvas<'_>,
    rect: RectI,
    hovered: bool,
    active: bool,
    disabled: bool,
) {
    if rect.is_empty() || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    let (bg, border) = if disabled {
        (BG_SIDEBAR, BORDER_SUBTLE)
    } else if active {
        (BG_ACTIVE, BORDER_ACTIVE)
    } else if hovered {
        (BG_HOVER, BORDER_HOVER)
    } else {
        (BG_SURFACE, BORDER_STRONG)
    };
    draw_panel(canvas, rect, 6, bg, border);
}

/// Draw a pill-shaped toggle switch with a sliding light thumb.
pub fn draw_toggle_pill(canvas: &mut SurfaceCanvas<'_>, rect: RectI, on: bool, hovered: bool) {
    if rect.is_empty() || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    let w = rect.width();
    let h = rect.height();
    let radius = (h as f32 * 0.5).min(w as f32 * 0.5);
    let (track_bg, track_border) = if on {
        let fill = if hovered {
            ACCENT_FOCUS_HOVER
        } else {
            ACCENT_FOCUS
        };
        (fill, None)
    } else {
        let fill = if hovered { BG_ACTIVE } else { BG_HOVER };
        (fill, Some(BORDER_STRONG))
    };

    fill_rounded_rect_canvas(canvas, rect, radius, track_bg, track_border);

    if w < 6 || h < 6 {
        return;
    }
    let pad = if h >= 14 { 2.5 } else { 1.5 };
    let thumb_r = (h as f32 * 0.5 - pad).max(1.0);
    let thumb_cy = rect.top as f32 + h as f32 * 0.5;
    let left_cx = rect.left as f32 + pad + thumb_r;
    let right_cx = rect.right as f32 - pad - thumb_r;
    let thumb_cx = if on {
        right_cx.max(left_cx)
    } else {
        left_cx.min(right_cx)
    };
    let thumb_color = if on {
        Color::rgb(255, 255, 255)
    } else {
        TEXT_PRIMARY
    };
    draw_circle_filled(canvas, thumb_cx, thumb_cy, thumb_r, thumb_color);
}

/// Draw a sidebar navigation item pill background (active or hovered).
pub fn draw_nav_item_bg(canvas: &mut SurfaceCanvas<'_>, rect: RectI, active: bool, hovered: bool) {
    if rect.is_empty() || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    if active {
        let bg = if hovered { BG_ACTIVE } else { BG_HOVER };
        draw_panel(canvas, rect, 6, bg, BORDER_STRONG);
    } else if hovered {
        fill_rounded_rect_canvas(canvas, rect, 6.0, BG_ELEVATED, None);
    }
}

/// Draw an antialiased circular status indicator dot centered at `(cx, cy)`.
pub fn draw_status_dot(
    canvas: &mut SurfaceCanvas<'_>,
    cx: i32,
    cy: i32,
    radius: i32,
    color: Color,
) {
    if radius <= 0 || canvas.width == 0 || canvas.height == 0 {
        return;
    }
    draw_circle_filled(
        canvas,
        cx as f32 + 0.5,
        cy as f32 + 0.5,
        radius as f32,
        color,
    );
}

/// Format a byte count into a human-readable size string (e.g. `512 B`, `184 KB`, `2.4 MB`).
pub fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;

    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        let kb = (bytes + KB / 2) / KB;
        if kb >= 1024 {
            "1.0 MB".to_owned()
        } else {
            format!("{kb} KB")
        }
    } else if bytes < GB {
        let mb = bytes as f64 / MB as f64;
        if mb >= 1023.95 {
            "1.0 GB".to_owned()
        } else {
            format!("{mb:.1} MB")
        }
    } else {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_canvas_buf(w: u32, h: u32) -> Vec<u8> {
        vec![0u8; (w as usize) * (h as usize) * 4]
    }

    #[test]
    fn format_file_size_formats_scales_cleanly() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(1023), "1023 B");
        assert_eq!(format_file_size(1024), "1 KB");
        assert_eq!(format_file_size(184 * 1024), "184 KB");
        assert_eq!(format_file_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(format_file_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_file_size(2_516_582), "2.4 MB");
        assert_eq!(format_file_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn primitives_handle_normal_tiny_empty_and_out_of_bounds_rects() {
        let rects = [
            RectI {
                left: 4,
                top: 4,
                right: 60,
                bottom: 28,
            },
            RectI {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
            RectI {
                left: 2,
                top: 2,
                right: 4,
                bottom: 4,
            },
            RectI {
                left: 10,
                top: 10,
                right: 10,
                bottom: 10,
            },
            RectI {
                left: 20,
                top: 20,
                right: 5,
                bottom: 5,
            },
            RectI {
                left: -20,
                top: -20,
                right: 10,
                bottom: 10,
            },
        ];

        let mut buf = make_canvas_buf(64, 64);
        let mut canvas = SurfaceCanvas {
            width: 64,
            height: 64,
            bgra: &mut buf,
        };

        for rect in rects {
            draw_panel(&mut canvas, rect, 0, BG_SURFACE, BORDER_SUBTLE);
            draw_panel(&mut canvas, rect, 6, BG_SURFACE, BORDER_STRONG);
            draw_outlined_button(&mut canvas, rect, false, false, false);
            draw_outlined_button(&mut canvas, rect, true, false, false);
            draw_outlined_button(&mut canvas, rect, false, true, false);
            draw_outlined_button(&mut canvas, rect, false, false, true);
            draw_toggle_pill(&mut canvas, rect, false, false);
            draw_toggle_pill(&mut canvas, rect, true, true);
            draw_nav_item_bg(&mut canvas, rect, false, false);
            draw_nav_item_bg(&mut canvas, rect, false, true);
            draw_nav_item_bg(&mut canvas, rect, true, false);
        }

        draw_status_dot(&mut canvas, 16, 16, 4, STATUS_GREEN);
        draw_status_dot(&mut canvas, 0, 0, 0, STATUS_GREEN);
        draw_status_dot(&mut canvas, -10, -10, 3, DANGER);

        // Zero-sized canvas must also never panic
        let mut empty_buf = Vec::new();
        let mut empty_canvas = SurfaceCanvas {
            width: 0,
            height: 0,
            bgra: &mut empty_buf,
        };
        draw_panel(&mut empty_canvas, rects[0], 6, BG_SURFACE, BORDER_STRONG);
        draw_toggle_pill(&mut empty_canvas, rects[0], true, false);
        draw_status_dot(&mut empty_canvas, 0, 0, 4, STATUS_GREEN);
        draw_icon(&mut empty_canvas, IconKind::Brand, 0, 0, TEXT_PRIMARY);
    }

    #[test]
    fn all_icons_render_visible_pixels_without_panicking() {
        let icons = [
            IconKind::Brand,
            IconKind::Editor,
            IconKind::Recent,
            IconKind::Settings,
            IconKind::CollapseLeft,
            IconKind::ExpandRight,
            IconKind::RectSnip,
            IconKind::WindowSnip,
            IconKind::Freeform,
            IconKind::Fullscreen,
            IconKind::ColorPicker,
            IconKind::Folder,
            IconKind::Pin,
            IconKind::Search,
            IconKind::Refresh,
            IconKind::Copy,
            IconKind::Save,
            IconKind::Open,
            IconKind::Ocr,
            IconKind::Check,
            IconKind::Tray,
        ];

        for icon in icons {
            let mut buf = make_canvas_buf(24, 24);
            {
                let mut canvas = SurfaceCanvas {
                    width: 24,
                    height: 24,
                    bgra: &mut buf,
                };
                draw_icon(&mut canvas, icon, 12, 12, TEXT_PRIMARY);
            }
            let lit_pixels = buf
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
                .count();
            assert!(
                lit_pixels > 8,
                "icon {icon:?} drew only {lit_pixels} pixels"
            );
        }
    }
}
