//! Shapes and text drawn into a premultiplied picture.

use crate::geometry::{Point, Rect, Size};
use crate::text::TextStyle;
use crate::theme::Rgb;
use std::ops::Range;

/// How far the launcher's slabs lean: `skewX(-12deg)`.
pub const SLANT: f32 = 0.212_556_56;

/// A panel drawn: `width` x `height` pixels, rows top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Premultiplied display RGB and its matching eight-bit alpha plane.
    pub pixels: Vec<[u8; 3]>,
    pub alpha: Vec<u8>,
    /// Radius in pixels, also used by previews with a binary clip.
    pub corner: u32,
}

impl Picture {
    /// The columns of row `y` that belong to the panel.
    pub fn span(&self, y: u32) -> Range<u32> {
        if y >= self.height {
            return 0..0;
        }
        let radius = self.corner.min(self.width / 2).min(self.height / 2) as f64;
        let dy = radius - y.min(self.height - 1 - y) as f64 - 0.5;
        let inset = if dy > 0.0 {
            (radius - (radius * radius - dy * dy).sqrt()).round() as u32
        } else {
            0
        };
        inset..self.width - inset
    }
}

/// Draws in design units onto pixels `scale` times as fine. Edges are
/// smoothed by how much of a pixel they cover.
pub struct Canvas {
    scale: f32,
    width: u32,
    height: u32,
    pixels: Vec<[u8; 3]>,
    alpha: Vec<u8>,
    opacity: u8,
    columns: Range<i32>,
    rows: Range<i32>,
}

fn premultiply(colour: Rgb, alpha: u8) -> [u8; 3] {
    colour.0.map(|v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8)
}

// Coverage interpolates between two premultiplied pixels. A surface
// replaces the background at the same opacity, so cards never stack up
// to an opaque fill. Ink and controls use a target alpha of 255.
fn paint(pixel: &mut [u8; 3], alpha: &mut u8, colour: Rgb, target: u8, cover: f32) {
    if cover >= 1.0 {
        *pixel = colour.0;
        *alpha = target;
    } else if cover > 0.0 {
        *pixel = Rgb(*pixel).mix(colour, cover).0;
        *alpha = (f32::from(*alpha) + (f32::from(target) - f32::from(*alpha)) * cover).round() as u8;
    }
}

fn overlap(start: f32, end: f32, pixel: f32) -> f32 {
    (end.min(pixel + 1.0) - start.max(pixel)).max(0.0)
}

fn paint_row(pixels: &mut [[u8; 3]], alpha: &mut [u8], colour: Rgb, coverage: &[f32]) {
    let mut x = 0;
    while x < pixels.len() {
        if coverage[x] >= 1.0 {
            let start = x;
            while x < pixels.len() && coverage[x] >= 1.0 {
                x += 1;
            }
            pixels[start..x].fill(colour.0);
            alpha[start..x].fill(255);
        } else {
            paint(&mut pixels[x], &mut alpha[x], colour, 255, coverage[x]);
            x += 1;
        }
    }
}

impl Canvas {
    pub fn new(size: Size, scale: f32, background: Rgb) -> Self {
        Self::panel(size, scale, background, 100)
    }

