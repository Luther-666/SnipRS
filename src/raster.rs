use crate::error::SnipResult;
use crate::image_buf::ImageBuf;
use crate::win_gdi::SurfaceCanvas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

pub const PALETTE: [Color; 8] = [
    Color::rgb(239, 68, 68),   // Red
    Color::rgb(245, 158, 11),  // Amber
    Color::rgb(250, 204, 21),  // Yellow
    Color::rgb(34, 197, 94),   // Green
    Color::rgb(56, 189, 248),  // Sky
    Color::rgb(168, 85, 247),  // Purple
    Color::rgb(255, 255, 255), // White
    Color::rgb(24, 24, 27),    // Ink Black
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Pen,
    Highlighter,
    Arrow,
    Rect,
    Ellipse,
    Line,
    Redact,
    Blur,
    Text,
    Step,
    Crop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    pub fn normalized(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            left: x0.min(x1),
            top: y0.min(y1),
            right: x0.max(x1),
            bottom: y0.max(y1),
        }
    }

    #[inline]
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    #[inline]
    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    #[inline]
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    #[inline]
    pub fn inflate(self, pad: i32) -> Self {
        Self {
            left: self.left - pad,
            top: self.top - pad,
            right: self.right + pad,
            bottom: self.bottom + pad,
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Annotation {
    Stroke {
        points: Vec<PointF>,
        color: Color,
        width: f32,
        highlighter: bool,
    },
    Arrow {
        start: PointF,
        end: PointF,
        color: Color,
        width: f32,
    },
    Rect {
        start: PointF,
        end: PointF,
        color: Color,
        width: f32,
    },
    Ellipse {
        start: PointF,
        end: PointF,
        color: Color,
        width: f32,
    },
    Line {
        start: PointF,
        end: PointF,
        color: Color,
        width: f32,
    },
    Redact {
        rect: RectI,
        block_size: u32,
    },
    Blur {
        rect: RectI,
        radius: u32,
    },
    Text {
        pos: PointF,
        text: String,
        color: Color,
        font_size: f32,
    },
    Step {
        pos: PointF,
        number: u32,
        color: Color,
        radius: f32,
    },
}

impl Annotation {
    /// Conservative pixel bounding box of this annotation for fast incremental dirty-rect updates.
    pub fn bounds(&self) -> RectI {
        match self {
            Self::Stroke {
                points,
                width,
                highlighter,
                ..
            } => {
                if points.is_empty() {
                    return RectI {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                }
                let pad = if *highlighter {
                    (width * 1.4).max(6.0) + 3.0
                } else {
                    (width * 0.5).max(0.75) + 3.0
                };
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for p in points {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                RectI {
                    left: (min_x - pad).floor() as i32,
                    top: (min_y - pad).floor() as i32,
                    right: (max_x + pad).ceil() as i32,
                    bottom: (max_y + pad).ceil() as i32,
                }
            }
            Self::Arrow {
                start, end, width, ..
            } => {
                let pad = (width * 4.0).clamp(16.0, 42.0);
                RectI {
                    left: (start.x.min(end.x) - pad).floor() as i32,
                    top: (start.y.min(end.y) - pad).floor() as i32,
                    right: (start.x.max(end.x) + pad).ceil() as i32,
                    bottom: (start.y.max(end.y) + pad).ceil() as i32,
                }
            }
            Self::Rect {
                start, end, width, ..
            }
            | Self::Ellipse {
                start, end, width, ..
            }
            | Self::Line {
                start, end, width, ..
            } => {
                let pad = (width * 0.5).max(1.0) + 3.0;
                RectI {
                    left: (start.x.min(end.x) - pad).floor() as i32,
                    top: (start.y.min(end.y) - pad).floor() as i32,
                    right: (start.x.max(end.x) + pad).ceil() as i32,
                    bottom: (start.y.max(end.y) + pad).ceil() as i32,
                }
            }
            Self::Redact { rect, .. } | Self::Blur { rect, .. } => rect.inflate(2),
            Self::Text {
                pos,
                text,
                font_size,
                ..
            } => {
                let (w, h) = crate::win_gdi::measure_multiline_text(text, *font_size, false);
                let x = pos.x.floor() as i32;
                let y = pos.y.floor() as i32;
                RectI {
                    left: x - 2,
                    top: y - 2,
                    right: x + w + 4,
                    bottom: y + h + 4,
                }
            }
            Self::Step { pos, radius, .. } => {
                let r = if radius.is_finite() {
                    radius.clamp(6.0, 200.0)
                } else {
                    15.0
                };
                let pad = r + 4.0;
                RectI {
                    left: (pos.x - pad).floor() as i32,
                    top: (pos.y - pad).floor() as i32,
                    right: (pos.x + pad).ceil() as i32,
                    bottom: (pos.y + pad).ceil() as i32,
                }
            }
        }
    }
}

/// A crop changes the coordinate system of all subsequent marks. Store its
/// rectangle, not a snapshot of every pixel or a clone of the preceding edits.
#[derive(Clone, Debug)]
enum Edit {
    Draw(Annotation),
    Crop(RectI),
}

/// Lightweight vector-command undo/redo history.
#[derive(Default, Clone, Debug)]
pub struct AnnotationStack {
    items: Vec<Edit>,
    redo: Vec<Edit>,
}

impl AnnotationStack {
    pub fn push(&mut self, item: Annotation) {
        self.items.push(Edit::Draw(item));
        self.redo.clear();
    }

    /// Commit only after the selection succeeds, so a failed crop preserves redo.
    pub fn apply_crop(&mut self, current: &ImageBuf, rect: RectI) -> SnipResult<ImageBuf> {
        let cropped = current.crop(rect.left, rect.top, rect.width(), rect.height())?;
        self.items.push(Edit::Crop(rect));
        self.redo.clear();
        Ok(cropped)
    }

    pub fn undo(&mut self) -> bool {
        if let Some(item) = self.items.pop() {
            self.redo.push(item);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(item) = self.redo.pop() {
            self.items.push(item);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn next_step_number(&self) -> u32 {
        let max_step = self
            .items
            .iter()
            .rev()
            .take_while(|edit| !matches!(edit, Edit::Crop(_)))
            .filter_map(|edit| match edit {
                Edit::Draw(Annotation::Step { number, .. }) => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        max_step.saturating_add(1)
    }

    pub fn bake(&self, base: &ImageBuf, preview: Option<&Annotation>) -> SnipResult<ImageBuf> {
        let mut out = base.clone();
        for edit in &self.items {
            match edit {
                Edit::Draw(ann) => render_annotation(&mut out, ann),
                Edit::Crop(r) => out = out.crop(r.left, r.top, r.width(), r.height())?,
            }
        }
        if let Some(p) = preview {
            render_annotation(&mut out, p);
        }
        Ok(out)
    }
}

pub fn render_annotation(img: &mut ImageBuf, ann: &Annotation) {
    match ann {
        Annotation::Stroke {
            points,
            color,
            width,
            highlighter,
        } => {
            if *highlighter {
                draw_highlighter_stroke(img, points, *color, *width);
            } else {
                draw_pen_stroke(img, points, *color, *width);
            }
        }
        Annotation::Arrow {
            start,
            end,
            color,
            width,
        } => draw_arrow(img, *start, *end, *color, *width),
        Annotation::Rect {
            start,
            end,
            color,
            width,
        } => draw_stroked_rect(img, *start, *end, *color, *width),
        Annotation::Ellipse {
            start,
            end,
            color,
            width,
        } => draw_stroked_ellipse(img, *start, *end, *color, *width),
        Annotation::Line {
            start,
            end,
            color,
            width,
        } => draw_capsule(img, *start, *end, *width * 0.5, *color),
        Annotation::Redact { rect, block_size } => {
            img.pixelate_rect(
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
                *block_size,
            );
        }
        Annotation::Blur { rect, radius } => {
            img.blur_region(rect.left, rect.top, rect.right, rect.bottom, *radius);
        }
        Annotation::Text {
            pos,
            text,
            color,
            font_size,
        } => {
            crate::win_gdi::rasterize_text_to_image(
                img, *pos, text, *font_size, false, *color, true,
            );
        }
        Annotation::Step {
            pos,
            number,
            color,
            radius,
        } => draw_step_badge(img, *pos, *number, *color, *radius),
    }
}

fn draw_step_badge(img: &mut ImageBuf, pos: PointF, number: u32, color: Color, radius: f32) {
    if !pos.x.is_finite() || !pos.y.is_finite() {
        return;
    }
    let r = if radius.is_finite() {
        radius.clamp(6.0, 200.0)
    } else {
        15.0
    };
    let ring_w = 1.5f32;
    let outer_r = r + ring_w;

    let luma = 0.299 * f32::from(color.r) + 0.587 * f32::from(color.g) + 0.114 * f32::from(color.b);
    let ring_color = if luma > 220.0 {
        Color::rgb(24, 24, 27)
    } else {
        Color::rgb(255, 255, 255)
    };
    let text_color = if luma > 185.0 {
        Color::rgb(24, 24, 27)
    } else {
        Color::rgb(255, 255, 255)
    };

    let x0 = ((pos.x - outer_r - 1.5).floor() as i32).max(0);
    let y0 = ((pos.y - outer_r - 1.5).floor() as i32).max(0);
    let x1 = ((pos.x + outer_r + 1.5).ceil() as i32).min(img.width as i32);
    let y1 = ((pos.y + outer_r + 1.5).ceil() as i32).min(img.height as i32);

    let outer_bound_sq = (outer_r + 0.5) * (outer_r + 0.5);
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - pos.y;
        let dy2 = dy * dy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - pos.x;
            let d2 = dx * dx + dy2;
            if d2 >= outer_bound_sq {
                continue;
            }
            let d = d2.sqrt();
            let outer_cov = (outer_r + 0.5 - d).clamp(0.0, 1.0);
            if outer_cov <= 0.0 {
                continue;
            }
            let inner_cov = (r + 0.5 - d).clamp(0.0, 1.0);
            let inv_t = 1.0 - inner_cov;
            let rr = (f32::from(color.r) * inner_cov + f32::from(ring_color.r) * inv_t)
                .round()
                .clamp(0.0, 255.0) as u8;
            let rg = (f32::from(color.g) * inner_cov + f32::from(ring_color.g) * inv_t)
                .round()
                .clamp(0.0, 255.0) as u8;
            let rb = (f32::from(color.b) * inner_cov + f32::from(ring_color.b) * inv_t)
                .round()
                .clamp(0.0, 255.0) as u8;
            let eff_a = f32::from(color.a) * inner_cov + f32::from(ring_color.a) * inv_t;
            let ra = (outer_cov * eff_a).round().clamp(0.0, 255.0) as u8;
            img.blend_pixel_rgba(px, py, rr, rg, rb, ra);
        }
    }

    let label = number.to_string();
    let font_size = match label.len() {
        1 => (r * 1.15).clamp(10.0, 48.0),
        2 => (r * 0.92).clamp(9.0, 40.0),
        _ => (r * 0.72).clamp(8.0, 32.0),
    };
    let (tw, th) = crate::win_gdi::measure_multiline_text(&label, font_size, true);
    if tw > 0 && th > 0 {
        let text_pos = PointF {
            x: pos.x - tw as f32 * 0.5,
            y: pos.y - th as f32 * 0.5,
        };
        crate::win_gdi::rasterize_text_to_image(
            img, text_pos, &label, font_size, true, text_color, false,
        );
    }
}

fn draw_pen_stroke(img: &mut ImageBuf, points: &[PointF], color: Color, width: f32) {
    if points.is_empty() {
        return;
    }
    let radius = (width * 0.5).max(0.75);
    // Mouse-down deposits a dab before the first drag segment. Reapply both
    // passes so the antialiased edge of the starting cap matches the live pen.
    draw_capsule(img, points[0], points[0], radius, color);
    for seg in points.windows(2) {
        draw_capsule(img, seg[0], seg[1], radius, color);
    }
}

/// Renders a highlighter stroke onto a tight-bounding-box alpha mask so overlapping
/// segments never double-darken, then composites it uniformly over the image.
fn draw_highlighter_stroke(img: &mut ImageBuf, points: &[PointF], color: Color, width: f32) {
    if points.is_empty() {
        return;
    }
    let radius = (width * 1.4).max(6.0);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x - radius - 2.0);
        min_y = min_y.min(p.y - radius - 2.0);
        max_x = max_x.max(p.x + radius + 2.0);
        max_y = max_y.max(p.y + radius + 2.0);
    }
    let x0 = (min_x.floor() as i32).clamp(0, img.width as i32);
    let y0 = (min_y.floor() as i32).clamp(0, img.height as i32);
    let x1 = (max_x.ceil() as i32).clamp(0, img.width as i32);
    let y1 = (max_y.ceil() as i32).clamp(0, img.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let mw = (x1 - x0) as usize;
    let mh = (y1 - y0) as usize;
    let mut mask = vec![0u8; mw * mh];

    let paint_seg = |mask: &mut [u8], a: PointF, b: PointF| {
        let sx0 = ((a.x.min(b.x) - radius - 1.5).floor() as i32).clamp(x0, x1);
        let sy0 = ((a.y.min(b.y) - radius - 1.5).floor() as i32).clamp(y0, y1);
        let sx1 = ((a.x.max(b.x) + radius + 1.5).ceil() as i32).clamp(x0, x1);
        let sy1 = ((a.y.max(b.y) + radius + 1.5).ceil() as i32).clamp(y0, y1);
        for py in sy0..sy1 {
            for px in sx0..sx1 {
                let d = dist_point_segment(px as f32 + 0.5, py as f32 + 0.5, a, b);
                let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let v = (cov * 255.0).round() as u8;
                    let idx = (py - y0) as usize * mw + (px - x0) as usize;
                    if v > mask[idx] {
                        mask[idx] = v;
                    }
                }
            }
        }
    };

    if points.len() == 1 {
        paint_seg(&mut mask, points[0], points[0]);
    } else {
        for seg in points.windows(2) {
            paint_seg(&mut mask, seg[0], seg[1]);
        }
    }

    let base_alpha = 98u32;
    for my in 0..mh {
        let iy = y0 + my as i32;
        for mx in 0..mw {
            let cov = u32::from(mask[my * mw + mx]);
            if cov == 0 {
                continue;
            }
            let alpha = ((cov * base_alpha + 127) / 255) as u8;
            img.blend_pixel_rgba(x0 + mx as i32, iy, color.r, color.g, color.b, alpha);
        }
    }
}

pub fn draw_capsule(img: &mut ImageBuf, a: PointF, b: PointF, radius: f32, color: Color) {
    let r = radius.max(0.5);
    let x0 = ((a.x.min(b.x) - r - 1.5).floor() as i32).max(0);
    let y0 = ((a.y.min(b.y) - r - 1.5).floor() as i32).max(0);
    let x1 = ((a.x.max(b.x) + r + 1.5).ceil() as i32).min(img.width as i32);
    let y1 = ((a.y.max(b.y) + r + 1.5).ceil() as i32).min(img.height as i32);

    let r_outer_sq = (r + 0.5) * (r + 0.5);
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let d2 = dist_sq_point_segment(px as f32 + 0.5, fy, a, b);
            if d2 >= r_outer_sq {
                continue;
            }
            let cov = (r + 0.5 - d2.sqrt()).clamp(0.0, 1.0);
            if cov > 0.0 {
                let alpha = ((cov * f32::from(color.a)).round() as u32).min(255) as u8;
                img.blend_pixel_rgba(px, py, color.r, color.g, color.b, alpha);
            }
        }
    }
}

pub fn draw_capsule_canvas(
    canvas: &mut SurfaceCanvas<'_>,
    a: PointF,
    b: PointF,
    radius: f32,
    color: Color,
) {
    let r = radius.max(0.5);
    let x0 = ((a.x.min(b.x) - r - 1.5).floor() as i32).max(0);
    let y0 = ((a.y.min(b.y) - r - 1.5).floor() as i32).max(0);
    let x1 = ((a.x.max(b.x) + r + 1.5).ceil() as i32).min(canvas.width as i32);
    let y1 = ((a.y.max(b.y) + r + 1.5).ceil() as i32).min(canvas.height as i32);

    let r_outer_sq = (r + 0.5) * (r + 0.5);
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        for px in x0..x1 {
            let d2 = dist_sq_point_segment(px as f32 + 0.5, fy, a, b);
            if d2 >= r_outer_sq {
                continue;
            }
            let cov = (r + 0.5 - d2.sqrt()).clamp(0.0, 1.0);
            if cov > 0.0 {
                let alpha = ((cov * f32::from(color.a)).round() as u32).min(255) as u8;
                canvas.blend_pixel_rgba(px, py, color.r, color.g, color.b, alpha);
            }
        }
    }
}

fn draw_arrow(img: &mut ImageBuf, start: PointF, end: PointF, color: Color, width: f32) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (width * 3.8).clamp(12.0, 36.0).min(len * 0.45);
    let head_half_w = head_len * 0.58;
    let shaft_end = PointF {
        x: end.x - ux * (head_len * 0.65),
        y: end.y - uy * (head_len * 0.65),
    };
    draw_capsule(img, start, shaft_end, width * 0.5, color);

    let px = -uy;
    let py = ux;
    let p1 = end;
    let p2 = PointF {
        x: end.x - ux * head_len + px * head_half_w,
        y: end.y - uy * head_len + py * head_half_w,
    };
    let p3 = PointF {
        x: end.x - ux * head_len - px * head_half_w,
        y: end.y - uy * head_len - py * head_half_w,
    };
    fill_triangle_aa(img, p1, p2, p3, color);
}

fn fill_triangle_aa(img: &mut ImageBuf, a: PointF, b: PointF, c: PointF, color: Color) {
    let x0 = (a.x.min(b.x).min(c.x).floor() as i32 - 1).max(0);
    let y0 = (a.y.min(b.y).min(c.y).floor() as i32 - 1).max(0);
    let x1 = (a.x.max(b.x).max(c.x).ceil() as i32 + 1).min(img.width as i32);
    let y1 = (a.y.max(b.y).max(c.y).ceil() as i32 + 1).min(img.height as i32);

    let area = edge_fn(a, b, c);
    if area.abs() < 1e-3 {
        return;
    }
    let sign = area.signum();

    for py in y0..y1 {
        for px in x0..x1 {
            let mut hits = 0u32;
            for sy in [0.25f32, 0.75f32] {
                for sx in [0.25f32, 0.75f32] {
                    let p = PointF {
                        x: px as f32 + sx,
                        y: py as f32 + sy,
                    };
                    if edge_fn(a, b, p) * sign >= 0.0
                        && edge_fn(b, c, p) * sign >= 0.0
                        && edge_fn(c, a, p) * sign >= 0.0
                    {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                let alpha = ((u32::from(color.a) * hits) / 4) as u8;
                img.blend_pixel_rgba(px, py, color.r, color.g, color.b, alpha);
            }
        }
    }
}

#[inline]
fn edge_fn(a: PointF, b: PointF, c: PointF) -> f32 {
    (c.x - a.x) * (b.y - a.y) - (c.y - a.y) * (b.x - a.x)
}

fn draw_stroked_rect(img: &mut ImageBuf, start: PointF, end: PointF, color: Color, width: f32) {
    let l = start.x.min(end.x);
    let t = start.y.min(end.y);
    let r = start.x.max(end.x);
    let b = start.y.max(end.y);
    let hw = (width * 0.5).max(0.75);
    let tl = PointF { x: l, y: t };
    let tr = PointF { x: r, y: t };
    let br = PointF { x: r, y: b };
    let bl = PointF { x: l, y: b };
    draw_capsule(img, tl, tr, hw, color);
    draw_capsule(img, tr, br, hw, color);
    draw_capsule(img, br, bl, hw, color);
    draw_capsule(img, bl, tl, hw, color);
}

fn draw_stroked_ellipse(img: &mut ImageBuf, start: PointF, end: PointF, color: Color, width: f32) {
    let cx = (start.x + end.x) * 0.5;
    let cy = (start.y + end.y) * 0.5;
    let rx = ((end.x - start.x).abs() * 0.5).max(1.0);
    let ry = ((end.y - start.y).abs() * 0.5).max(1.0);
    let hw = (width * 0.5).max(0.75);

    let x0 = ((cx - rx - hw - 2.0).floor() as i32).max(0);
    let y0 = ((cy - ry - hw - 2.0).floor() as i32).max(0);
    let x1 = ((cx + rx + hw + 2.0).ceil() as i32).min(img.width as i32);
    let y1 = ((cy + ry + hw + 2.0).ceil() as i32).min(img.height as i32);

    let inv_rx2 = 1.0 / (rx * rx);
    let inv_ry2 = 1.0 / (ry * ry);

    for py in y0..y1 {
        let dy = py as f32 + 0.5 - cy;
        let dy2_term = dy * dy * inv_ry2;
        let gy = 2.0 * dy * inv_ry2;
        let gy2 = gy * gy;
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let f = dx * dx * inv_rx2 + dy2_term - 1.0;
            let gx = 2.0 * dx * inv_rx2;
            let grad = (gx * gx + gy2).sqrt().max(1e-5);
            let dist = (f / grad).abs();
            let cov = (hw + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let alpha = ((cov * f32::from(color.a)).round() as u32).min(255) as u8;
                img.blend_pixel_rgba(px, py, color.r, color.g, color.b, alpha);
            }
        }
    }
}

#[inline]
fn dist_sq_point_segment(px: f32, py: f32, a: PointF, b: PointF) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let apx = px - a.x;
    let apy = py - a.y;
    let denom = abx * abx + aby * aby;
    let t = if denom <= 1e-6 {
        0.0
    } else {
        ((apx * abx + apy * aby) / denom).clamp(0.0, 1.0)
    };
    let dx = px - (a.x + abx * t);
    let dy = py - (a.y + aby * t);
    dx * dx + dy * dy
}

#[inline]
fn dist_point_segment(px: f32, py: f32, a: PointF, b: PointF) -> f32 {
    dist_sq_point_segment(px, py, a, b).sqrt()
}

// ============================================================================
// High-Speed Zero-Copy Software UI Primitives (Operating directly on DIBSection)
// ============================================================================

pub fn fill_rect_canvas(canvas: &mut SurfaceCanvas<'_>, rect: RectI, color: Color) {
    let x0 = rect.left.clamp(0, canvas.width as i32);
    let y0 = rect.top.clamp(0, canvas.height as i32);
    let x1 = rect.right.clamp(0, canvas.width as i32);
    let y1 = rect.bottom.clamp(0, canvas.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = canvas.width as usize;
    if color.a == 255 {
        let px_bytes = [color.b, color.g, color.r, 255];
        for y in y0..y1 {
            let start = ((y as usize) * w + (x0 as usize)) * 4;
            let end = ((y as usize) * w + (x1 as usize)) * 4;
            for dst in canvas.bgra[start..end].as_chunks_mut::<4>().0 {
                *dst = px_bytes;
            }
        }
    } else {
        let sa = u32::from(color.a);
        let inv = 255 - sa;
        let rb = u32::from(color.b) * sa;
        let rg = u32::from(color.g) * sa;
        let rr = u32::from(color.r) * sa;
        for y in y0..y1 {
            let start = ((y as usize) * w + (x0 as usize)) * 4;
            let end = ((y as usize) * w + (x1 as usize)) * 4;
            for dst in canvas.bgra[start..end].as_chunks_mut::<4>().0 {
                dst[0] = ((rb + u32::from(dst[0]) * inv + 127) / 255) as u8;
                dst[1] = ((rg + u32::from(dst[1]) * inv + 127) / 255) as u8;
                dst[2] = ((rr + u32::from(dst[2]) * inv + 127) / 255) as u8;
                dst[3] = 255;
            }
        }
    }
}

pub fn stroke_rect_1px_canvas(canvas: &mut SurfaceCanvas<'_>, rect: RectI, color: Color) {
    if rect.width() <= 0 || rect.height() <= 0 {
        return;
    }
    fill_rect_canvas(
        canvas,
        RectI {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + 1,
        },
        color,
    );
    fill_rect_canvas(
        canvas,
        RectI {
            left: rect.left,
            top: rect.bottom - 1,
            right: rect.right,
            bottom: rect.bottom,
        },
        color,
    );
    fill_rect_canvas(
        canvas,
        RectI {
            left: rect.left,
            top: rect.top,
            right: rect.left + 1,
            bottom: rect.bottom,
        },
        color,
    );
    fill_rect_canvas(
        canvas,
        RectI {
            left: rect.right - 1,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        },
        color,
    );
}

/// Fast corner-only rounded rectangle: flat interior fills (zero `sqrt()`), SDF only on the 4 tiny corners!
pub fn fill_rounded_rect_canvas(
    canvas: &mut SurfaceCanvas<'_>,
    rect: RectI,
    radius: f32,
    fill: Color,
    border: Option<Color>,
) {
    let w = rect.width();
    let h = rect.height();
    if w <= 0 || h <= 0 {
        return;
    }
    let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5);
    let ri = r.ceil() as i32;
    let inner_l = rect.left + ri;
    let inner_r = rect.right - ri;
    let inner_t = rect.top + ri;
    let inner_b = rect.bottom - ri;

    // Fast flat interior strips (middle band + top/bottom inner bands)
    if inner_b > inner_t {
        fill_rect_canvas(
            canvas,
            RectI {
                left: rect.left,
                top: inner_t,
                right: rect.right,
                bottom: inner_b,
            },
            fill,
        );
    }
    if inner_r > inner_l {
        fill_rect_canvas(
            canvas,
            RectI {
                left: inner_l,
                top: rect.top,
                right: inner_r,
                bottom: inner_t.min(rect.bottom),
            },
            fill,
        );
        fill_rect_canvas(
            canvas,
            RectI {
                left: inner_l,
                top: inner_b.max(rect.top),
                right: inner_r,
                bottom: rect.bottom,
            },
            fill,
        );
    }

    // Flat straight edges for border
    if let Some(bc) = border {
        if inner_r > inner_l {
            fill_rect_canvas(
                canvas,
                RectI {
                    left: inner_l,
                    top: rect.top,
                    right: inner_r,
                    bottom: rect.top + 1,
                },
                bc,
            );
            fill_rect_canvas(
                canvas,
                RectI {
                    left: inner_l,
                    top: rect.bottom - 1,
                    right: inner_r,
                    bottom: rect.bottom,
                },
                bc,
            );
        }
        if inner_b > inner_t {
            fill_rect_canvas(
                canvas,
                RectI {
                    left: rect.left,
                    top: inner_t,
                    right: rect.left + 1,
                    bottom: inner_b,
                },
                bc,
            );
            fill_rect_canvas(
                canvas,
                RectI {
                    left: rect.right - 1,
                    top: inner_t,
                    right: rect.right,
                    bottom: inner_b,
                },
                bc,
            );
        }
    }

    // AA corners only (4 small ri x ri boxes)
    let corners = [
        (
            RectI {
                left: rect.left,
                top: rect.top,
                right: inner_l.min(rect.right),
                bottom: inner_t.min(rect.bottom),
            },
            rect.left as f32 + r,
            rect.top as f32 + r,
        ),
        (
            RectI {
                left: inner_r.max(rect.left),
                top: rect.top,
                right: rect.right,
                bottom: inner_t.min(rect.bottom),
            },
            rect.right as f32 - r,
            rect.top as f32 + r,
        ),
        (
            RectI {
                left: rect.left,
                top: inner_b.max(rect.top),
                right: inner_l.min(rect.right),
                bottom: rect.bottom,
            },
            rect.left as f32 + r,
            rect.bottom as f32 - r,
        ),
        (
            RectI {
                left: inner_r.max(rect.left),
                top: inner_b.max(rect.top),
                right: rect.right,
                bottom: rect.bottom,
            },
            rect.right as f32 - r,
            rect.bottom as f32 - r,
        ),
    ];

    for (box_rc, ccx, ccy) in corners {
        let x0 = box_rc.left.clamp(0, canvas.width as i32);
        let y0 = box_rc.top.clamp(0, canvas.height as i32);
        let x1 = box_rc.right.clamp(0, canvas.width as i32);
        let y1 = box_rc.bottom.clamp(0, canvas.height as i32);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - ccy;
            let dy2 = dy * dy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - ccx;
                let dist = (dx * dx + dy2).sqrt() - r;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let fa = ((cov * f32::from(fill.a)).round() as u32).min(255) as u8;
                    canvas.blend_pixel_rgba(px, py, fill.r, fill.g, fill.b, fa);
                    if let Some(bc) = border {
                        let bcov = (1.0 - (dist + 0.5).abs()).clamp(0.0, 1.0);
                        if bcov > 0.0 {
                            let ba = ((bcov * f32::from(bc.a)).round() as u32).min(255) as u8;
                            canvas.blend_pixel_rgba(px, py, bc.r, bc.g, bc.b, ba);
                        }
                    }
                }
            }
        }
    }
}

