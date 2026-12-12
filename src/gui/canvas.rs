//! A small software 2D canvas.
//!
//! Pixels are `0xRRGGBBAA` (R in the top byte), the layout `OSScreen` takes, so a finished canvas
//! can be pushed to the console as is. Everything is integer math: the menus have to stay cheap
//! on a 1.24 GHz CPU without SIMD.

use super::font::Fonts;

pub type Color = u32;

/// Builds a color from 8-bit channels.
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a as u32
}

/// The same color with a new alpha.
pub const fn with_alpha(color: Color, alpha: u8) -> Color {
    (color & 0xFFFF_FF00) | alpha as u32
}

/// Linear blend of two colors, `t` in `0..=255` (0 = `a`, 255 = `b`). Alpha is taken from `a`.
pub fn mix(a: Color, b: Color, t: u32) -> Color {
    let ch = |shift: u32| {
        let x = (a >> shift) & 0xFF;
        let y = (b >> shift) & 0xFF;
        (x * (255 - t) + y * t) / 255
    };
    (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | (a & 0xFF)
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0x0000_00FF; width * height],
        }
    }

    pub fn clear(&mut self, color: Color) {
        self.pixels.fill(color);
    }

    /// Paints `src` over the pixel at `index`, honoring the source alpha.
    #[inline]
    fn blend(&mut self, index: usize, src: Color, coverage: u32) {
        let alpha = ((src & 0xFF) * coverage) / 255;
        if alpha == 0 {
            return;
        }
        if alpha >= 255 {
            self.pixels[index] = src | 0xFF;
            return;
        }
        let dst = self.pixels[index];
        let ch = |shift: u32| {
            let s = (src >> shift) & 0xFF;
            let d = (dst >> shift) & 0xFF;
            (s * alpha + d * (255 - alpha)) / 255
        };
        self.pixels[index] = (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | 0xFF;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = ((x + w).max(0) as usize).min(self.width);
        let y1 = ((y + h).max(0) as usize).min(self.height);
        for yy in y0..y1 {
            let row = yy * self.width;
            if color & 0xFF == 0xFF {
                self.pixels[row + x0..row + x1].fill(color);
            } else {
                for xx in x0..x1 {
                    self.blend(row + xx, color, 255);
                }
            }
        }
    }

    /// Vertical gradient over the whole canvas rows `y..y + h`.
    pub fn gradient_v(&mut self, y: i32, h: i32, top: Color, bottom: Color) {
        for row in 0..h {
            let t = if h > 1 {
                (row * 255 / (h - 1)) as u32
            } else {
                0
            };
            self.fill_rect(0, y + row, self.width as i32, 1, mix(top, bottom, t));
        }
    }

    /// One pixel of a rounded outline: the outer shape's coverage minus the inner one's.
    #[allow(clippy::too_many_arguments)] // the pixel and the outline it belongs to
    fn stroke_pixel(
        &mut self,
        x: i32,
        yy: i32,
        w: i32,
        h: i32,
        r: i32,
        thick: i32,
        px: i32,
        py: i32,
        color: Color,
    ) {
        let xx = x + px;
        if xx < 0 || xx >= self.width as i32 {
            return;
        }
        let outer = Self::round_coverage(w, h, r, px, py);
        let inner = if px >= thick && py >= thick && px < w - thick && py < h - thick {
            Self::round_coverage(
                w - 2 * thick,
                h - 2 * thick,
                (r - thick).max(0),
                px - thick,
                py - thick,
            )
        } else {
            0
        };
        let coverage = outer.saturating_sub(inner);
        if coverage > 0 {
            self.blend(yy as usize * self.width + xx as usize, color, coverage);
        }
    }

    /// Coverage (0..=255) of a rounded rectangle at pixel (px, py) relative to its corner.
    fn round_coverage(w: i32, h: i32, r: i32, px: i32, py: i32) -> u32 {
        // distance into the corner circle, only needed inside the four corner squares
        let cx = if px < r {
            r - px
        } else if px >= w - r {
            px - (w - r - 1)
        } else {
            0
        };
        let cy = if py < r {
            r - py
        } else if py >= h - r {
            py - (h - r - 1)
        } else {
            0
        };
        if cx == 0 || cy == 0 {
            return 255;
        }
        // squared distance in 1/16 pixel units to get a one pixel wide soft edge
        let d2 = (cx * cx + cy * cy) as i64;
        let r2 = (r * r) as i64;
        let outer = ((r + 1) * (r + 1)) as i64;
        if d2 <= r2 {
            255
        } else if d2 >= outer {
            0
        } else {
            (255 * (outer - d2) / (outer - r2)) as u32
        }
    }

    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: Color) {
        let r = r.min(w / 2).min(h / 2).max(0);
        for py in 0..h {
            let yy = y + py;
            if yy < 0 || yy >= self.height as i32 {
                continue;
            }
            // Only the four r by r corners have partial coverage; the rest is a plain span.
            let corner_row = py < r || py >= h - r;
            let (from, to) = if corner_row { (r, w - r) } else { (0, w) };
            self.span(yy as usize, x + from, x + to, color);
            if corner_row {
                for px in (0..r).chain(w - r..w) {
                    self.round_pixel(x, yy, w, h, r, px, py, color);
                }
            }
        }
    }

    /// Paints the pixels `x0..x1` of row `row` with full coverage (clipped to the canvas).
    fn span(&mut self, row: usize, x0: i32, x1: i32, color: Color) {
        let x0 = x0.max(0) as usize;
        let x1 = (x1.max(0) as usize).min(self.width);
        if x0 >= x1 || color & 0xFF == 0 {
            return;
        }
        let base = row * self.width;
        if color & 0xFF == 0xFF {
            self.pixels[base + x0..base + x1].fill(color);
        } else {
            for xx in x0..x1 {
                self.blend(base + xx, color, 255);
            }
        }
    }

    /// One pixel of a filled rounded rectangle, with its corner coverage.
    #[allow(clippy::too_many_arguments)] // the pixel and the rectangle it belongs to
    fn round_pixel(
        &mut self,
        x: i32,
        yy: i32,
        w: i32,
        h: i32,
        r: i32,
        px: i32,
        py: i32,
        color: Color,
    ) {
        let xx = x + px;
        if xx < 0 || xx >= self.width as i32 {
            return;
        }
        let coverage = Self::round_coverage(w, h, r, px, py);
        self.blend(yy as usize * self.width + xx as usize, color, coverage);
    }

    /// Outline of a rounded rectangle, `thick` pixels wide, drawn inside the bounds.
    #[allow(clippy::too_many_arguments)] // drawing primitives take a rectangle plus style
    pub fn stroke_round_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
        thick: i32,
        color: Color,
    ) {
        let r = r.min(w / 2).min(h / 2).max(0);
        for py in 0..h {
            let yy = y + py;
            if yy < 0 || yy >= self.height as i32 {
                continue;
            }
            let band = py < thick || py >= h - thick;
            let corner_row = py < r || py >= h - r;
            if band {
                // Top and bottom edge: no inner shape, so the coverage is the outer one, plain
                // except in the corners.
                let (from, to) = if corner_row { (r, w - r) } else { (0, w) };
                self.span(yy as usize, x + from, x + to, color);
                if corner_row {
                    for px in (0..r).chain(w - r..w) {
                        self.stroke_pixel(x, yy, w, h, r, thick, px, py, color);
                    }
                }
            } else {
                // Left and right edge and the corners; the middle is inside the outline.
                let left = (r + thick).min(w);
                let right = (w - r - thick).max(left);
                for px in (0..left).chain(right..w) {
                    self.stroke_pixel(x, yy, w, h, r, thick, px, py, color);
                }
            }
        }
    }

    /// Soft glow around a rounded rectangle: a few expanding translucent outlines.
    #[allow(clippy::too_many_arguments)] // drawing primitives take a rectangle plus style
    pub fn glow(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: Color, spread: i32) {
        for i in (1..=spread).rev() {
            let alpha = (60 * (spread - i + 1) / spread) as u8;
            self.stroke_round_rect(
                x - i,
                y - i,
                w + 2 * i,
                h + 2 * i,
                r + i,
                1,
                with_alpha(color, alpha),
            );
        }
    }

    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, color: Color) {
        self.fill_round_rect(cx - r, cy - r, 2 * r, 2 * r, r, color);
    }

    /// Darkens every pixel (`amount` 0..=255, 255 = black).
    pub fn dim(&mut self, amount: u32) {
        for p in self.pixels.iter_mut() {
            let ch = |shift: u32| (((*p >> shift) & 0xFF) * (255 - amount)) / 255;
            *p = (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | 0xFF;
        }
    }

    /// Draws `text` with its top-left at (x, y). Returns the advance width in pixels.
    #[allow(clippy::too_many_arguments)] // drawing primitives take a rectangle plus style
    pub fn text(
        &mut self,
        fonts: &mut Fonts,
        face: super::font::Face,
        px: u16,
        x: i32,
        y: i32,
        color: Color,
        text: &str,
    ) -> i32 {
        let ascent = fonts.ascent(face, px);
        let mut pen = x as f32;
        for ch in text.chars() {
            let glyph = fonts.glyph(face, ch, px);
            let gx = pen as i32 + glyph.xmin;
            let gy = y + ascent - glyph.ymin - glyph.height as i32;
            for row in 0..glyph.height {
                let yy = gy + row as i32;
                if yy < 0 || yy >= self.height as i32 {
                    continue;
                }
                for col in 0..glyph.width {
                    let xx = gx + col as i32;
                    if xx < 0 || xx >= self.width as i32 {
                        continue;
                    }
                    let cov = glyph.coverage[row * glyph.width + col] as u32;
                    if cov != 0 {
                        self.blend(yy as usize * self.width + xx as usize, color, cov);
                    }
                }
            }
            pen += glyph.advance;
        }
        pen as i32 - x
    }

    /// Width of `text` in pixels.
    pub fn text_width(fonts: &mut Fonts, face: super::font::Face, px: u16, text: &str) -> i32 {
        let mut width = 0.0;
        for ch in text.chars() {
            width += fonts.glyph(face, ch, px).advance;
        }
        width as i32
    }

    /// Nearest-neighbor copy of a `0xRRGGBBAA` image centered and scaled to fit inside the canvas.
    pub fn blit_fit(&mut self, src: &[u32], src_w: usize, src_h: usize) {
        if src_w == 0 || src_h == 0 {
            return;
        }
        let scale_x = self.width * 256 / src_w;
        let scale_y = self.height * 256 / src_h;
        let scale = scale_x.min(scale_y);
        let out_w = src_w * scale / 256;
        let out_h = src_h * scale / 256;
        let x0 = (self.width - out_w) / 2;
        let y0 = (self.height - out_h) / 2;
        for y in 0..out_h {
            let sy = y * 256 / scale;
            for x in 0..out_w {
                let sx = x * 256 / scale;
                self.pixels[(y0 + y) * self.width + x0 + x] = src[sy * src_w + sx] | 0xFF;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rounded rectangle fill as it was before the spans: every pixel through the coverage.
    fn reference_fill(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, r: i32, color: Color) {
        let r = r.min(w / 2).min(h / 2).max(0);
        for py in 0..h {
            let yy = y + py;
            if yy < 0 || yy >= c.height as i32 {
                continue;
            }
            for px in 0..w {
                let xx = x + px;
                if xx < 0 || xx >= c.width as i32 {
                    continue;
                }
                let coverage = Canvas::round_coverage(w, h, r, px, py);
                c.blend(yy as usize * c.width + xx as usize, color, coverage);
            }
        }
    }

    /// The outline as it was before: outer minus inner coverage at every pixel.
    #[allow(clippy::too_many_arguments)]
    fn reference_stroke(
        c: &mut Canvas,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
        thick: i32,
        color: Color,
    ) {
        let r = r.min(w / 2).min(h / 2).max(0);
        for py in 0..h {
            let yy = y + py;
            if yy < 0 || yy >= c.height as i32 {
                continue;
            }
            for px in 0..w {
                let xx = x + px;
                if xx < 0 || xx >= c.width as i32 {
                    continue;
                }
                let outer = Canvas::round_coverage(w, h, r, px, py);
                let inner = if px >= thick && py >= thick && px < w - thick && py < h - thick {
                    Canvas::round_coverage(
                        w - 2 * thick,
                        h - 2 * thick,
                        (r - thick).max(0),
                        px - thick,
                        py - thick,
                    )
                } else {
                    0
                };
                let coverage = outer.saturating_sub(inner);
                if coverage > 0 {
                    c.blend(yy as usize * c.width + xx as usize, color, coverage);
                }
            }
        }
    }

    /// A canvas with a pattern in it, so a blend and a plain write give different results.
    fn patterned() -> Canvas {
        let mut c = Canvas::new(48, 40);
        for (i, p) in c.pixels.iter_mut().enumerate() {
            *p = rgba((i * 7) as u8, (i * 13) as u8, (i * 29) as u8, 0xFF);
        }
        c
    }

    #[test]
    fn span_based_rounded_shapes_match_the_per_pixel_ones() {
        let colors = [
            rgba(0x10, 0x28, 0x1A, 0xFF),
            rgba(0x2E, 0xCC, 0x71, 0x80),
            rgba(0xFF, 0xFF, 0xFF, 0x00),
        ];
        let mut cases = 0;
        for &(x, y) in &[(0, 0), (5, 4), (-6, -3), (30, 25)] {
            for &(w, h) in &[(1, 1), (2, 9), (9, 2), (13, 11), (24, 30), (40, 36)] {
                for &r in &[0, 1, 3, 6, 14, 50] {
                    for &thick in &[0, 1, 2, 5, 30] {
                        for &color in &colors {
                            let (mut a, mut b) = (patterned(), patterned());
                            a.fill_round_rect(x, y, w, h, r, color);
                            reference_fill(&mut b, x, y, w, h, r, color);
                            assert_eq!(a.pixels, b.pixels, "fill {x},{y} {w}x{h} r{r} {color:08X}");
                            let (mut a, mut b) = (patterned(), patterned());
                            a.stroke_round_rect(x, y, w, h, r, thick, color);
                            reference_stroke(&mut b, x, y, w, h, r, thick, color);
                            assert_eq!(
                                a.pixels, b.pixels,
                                "stroke {x},{y} {w}x{h} r{r} t{thick} {color:08X}"
                            );
                            cases += 2;
                        }
                    }
                }
            }
        }
        assert!(cases > 1000);
    }
}