    pub fn panel(size: Size, scale: f32, background: Rgb, percent: u32) -> Self {
        let opacity = ((percent.clamp(40, 100) * 255 + 50) / 100) as u8;
        let valid = scale.is_finite() && scale > 0.0 && size.width > 0.0 && size.height > 0.0;
        let width = (size.width * scale).round().max(1.0) as u32;
        let height = (size.height * scale).round().max(1.0) as u32;
        // Bound allocations even if a caller passes an invalid output size.
        let valid = valid && width <= 16384 && height <= 16384 && width * height <= 8192 * 4320;
        let (width, height) = if valid { (width, height) } else { (1, 1) };
        Self {
            scale: if valid { scale } else { 1.0 },
            width,
            height,
            pixels: vec![premultiply(background, opacity); width as usize * height as usize],
            alpha: vec![opacity; width as usize * height as usize],
            opacity,
            columns: 0..if valid { width as i32 } else { 0 },
            rows: 0..if valid { height as i32 } else { 0 },
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The nearest pixel boundary, in design units.
    pub fn snap(&self, v: f32) -> f32 {
        let snapped = (v * self.scale).round() / self.scale;
        if snapped.is_finite() { snapped } else { v }
    }

    /// Lays `colour` over a pixel by `cover` (0 to 1), inside the clip.
    pub(crate) fn blend(&mut self, x: i32, y: i32, colour: Rgb, cover: f32) {
        if self.columns.contains(&x) && self.rows.contains(&y) && cover.is_finite() {
            let i = y as usize * self.width as usize + x as usize;
            paint(&mut self.pixels[i], &mut self.alpha[i], colour, 255, cover);
        }
    }

    /// Keep one design unit (at least one pixel) of the local surface
    /// behind glyph edges. A fractional outer ring follows panel zoom.
    /// Raising alpha without changing straight RGB protects both dark ink
    /// on Paper and light ink on dark panels over a contrasting scene.
    pub(crate) fn back_glyph(&mut self, x: i32, y: i32, coverage: u8) {
        let radius = self.scale.clamp(1.0, 4.0);
        let reach = radius.ceil() as i32;
        let gain = ((255 - u16::from(self.opacity)) * u16::from(coverage) / 255) as u8;
        let inner = self.opacity + gain;
        let outer = self.opacity + (f32::from(gain) * (radius - (reach - 1) as f32)).round() as u8;
        let left = x.saturating_sub(reach).max(self.columns.start);
        let right = x.saturating_add(reach + 1).min(self.columns.end);
        let top = y.saturating_sub(reach).max(self.rows.start);
        let bottom = y.saturating_add(reach + 1).min(self.rows.end);
        for row in top..bottom {
            for col in left..right {
                let edge = row.abs_diff(y) == reach as u32 || col.abs_diff(x) == reach as u32;
                let target = if edge { outer } else { inner };
                let i = row as usize * self.width as usize + col as usize;
                let old = self.alpha[i];
                if old < target {
                    let old = u16::from(old);
                    self.pixels[i] = self.pixels[i].map(|v| {
                        ((u16::from(v) * u16::from(target) + old / 2) / old) as u8
                    });
                    self.alpha[i] = target;
                }
            }
        }
    }

    pub(crate) fn translucent(&self) -> bool {
        self.opacity < 255
    }

    /// Draws with everything outside `clip` left as it is.
    pub fn clipped(&mut self, clip: Rect, draw: impl FnOnce(&mut Self)) {
        let before = (self.columns.clone(), self.rows.clone());
        let intersect = |range: &Range<i32>, a: f32, b: f32| {
            if !a.is_finite() || !b.is_finite() || b <= a {
                return 0..0;
            }
            let edge = |v: f32| (v * self.scale - 0.5).ceil() as i32;
            range.start.max(edge(a))..range.end.min(edge(b))
        };
        self.columns = intersect(&self.columns, clip.x, clip.right());
        self.rows = intersect(&self.rows, clip.y, clip.bottom());
        draw(self);
        (self.columns, self.rows) = before;
    }

    pub fn fill(&mut self, rect: Rect, colour: Rgb) {
        self.rounded(rect, 0.0, colour);
    }

    /// A card, graph background or selected row, at the panel's opacity.
    pub fn surface(&mut self, rect: Rect, radius: f32, colour: Rgb) {
        let colour = Rgb(premultiply(colour, self.opacity));
        self.draw_rect(rect, radius, 0.0, 0.0, colour, colour, self.opacity);
    }

    pub fn rounded(&mut self, rect: Rect, radius: f32, colour: Rgb) {
        self.draw_rect(rect, radius, 0.0, 0.0, colour, colour, 255);
    }

    /// A line `width` thick just inside the rectangle's edge.
    pub fn outline(&mut self, rect: Rect, radius: f32, width: f32, colour: Rgb) {
        if width.is_finite() && width > 0.0 {
            self.draw_rect(rect, radius, (width * self.scale).max(1.0), 0.0, colour, colour, 255);
        }
    }

    /// The launcher's leaning slab: `rect` skewed by [`SLANT`] about its
    /// middle, its corners rounded, shaded from `top` to `bottom`.
    pub fn slab(&mut self, rect: Rect, radius: f32, top: Rgb, bottom: Rgb) {
        self.draw_rect(rect, radius, 0.0, SLANT, top, bottom, 255);
    }

    fn draw_rect(&mut self, rect: Rect, radius: f32, stroke: f32, skew: f32, top: Rgb, bottom: Rgb, alpha: u8) {
        let s = self.scale;
        let (l, r) = (rect.x * s, rect.right() * s);
        let (t, b) = (rect.y * s, rect.bottom() * s);
        if ![l, r, t, b, radius].iter().all(|v| v.is_finite()) || l >= r || t >= b {
            return;
        }
        // The outer border follows the same integer dimensions and radius
        // as the final alpha mask, including at fractional scales.
        let panel = stroke > 0.0 && l == 0.0 && t == 0.0
            && r.round() == self.width as f32 && b.round() == self.height as f32;
        let (r, b, radius) = if panel {
            (r.round(), b.round(), self.corner(radius) as f32)
        } else {
            (r, b, (radius * s).max(0.0).min((r - l) * 0.5).min((b - t) * 0.5))
        };
        let hollow = stroke > 0.0 && stroke * 2.0 < (r - l).min(b - t);
        for y in self.rows.start.max(t.floor() as i32)..self.rows.end.min(b.ceil() as i32) {
            let py = y as f32;
            let shift = ((t + b) * 0.5 - (py + 0.5)) * skew;
            let (left, right) = (l + shift, r + shift);
            let start = self.columns.start.max(left.floor() as i32);
            let end = self.columns.end.min(right.ceil() as i32);
            if start >= end {
                continue;
            }
            let colour = if top == bottom {
                top
            } else {
                top.mix(bottom, ((py + 0.5 - t) / ((b - t) * 0.6)).clamp(0.0, 1.0))
            };
            let row = y as usize * self.width as usize;
            let pixels = &mut self.pixels[row..row + self.width as usize];
            let alphas = &mut self.alpha[row..row + self.width as usize];
            let outer = overlap(t, b, py);
            let inner = if hollow { overlap(t + stroke, b - stroke, py) } else { 0.0 };
            let dy = (t + radius - py - 0.5).max(py + 0.5 - (b - radius));
            // Only the ends of a row need individual distances. Subtract
            // the inset shape before blending to keep outlines single-pass.
            let inset = if hollow { stroke } else { 0.0 };
            let solid = radius - inset - 0.5;
            let side = if dy <= 0.0 || radius <= inset {
                inset
            } else if dy < solid {
                // The chord at full coverage, including for large discs.
                radius - (solid * solid - dy * dy).sqrt()
            } else {
                radius
            };
            let a = ((left + side).ceil() as i32).clamp(start, end);
            let z = ((right - side).floor() as i32).clamp(a, end);
            let middle = &mut pixels[a as usize..z as usize];
            if outer - inner >= 1.0 {
                middle.fill(colour.0);
                alphas[a as usize..z as usize].fill(alpha);
            } else if outer > inner {
                for (pixel, a) in middle.iter_mut().zip(&mut alphas[a as usize..z as usize]) {
                    paint(pixel, a, colour, alpha, outer - inner);
                }
            }
            for x in (start..a).chain(z..end) {
                let px = x as f32;
                let dx = (left + radius - px - 0.5).max(px + 0.5 - (right - radius));
                let coverage = |inset: f32, vertical: f32| {
                    if dx > 0.0 && dy > 0.0 && radius > inset {
                        (radius - inset + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0)
                    } else {
                        vertical * overlap(left + inset, right - inset, px)
                    }
                };
                let hole = if hollow { coverage(stroke, inner) } else { 0.0 };
                // finish applies the outer coverage exactly once.
                let edge = if panel { 1.0 } else { coverage(0.0, outer) };
                paint(&mut pixels[x as usize], &mut alphas[x as usize], colour, alpha, edge - hole);
            }
        }
    }

    pub fn circle(&mut self, center: Point, radius: f32, colour: Rgb) {
        if radius > 0.0 {
            let rect = Rect::new(center.x - radius, center.y - radius, 2.0 * radius, 2.0 * radius);
            self.rounded(rect, radius, colour);
        }
    }

    /// A filled shape, even-odd, its edges smoothed.
    pub fn polygon(&mut self, points: &[Point], colour: Rgb) {
        if points.len() < 3 {
            return;
        }
        let top = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min) * self.scale;
        let bottom = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max) * self.scale;
        let mut crossings = Vec::new();
        self.path(points, 0.0, colour, |path, y, row| {
            // Integrate each horizontal interval exactly. Only the vertical
            // axis needs sampling, even for self-intersecting paths.
            const SLICES: usize = 8;
            let step = overlap(top, bottom, y) / SLICES as f32;
            for slice in 0..SLICES {
                let scan = y.max(top) + (slice as f32 + 0.5) * step;
                crossings.clear();
                let mut a = path[path.len() - 1];
                for &b in path {
                    if (a.y > scan) != (b.y > scan) {
                        let t = (scan - a.y) / (b.y - a.y);
                        crossings.push(a.x + t * (b.x - a.x));
                    }
                    a = b;
                }
                crossings.sort_unstable_by(f32::total_cmp);
                // Store changes in coverage so long spans cost two updates.
                for (i, &edge) in crossings.iter().enumerate() {
                    let x = edge.clamp(0.0, row.len() as f32);
                    let k = x as usize;
                    let delta = if i % 2 == 0 { 1.0 } else { -1.0 };
                    if k < row.len() {
                        row[k] += delta * (1.0 - x.fract());
                    }
                    if k + 1 < row.len() {
                        row[k + 1] += delta * x.fract();
                    }
                }
            }
            let mut sum = 0.0;
            for cover in row {
                sum += *cover;
                *cover = sum * step;
            }
        });
    }