pub fn draw_checkerboard_canvas(canvas: &mut SurfaceCanvas<'_>, rect: RectI, cell: i32) {
    let x0 = rect.left.clamp(0, canvas.width as i32);
    let y0 = rect.top.clamp(0, canvas.height as i32);
    let x1 = rect.right.clamp(0, canvas.width as i32);
    let y1 = rect.bottom.clamp(0, canvas.height as i32);
    let cell = cell.max(4);
    let w = canvas.width as usize;
    for y in y0..y1 {
        let cy = (y - rect.top) / cell;
        let row_off = (y as usize) * w;
        for x in x0..x1 {
            let cx = (x - rect.left) / cell;
            let v = if (cx + cy) & 1 == 0 { 52u8 } else { 38u8 };
            let idx = (row_off + x as usize) * 4;
            canvas.bgra[idx] = v;
            canvas.bgra[idx + 1] = v;
            canvas.bgra[idx + 2] = v;
            canvas.bgra[idx + 3] = 255;
        }
    }
}

/// Fast fixed-point 16.16 scaled image blit directly into a DIBSection canvas.
pub fn blit_scaled_canvas(
    dst: &mut SurfaceCanvas<'_>,
    src: &ImageBuf,
    dst_rect: RectI,
    clip_rect: RectI,
) {
    let dw = dst_rect.width();
    let dh = dst_rect.height();
    if dw <= 0 || dh <= 0 || src.width == 0 || src.height == 0 {
        return;
    }
    let x0 = dst_rect.left.max(clip_rect.left).max(0);
    let y0 = dst_rect.top.max(clip_rect.top).max(0);
    let x1 = dst_rect.right.min(clip_rect.right).min(dst.width as i32);
    let y1 = dst_rect.bottom.min(clip_rect.bottom).min(dst.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let step_x = ((u64::from(src.width) << 16) / (dw as u64)).max(1);
    let step_y = ((u64::from(src.height) << 16) / (dh as u64)).max(1);
    let max_sx = (src.width - 1) as usize;
    let max_sy = (src.height - 1) as usize;
    let dw_stride = dst.width as usize;
    let sw = src.width as usize;

    let start_fx = ((x0 - dst_rect.left) as u64) * step_x + (step_x >> 1);
    let mut fy = ((y0 - dst_rect.top) as u64) * step_y + (step_y >> 1);

    for py in y0..y1 {
        let sy = ((fy >> 16) as usize).min(max_sy);
        fy += step_y;
        let src_row = &src.bgra[(sy * sw * 4)..((sy + 1) * sw * 4)];
        let dst_row_start = ((py as usize) * dw_stride + (x0 as usize)) * 4;
        let dst_row_end = ((py as usize) * dw_stride + (x1 as usize)) * 4;
        let mut fx = start_fx;

        for dst_px in dst.bgra[dst_row_start..dst_row_end].as_chunks_mut::<4>().0 {
            let sx = ((fx >> 16) as usize).min(max_sx);
            fx += step_x;
            let s_off = sx * 4;
            let a = src_row[s_off + 3];
            if a == 255 {
                dst_px.copy_from_slice(&src_row[s_off..s_off + 4]);
            } else if a > 0 {
                let sa = u32::from(a);
                let inv = 255 - sa;
                dst_px[0] = ((u32::from(src_row[s_off]) * sa + u32::from(dst_px[0]) * inv + 127)
                    / 255) as u8;
                dst_px[1] =
                    ((u32::from(src_row[s_off + 1]) * sa + u32::from(dst_px[1]) * inv + 127) / 255)
                        as u8;
                dst_px[2] =
                    ((u32::from(src_row[s_off + 2]) * sa + u32::from(dst_px[2]) * inv + 127) / 255)
                        as u8;
                dst_px[3] = 255;
            }
        }
    }
}

/// Copy a sub-rectangle between two identically-sized `ImageBuf` instances (for O(1) preview restore).
pub fn copy_subrect(dst: &mut ImageBuf, src: &ImageBuf, rect: RectI) {
    if dst.width != src.width || dst.height != src.height {
        return;
    }
    let x0 = rect.left.clamp(0, dst.width as i32) as usize;
    let y0 = rect.top.clamp(0, dst.height as i32) as usize;
    let x1 = rect.right.clamp(0, dst.width as i32) as usize;
    let y1 = rect.bottom.clamp(0, dst.height as i32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = (dst.width as usize) * 4;
    let row_bytes = (x1 - x0) * 4;
    let x_off = x0 * 4;
    for row in y0..y1 {
        let off = row * stride + x_off;
        dst.bgra[off..off + row_bytes].copy_from_slice(&src.bgra[off..off + row_bytes]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_stack_works() {
        let base = ImageBuf::new_filled(32, 32, 0, 0, 0, 255).unwrap();
        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Line {
            start: PointF { x: 2.0, y: 16.0 },
            end: PointF { x: 28.0, y: 16.0 },
            color: Color::rgb(255, 0, 0),
            width: 4.0,
        });
        assert!(stack.can_undo());
        assert!(!stack.can_redo());

        let rendered = stack.bake(&base, None).unwrap();
        assert_eq!(rendered.pixel_rgba(16, 16), Some([255, 0, 0, 255]));

        assert!(stack.undo());
        assert!(!stack.can_undo());
        assert!(stack.can_redo());
        let undone = stack.bake(&base, None).unwrap();
        assert_eq!(undone.pixel_rgba(16, 16), Some([0, 0, 0, 255]));

        assert!(stack.redo());
        let redone = stack.bake(&base, None).unwrap();
        assert_eq!(redone.pixel_rgba(16, 16), Some([255, 0, 0, 255]));
    }

    #[test]
    fn pen_replay_matches_live_dab_and_segment_across_crop() {
        let base = ImageBuf::new_filled(32, 16, 0, 0, 0, 255).unwrap();
        let color = Color::rgb(255, 0, 0);
        let start = PointF { x: 8.0, y: 8.0 };
        let end = PointF { x: 24.0, y: 8.0 };
        let mut live = base.clone();
        draw_capsule(&mut live, start, start, 2.0, color);
        draw_capsule(&mut live, start, end, 2.0, color);
        assert_eq!(live.pixel_rgba(6, 6), Some([157, 0, 0, 255]));

        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Stroke {
            points: vec![start, end],
            color,
            width: 4.0,
            highlighter: false,
        });
        assert_eq!(stack.bake(&base, None).unwrap(), live);
        let cropped = stack
            .apply_crop(&live, RectI::normalized(4, 3, 28, 13))
            .unwrap();
        assert_eq!(cropped, live.crop(4, 3, 24, 10).unwrap());
        assert!(stack.undo());
        assert_eq!(stack.bake(&base, None).unwrap(), live);
        assert!(stack.redo());
        assert_eq!(stack.bake(&base, None).unwrap(), cropped);
    }

    #[test]
    fn crop_history_replays_marks_in_each_coordinate_system() {
        let base = ImageBuf::new_filled(80, 60, 7, 18, 29, 255).unwrap();
        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Step {
            pos: PointF { x: 30.0, y: 24.0 },
            number: 3,
            color: PALETTE[0],
            radius: 12.0,
        });
        let marked = stack.bake(&base, None).unwrap();
        let cropped = stack
            .apply_crop(&marked, RectI::normalized(13, 7, 61, 47))
            .unwrap();
        assert_eq!(cropped, marked.crop(13, 7, 48, 40).unwrap());
        assert_eq!(stack.next_step_number(), 1);
        let line = Annotation::Line {
            start: PointF { x: 1.0, y: 33.0 },
            end: PointF { x: 42.0, y: 33.0 },
            color: Color::rgb(0, 255, 0),
            width: 3.0,
        };
        let mut drawn = cropped.clone();
        render_annotation(&mut drawn, &line);
        stack.push(line.clone());
        let nested = stack
            .apply_crop(&drawn, RectI::normalized(2, 22, 40, 39))
            .unwrap();
        assert_eq!(nested.pixel_rgba(10, 11), Some([0, 255, 0, 255]));
        for expected in [&drawn, &cropped, &marked, &base] {
            assert!(stack.undo());
            assert_eq!(&stack.bake(&base, None).unwrap(), expected);
        }
        assert!(!stack.can_undo());
        for expected in [&marked, &cropped, &drawn, &nested] {
            assert!(stack.redo());
            assert_eq!(&stack.bake(&base, None).unwrap(), expected);
        }
        assert!(!stack.can_redo());
        assert!(stack.undo() && stack.undo() && stack.undo());
        assert_eq!(stack.next_step_number(), 4);
        assert!(
            stack
                .apply_crop(&marked, RectI::normalized(0, 0, 0, 2))
                .is_err()
        );
        assert!(stack.can_redo());
        stack.push(line);
        assert!(!stack.can_redo());
        assert!(stack.undo());
        stack
            .apply_crop(&marked, RectI::normalized(0, 0, 25, 27))
            .unwrap();
        assert!(!stack.can_redo());
        stack.clear();
        assert_eq!(stack.bake(&base, None).unwrap(), base);
    }

    #[test]
    fn highlighter_does_not_compound_overlapping_segments() {
        let base = ImageBuf::new_filled(40, 40, 255, 255, 255, 255).unwrap();
        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Stroke {
            points: vec![
                PointF { x: 5.0, y: 20.0 },
                PointF { x: 35.0, y: 20.0 },
                PointF { x: 5.0, y: 20.0 },
            ],
            color: Color::rgb(250, 204, 21),
            width: 10.0,
            highlighter: true,
        });
        let img = stack.bake(&base, None).unwrap();
        let px = img.pixel_rgba(20, 20).unwrap();
        assert!(px[2] > 140 && px[2] < 190, "blue channel was {}", px[2]);
    }

    #[test]
    fn redact_pixelates_region() {
        let mut base = ImageBuf::new_filled(16, 16, 0, 0, 0, 255).unwrap();
        base.set_pixel_bgra(2, 2, 255, 255, 255, 255);
        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Redact {
            rect: RectI::normalized(0, 0, 16, 16),
            block_size: 8,
        });
        let baked = stack.bake(&base, None).unwrap();
        assert_eq!(baked.pixel_rgba(0, 0), baked.pixel_rgba(2, 2));
    }

    #[test]
    fn step_and_text_annotations_render_and_undo_redo() {
        let mut base = ImageBuf::new_filled(160, 120, 30, 30, 30, 255).unwrap();
        // Sharp edge in top-right quadrant for blur verification
        for y in 10..40 {
            for x in 120..150 {
                base.set_pixel_bgra(x, y, 240, 240, 240, 255);
            }
        }

        let mut stack = AnnotationStack::default();

        // 1. Multi-line Text annotation
        let text_ann = Annotation::Text {
            pos: PointF { x: 10.0, y: 10.0 },
            text: "Line 1\nLine 2".to_owned(),
            color: Color::rgb(255, 255, 255),
            font_size: 18.0,
        };
        let tb = text_ann.bounds();
        assert!(tb.width() > 20 && tb.height() > 25, "text bounds={tb:?}");
        stack.push(text_ann);

        // 2. Step badge on red fill (expects white outer ring and white bold digit)
        let step_ann = Annotation::Step {
            pos: PointF { x: 50.0, y: 80.0 },
            number: 1,
            color: Color::rgb(239, 68, 68),
            radius: 16.0,
        };
        let sb = step_ann.bounds();
        assert!(
            sb.contains(50, 80) && sb.width() >= 36,
            "step bounds={sb:?}"
        );
        stack.push(step_ann);

        // 3. Blur annotation over sharp vertical edge at x = 120
        let blur_ann = Annotation::Blur {
            rect: RectI::normalized(105, 10, 140, 40),
            radius: 5,
        };
        let bb = blur_ann.bounds();
        assert!(bb.contains(120, 25), "blur bounds={bb:?}");
        stack.push(blur_ann);

        let baked = stack.bake(&base, None).unwrap();

        // Verify multi-line text painted bright pixels inside its bounding box
        let mut bright_text_px = 0usize;
        for y in (tb.top.max(0) as u32)..(tb.bottom.min(120) as u32) {
            for x in (tb.left.max(0) as u32)..(tb.right.min(160) as u32) {
                let px = baked.pixel_rgba(x, y).unwrap();
                if px[0] > 180 && px[1] > 180 && px[2] > 180 {
                    bright_text_px += 1;
                }
            }
        }
        assert!(
            bright_text_px >= 20,
            "expected rendered text pixels, found {bright_text_px}"
        );

        // Verify step badge has red fill interior, white contrast ring, and white digit pixels
        let mut red_px = 0usize;
        let mut white_center_px = 0usize;
        for y in 64..96 {
            for x in 34..66 {
                let dx = x as f32 + 0.5 - 50.0;
                let dy = y as f32 + 0.5 - 80.0;
                let d = dx.hypot(dy);
                let px = baked.pixel_rgba(x, y).unwrap();
                if d < 13.0 {
                    if px[0] > 200 && px[1] < 110 && px[2] < 110 {
                        red_px += 1;
                    } else if px[0] > 200 && px[1] > 200 && px[2] > 200 {
                        white_center_px += 1;
                    }
                }
            }
        }
        assert!(red_px > 100, "expected red circle fill, found {red_px}");
        assert!(
            white_center_px > 5,
            "expected white step digit inside circle, found {white_center_px}"
        );
        // Outer ring at distance ~16.75px from (50, 80) -> (66, 80) or (67, 80)
        let ring_px = baked.pixel_rgba(66, 80).unwrap();
        assert!(
            ring_px[0] > 200 && ring_px[1] > 200 && ring_px[2] > 200,
            "expected white contrast ring at (66,80), got {ring_px:?}"
        );

        // Verify white badge uses dark contrast outer ring and dark digit
        let mut white_badge_img = ImageBuf::new_filled(80, 80, 140, 140, 140, 255).unwrap();
        render_annotation(
            &mut white_badge_img,
            &Annotation::Step {
                pos: PointF { x: 40.0, y: 40.0 },
                number: 12,
                color: Color::rgb(255, 255, 255),
                radius: 16.0,
            },
        );
        let dark_ring_px = white_badge_img.pixel_rgba(56, 40).unwrap();
        assert!(
            dark_ring_px[0] < 60 && dark_ring_px[1] < 60 && dark_ring_px[2] < 60,
            "expected dark contrast ring on white badge at (56,40), got {dark_ring_px:?}"
        );

        // Verify blur smoothed the sharp edge at x=120 while preserving outside pixel (145, 25)
        let blurred_edge = baked.pixel_rgba(120, 25).unwrap();
        assert!(
            blurred_edge[0] > 50 && blurred_edge[0] < 220,
            "expected blurred edge at (120,25), got {blurred_edge:?}"
        );
        assert_eq!(baked.pixel_rgba(145, 25), base.pixel_rgba(145, 25));

        // Undo all 3 annotations -> must match base byte-for-byte
        assert!(stack.undo());
        assert!(stack.undo());
        assert!(stack.undo());
        assert!(!stack.can_undo());
        assert_eq!(stack.bake(&base, None).unwrap(), base);

        // Redo all 3 -> must match baked byte-for-byte
        assert!(stack.redo());
        assert!(stack.redo());
        assert!(stack.redo());
        assert!(!stack.can_redo());
        assert_eq!(stack.bake(&base, None).unwrap(), baked);
    }

    #[test]
    fn next_step_number_tracks_undo_and_redo() {
        let mut stack = AnnotationStack::default();
        assert_eq!(stack.next_step_number(), 1);

        // Non-step annotation must not advance step counter
        stack.push(Annotation::Line {
            start: PointF { x: 0.0, y: 0.0 },
            end: PointF { x: 10.0, y: 10.0 },
            color: Color::rgb(255, 0, 0),
            width: 2.0,
        });
        assert_eq!(stack.next_step_number(), 1);

        for n in 1..=3 {
            stack.push(Annotation::Step {
                pos: PointF {
                    x: n as f32 * 20.0,
                    y: 20.0,
                },
                number: n,
                color: Color::rgb(239, 68, 68),
                radius: 15.0,
            });
            assert_eq!(stack.next_step_number(), n + 1);
        }

        // Undo #3 -> next should be #3
        assert!(stack.undo());
        assert_eq!(stack.next_step_number(), 3);

        // Undo #2 -> next should be #2
        assert!(stack.undo());
        assert_eq!(stack.next_step_number(), 2);

        // Redo #2 -> next should be #3
        assert!(stack.redo());
        assert_eq!(stack.next_step_number(), 3);

        // Redo #3 -> next should be #4
        assert!(stack.redo());
        assert_eq!(stack.next_step_number(), 4);

        // Clear -> resets to #1
        stack.clear();
        assert_eq!(stack.next_step_number(), 1);
    }
}