    /// A line through `points`, `width` thick, with round joins.
    pub fn line(&mut self, points: &[Point], width: f32, colour: Rgb) {
        if points.len() < 2 || !width.is_finite() || width <= 0.0 {
            return;
        }
        let reach = (width * self.scale).max(1.0) * 0.5 + 0.5;
        self.path(points, reach, colour, |path, y, row| {
            let py = y + 0.5;
            for pair in path.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if py < a.y.min(b.y) - reach || py > a.y.max(b.y) + reach {
                    continue;
                }
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let length_sq = dx * dx + dy * dy;
                let start = (a.x.min(b.x) - reach).floor() as usize;
                let end = ((a.x.max(b.x) + reach).ceil() as usize).min(row.len());
                for x in start..end {
                    let (u, v) = (x as f32 + 0.5 - a.x, py - a.y);
                    let t = if length_sq > 0.0 { ((u * dx + v * dy) / length_sq).clamp(0.0, 1.0) } else { 0.0 };
                    let (rx, ry) = (u - t * dx, v - t * dy);
                    // Distance to the nearest segment gives round caps and joins.
                    row[x] = row[x].max(reach - (rx * rx + ry * ry).sqrt());
                }
            }
        });
    }

    // Accumulate a whole path before blending. A single row of coverage
    // keeps the working set small even on a large panel.
    fn path(&mut self, points: &[Point], pad: f32, colour: Rgb, mut raster: impl FnMut(&[Point], f32, &mut [f32])) {
        let mut left = self.columns.end;
        let mut right = self.columns.start;
        let mut top = self.rows.end;
        let mut bottom = self.rows.start;
        let mut path = Vec::with_capacity(points.len());
        for p in points {
            let (x, y) = (p.x * self.scale, p.y * self.scale);
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            left = left.min((x - pad).floor() as i32);
            right = right.max((x + pad).ceil() as i32);
            top = top.min((y - pad).floor() as i32);
            bottom = bottom.max((y + pad).ceil() as i32);
            path.push(Point::new(x, y));
        }
        left = left.max(self.columns.start);
        right = right.min(self.columns.end);
        top = top.max(self.rows.start);
        bottom = bottom.min(self.rows.end);
        if left >= right || top >= bottom {
            return;
        }
        for p in &mut path {
            p.x -= left as f32;
        }
        let mut row = vec![0.0; (right - left) as usize];
        for y in top..bottom {
            row.fill(0.0);
            raster(&path, y as f32, &mut row);
            let offset = y as usize * self.width as usize + left as usize;
            let span = offset..offset + row.len();
            paint_row(&mut self.pixels[span.clone()], &mut self.alpha[span], colour, &row);
        }
    }

    /// Draws `text` with its baseline's left end at `at`; its width.
    pub fn text(&mut self, at: Point, text: &str, style: TextStyle, colour: Rgb) -> f32 {
        crate::text::draw(self, at, text, style, colour)
    }

    fn corner(&self, radius: f32) -> u32 {
        if radius.is_finite() {
            ((radius * self.scale).round() as u32).min(self.width / 2).min(self.height / 2)
        } else {
            0
        }
    }

    pub fn finish(mut self, corner: f32) -> Picture {
        let corner = self.corner(corner);
        for y in 0..corner {
            for x in 0..corner {
                let dx = (corner - x) as f32 - 0.5;
                let dy = (corner - y) as f32 - 0.5;
                let cover = corner as f32 + 0.5 - (dx * dx + dy * dy).sqrt();
                if cover >= 1.0 {
                    break;
                }
                for row in [y, self.height - 1 - y] {
                    for col in [x, self.width - 1 - x] {
                        let i = (row * self.width + col) as usize;
                        let mask = |v| (f32::from(v) * cover.max(0.0)).round() as u8;
                        self.pixels[i] = self.pixels[i].map(mask);
                        self.alpha[i] = mask(self.alpha[i]);
                    }
                }
            }
        }
        Picture {
            corner,
            alpha: self.alpha,
            width: self.width,
            height: self.height,
            pixels: self.pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const BLACK: Rgb = Rgb::hex(0);
    const WHITE: Rgb = Rgb::hex(0xffffff);

    fn canvas(scale: f32) -> Canvas {
        Canvas::new(Size::new(64.0, 48.0), scale, BLACK)
    }

    #[test]
    fn glyph_backing_scales_without_stacking_or_tinting_the_surface() {
        for (scale, second) in [(0.96, 102), (1.0, 102), (1.28, 145), (1.92, 243), (2.0, 255)] {
            for bg in [Rgb::hex(0x0a141e), Rgb::hex(0xfaf5f0)] {
                let mut c = Canvas::panel(Size::new(20.0, 20.0), scale, bg, 40);
                c.back_glyph(8, 8, 255);
                c.back_glyph(8, 8, 128);
                let at = |x, y| y * c.width as usize + x;
                for (dx, alpha) in [(0, 255), (1, 255), (2, second), (3, 102)] {
                    for i in [at(8 + dx, 8), at(8, 8 - dx)] {
                        assert_eq!(c.alpha[i], alpha, "{scale} {dx}");
                        assert_eq!(c.pixels[i], premultiply(bg, alpha));
                    }
                }
            }
        }
    }

    #[test]
    fn coverage_tracks_area() {
        let check = |area: f32, draw: fn(&mut Canvas)| {
            let mut c = canvas(1.0);
            draw(&mut c);
            let sum = c.pixels.iter().map(|p| p[0] as f32).sum::<f32>() / 255.0;
            assert!((sum - area).abs() < 1.0, "covered {sum}, expected {area}");
        };
        let rounded = |w: f32, h: f32, r: f32| w * h - (4.0 - PI) * r * r;
        let area = rounded(32.0, 20.0, 6.0);
        const BOX: Rect = Rect::new(8.25, 9.75, 32.0, 20.0);
        check(BOX.width * BOX.height, |c| c.fill(BOX, WHITE));
        check(area, |c| c.rounded(BOX, 6.0, WHITE));
        check(area, |c| c.slab(BOX, 6.0, WHITE, WHITE));
        check(area - rounded(28.0, 16.0, 4.0), |c| c.outline(BOX, 6.0, 2.0, WHITE));
        check(PI * 81.0, |c| c.circle(Point::new(28.25, 28.75), 9.0, WHITE));
        check(50.0 * 1.32, |c| c.polygon(&[
            Point::new(1.0, 3.09), Point::new(51.0, 3.09), Point::new(51.0, 4.41), Point::new(1.0, 4.41),
        ], WHITE));
        check(160.0, |c| c.polygon(&[
            Point::new(4.0, 4.0), Point::new(24.0, 20.0), Point::new(4.0, 20.0), Point::new(24.0, 4.0),
        ], WHITE));
    }

    #[test]
    fn nested_clips_limit_shapes_and_glyph_pixels_then_restore() {
        let mut c = canvas(1.5);
        let red = Rgb::hex(0xff0000);
        let all = Rect::new(-50.0, -50.0, 200.0, 200.0);
        c.clipped(Rect::new(2.0, 2.0, 8.0, 8.0), |c| {
            c.clipped(Rect::new(-1.0, 4.0, 7.0, 20.0), |c| {
                let style = TextStyle::new(crate::text::Face::Bold, 12.0);
                c.text(Point::new(0.0, 10.0), "Clipped", style, red);
                c.fill(all, WHITE);
                c.line(&[Point::new(0.0, 0.0), Point::new(60.0, 48.0)], 3.0, WHITE);
                c.blend(9, 7, red, 1.0);
                c.blend(2, 8, red, 1.0);
            });
            c.blend(9, 3, red, 1.0);
        });
        c.blend(0, 0, red, 1.0);
        for (i, pixel) in c.pixels.iter().enumerate() {
            let (x, y) = (i % 96, i / 96);
            let expected = match (x, y) {
                (0, 0) | (9, 3) => red,
                (3..9, 6..15) => WHITE,
                _ => BLACK,
            };
            assert_eq!(*pixel, expected.0, "at ({x}, {y})");
        }
    }

    #[test]
    fn panel_spans_follow_the_outline_at_fractional_scale() {
        let mut c = canvas(0.82);
        c.outline(Rect::new(0.0, 0.0, 64.0, 48.0), 10.0, 1.0, WHITE);
        let p = c.finish(10.0);
        assert_eq!(p.span(p.height), 0..0);
        assert_eq!(p.span(p.height / 2), 0..p.width);
        assert!(p.span(0).start > 0);
        for y in 0..p.height {
            let span = p.span(y);
            assert_eq!(span, p.span(p.height - 1 - y));
            assert_eq!(span.start, p.width - span.end);
            let edge = (y * p.width + span.start) as usize;
            assert!(p.pixels[edge][0] >= 128);
            if span.start > 0 {
                assert!(p.pixels[edge - 1][0] < 128);
            }
        }
    }

    #[test]
    fn retracing_a_line_never_darkens_its_edges() {
        let a = Point::new(5.0, 12.0);
        let b = Point::new(20.0, 12.0);
        let d = Point::new(20.0, 36.0);
        let mut once = canvas(0.5);
        let mut twice = canvas(0.5);
        once.line(&[a, b, d], 1.0, WHITE);
        twice.line(&[a, b, b, d, b, a], 1.0, WHITE);
        assert_eq!(once.pixels, twice.pixels);
        assert_eq!(once.pixels[5 * 32 + 6][0], 128);
    }

    #[test]
    fn empty_and_invalid_inputs_stay_in_bounds() {
        let mut c = canvas(1.0);
        c.line(&[], 1.0, WHITE);
        c.polygon(&[], WHITE);
        for v in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -f32::MAX, f32::MAX] {
            let rect = Rect::new(v, v, v, v);
            c.clipped(rect, |c| c.fill(Rect::new(0.0, 0.0, 64.0, 48.0), WHITE));
            c.rounded(rect, v, WHITE);
            c.outline(rect, v, v, WHITE);
            c.blend(v as i32, i32::MAX, WHITE, v);
            let mut empty = Canvas::new(Size::new(v, v), v, BLACK);
            let p = Point::new(v, v);
            empty.polygon(&[p, p, p], WHITE);
            empty.line(&[p, p], v, WHITE);
            assert_eq!(empty.finish(v).span(u32::MAX), 0..0);
        }
        assert!(c.pixels.iter().all(|p| *p == BLACK.0));
    }
}
