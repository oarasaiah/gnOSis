//! Board-agnostic software framebuffer UI with `cosmic-text` TrueType rendering,
//! Porter-Duff alpha compositing, measured layout, bounded media caching, and PNG export (R02, R05, R07).

pub mod fbdev;
pub mod icons;
pub mod theme;

use std::path::Path;

use ultrax_media::encode_rgba_png;
use ultrax_shared_study::BoundedByteCache;

pub const SCREEN_W: u32 = 1024;
pub const SCREEN_H: u32 = 768;
pub const FRAMEBUFFER_BYTES: usize = (SCREEN_W as usize) * (SCREEN_H as usize) * 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl DirtyRect {
    pub fn full_screen() -> Self {
        Self::full(SCREEN_W, SCREEN_H)
    }

    pub fn full(w: u32, h: u32) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    pub fn area(&self) -> u64 {
        (self.w as u64) * (self.h as u64)
    }

    pub fn union(self, other: Self, max_w: u32, max_h: u32) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w).min(max_w);
        let y1 = (self.y + self.h).max(other.y + other.h).min(max_h);
        Self {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }
}

/// Compact 5x7 fallback bitmap glyph lookup when no TrueType font is present on disk.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x04],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        ' ' => [0x00; 7],
        _ => [0x00, 0x0E, 0x0A, 0x0E, 0x00, 0x00, 0x00],
    }
}

pub struct Framebuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    dirty: Option<DirtyRect>,
}

impl Framebuffer {
    pub fn new() -> Self {
        Self::with_size(SCREEN_W, SCREEN_H)
    }

    pub fn with_size(width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            width: w,
            height: h,
            pixels: vec![0u8; (w as usize) * (h as usize) * 4],
            dirty: Some(DirtyRect::full(w, h)),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    pub fn export_png(&self) -> Result<Vec<u8>, String> {
        encode_rgba_png(self.width, self.height, &self.pixels)
    }

    pub fn fill_rect(&mut self, rect: DirtyRect, rgba: [u8; 4]) {
        let x1 = (rect.x + rect.w).min(self.width);
        let y1 = (rect.y + rect.h).min(self.height);
        for y in rect.y.min(self.height)..y1 {
            let row = (y as usize) * (self.width as usize) * 4;
            for x in rect.x.min(self.width)..x1 {
                let off = row + (x as usize) * 4;
                self.pixels[off..off + 4].copy_from_slice(&rgba);
            }
        }
        self.mark_dirty(rect);
    }

    pub fn fill_rect_alpha(&mut self, rect: DirtyRect, rgba: [u8; 4]) {
        let a = rgba[3] as u32;
        let inv = 255 - a;
        let x1 = (rect.x + rect.w).min(self.width);
        let y1 = (rect.y + rect.h).min(self.height);
        for y in rect.y.min(self.height)..y1 {
            let row = (y as usize) * (self.width as usize) * 4;
            for x in rect.x.min(self.width)..x1 {
                let off = row + (x as usize) * 4;
                self.pixels[off] = ((rgba[0] as u32 * a + self.pixels[off] as u32 * inv) / 255) as u8;
                self.pixels[off + 1] = ((rgba[1] as u32 * a + self.pixels[off + 1] as u32 * inv) / 255) as u8;
                self.pixels[off + 2] = ((rgba[2] as u32 * a + self.pixels[off + 2] as u32 * inv) / 255) as u8;
                self.pixels[off + 3] = 255;
            }
        }
        self.mark_dirty(rect);
    }

    #[inline]
    fn blend_px(&mut self, px: u32, py: u32, rgba: [u8; 4], cov: f32) {
        if px >= self.width || py >= self.height || cov <= 0.002 {
            return;
        }
        let a = ((rgba[3] as f32 * cov.clamp(0.0, 1.0)).round() as u32).min(255);
        if a == 0 {
            return;
        }
        let off = (py as usize * self.width as usize + px as usize) * 4;
        if a == 255 {
            self.pixels[off..off + 4].copy_from_slice(&[rgba[0], rgba[1], rgba[2], 255]);
        } else {
            let inv = 255 - a;
            self.pixels[off] = ((rgba[0] as u32 * a + self.pixels[off] as u32 * inv) / 255) as u8;
            self.pixels[off + 1] = ((rgba[1] as u32 * a + self.pixels[off + 1] as u32 * inv) / 255) as u8;
            self.pixels[off + 2] = ((rgba[2] as u32 * a + self.pixels[off + 2] as u32 * inv) / 255) as u8;
            self.pixels[off + 3] = 255;
        }
    }

    /// Anti-aliased SDF rounded rectangle fill.
    pub fn fill_rounded_rect(&mut self, rect: DirtyRect, radius: f32, rgba: [u8; 4]) {
        if rect.w == 0 || rect.h == 0 || rgba[3] == 0 {
            return;
        }
        let r = radius.min(rect.w as f32 * 0.5).min(rect.h as f32 * 0.5).max(0.0);
        if r <= 0.5 {
            self.fill_rect_alpha(rect, rgba);
            return;
        }
        let x0 = rect.x.min(self.width);
        let y0 = rect.y.min(self.height);
        let x1 = (rect.x + rect.w).min(self.width);
        let y1 = (rect.y + rect.h).min(self.height);
        let cx = rect.x as f32 + rect.w as f32 * 0.5;
        let cy = rect.y as f32 + rect.h as f32 * 0.5;
        let hx = rect.w as f32 * 0.5 - r;
        let hy = rect.h as f32 * 0.5 - r;
        let ri = r.ceil() as u32;
        for py in y0..y1 {
            let in_mid_y = py >= rect.y + ri && py < (rect.y + rect.h).saturating_sub(ri);
            if in_mid_y && rgba[3] == 255 {
                let row_off = py as usize * self.width as usize;
                for px in x0..x1 {
                    let off = (row_off + px as usize) * 4;
                    self.pixels[off..off + 4].copy_from_slice(&[rgba[0], rgba[1], rgba[2], 255]);
                }
                continue;
            }
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dy = (py as f32 + 0.5 - cy).abs() - hy;
                let sd = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - r;
                let cov = (0.5 - sd).clamp(0.0, 1.0);
                self.blend_px(px, py, rgba, cov);
            }
        }
        self.mark_dirty(rect);
    }

    /// Anti-aliased inset rounded-rectangle stroke (exact 3 px inset Pine focus rim).
    pub fn stroke_rounded_rect_inset(
        &mut self,
        rect: DirtyRect,
        radius: f32,
        stroke_px: f32,
        rgba: [u8; 4],
    ) {
        if rect.w == 0 || rect.h == 0 || stroke_px <= 0.0 || rgba[3] == 0 {
            return;
        }
        let r = radius.min(rect.w as f32 * 0.5).min(rect.h as f32 * 0.5).max(0.0);
        let x0 = rect.x.min(self.width);
        let y0 = rect.y.min(self.height);
        let x1 = (rect.x + rect.w).min(self.width);
        let y1 = (rect.y + rect.h).min(self.height);
        let cx = rect.x as f32 + rect.w as f32 * 0.5;
        let cy = rect.y as f32 + rect.h as f32 * 0.5;
        let hx = rect.w as f32 * 0.5 - r;
        let hy = rect.h as f32 * 0.5 - r;
        let band = (stroke_px + r + 2.0).ceil() as u32;
        for py in y0..y1 {
            let near_y = py < rect.y + band || py >= (rect.y + rect.h).saturating_sub(band);
            for px in x0..x1 {
                if !near_y && px >= rect.x + band && px < (rect.x + rect.w).saturating_sub(band) {
                    continue;
                }
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dy = (py as f32 + 0.5 - cy).abs() - hy;
                let sd = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - r;
                // Inset stroke occupies sd in [-stroke_px, 0]
                let outer = (0.5 - sd).clamp(0.0, 1.0);
                let inner = (0.5 - (sd + stroke_px)).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                self.blend_px(px, py, rgba, cov);
            }
        }
        self.mark_dirty(rect);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, rgba: [u8; 4]) {
        let x0 = ((cx - r - 1.0).floor().max(0.0) as u32).min(self.width);
        let y0 = ((cy - r - 1.0).floor().max(0.0) as u32).min(self.height);
        let x1 = ((cx + r + 1.0).ceil().max(0.0) as u32).min(self.width);
        let y1 = ((cy + r + 1.0).ceil().max(0.0) as u32).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend_px(px, py, rgba, cov);
            }
        }
        self.mark_dirty(DirtyRect { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) });
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, stroke_px: f32, rgba: [u8; 4]) {
        let x0 = ((cx - r - 2.0).floor().max(0.0) as u32).min(self.width);
        let y0 = ((cy - r - 2.0).floor().max(0.0) as u32).min(self.height);
        let x1 = ((cx + r + 2.0).ceil().max(0.0) as u32).min(self.width);
        let y1 = ((cy + r + 2.0).ceil().max(0.0) as u32).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) - r;
                let outer = (0.5 - d).clamp(0.0, 1.0);
                let inner = (0.5 - (d + stroke_px)).clamp(0.0, 1.0);
                self.blend_px(px, py, rgba, (outer - inner).clamp(0.0, 1.0));
            }
        }
        self.mark_dirty(DirtyRect { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) });
    }

    pub fn draw_hline(&mut self, x: u32, y: u32, w: u32, rgba: [u8; 4]) {
        self.fill_rect_alpha(DirtyRect { x, y, w, h: 1 }, rgba);
    }


    /// Draws the embedded `gnOSis` logo (`assets/branding/gnosis_logo.png`) scaled to `size x size`
    /// and tinted with `tint` while preserving smooth RGBA alpha antialiasing.
    pub fn draw_brand_logo(
        &mut self,
        cache: &mut icons::IconCache,
        x: i32,
        y: i32,
        size: u32,
        tint: [u8; 4],
    ) {
        let key = format!("__gnosis_logo@{}#{:02x}{:02x}{:02x}", size, tint[0], tint[1], tint[2]);
        if let Some((w, h, rgba)) = cache.get_custom(&key) {
            self.blit_rgba(x, y, w, h, &rgba);
            return;
        }
        const LOGO_PNG: &[u8] = include_bytes!("../../../assets/branding/gnosis_logo.png");
        if let Ok((w, h, mut rgba)) = ultrax_media::decode_png_bytes_bounded_rgba(LOGO_PNG, size.max(16), size.max(16)) {
            for px in rgba.chunks_exact_mut(4) {
                if px[3] > 0 {
                    px[0] = tint[0];
                    px[1] = tint[1];
                    px[2] = tint[2];
                }
            }
            cache.insert_custom(key, w, h, rgba.clone());
            self.blit_rgba(x, y, w, h, &rgba);
        }
    }

    pub fn draw_icon(
        &mut self,
        cache: &mut icons::IconCache,
        name: &str,
        x: i32,
        y: i32,
        size: u32,
        tint: Option<[u8; 4]>,
    ) {
        if let Some((w, h, rgba)) = cache.get_or_rasterize(name, size, tint) {
            self.blit_rgba(x, y, w, h, &rgba);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_button_cap(
        &mut self,
        tt: &mut TrueTypeRenderer,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        label: &str,
        circular: bool,
        border: [u8; 4],
        fg: [u8; 4],
    ) {
        if circular {
            let r = (w.min(h) as f32) * 0.5;
            self.stroke_circle(x as f32 + r, y as f32 + r, r, 1.25, border);
        } else {
            self.stroke_rounded_rect_inset(
                DirtyRect { x: x.max(0) as u32, y: y.max(0) as u32, w, h },
                6.0,
                1.2,
                border,
            );
        }
        let font_sz = (h as f32 * 0.54).clamp(16.0, 22.0);
        let ty = y + ((h as f32 - font_sz * 1.15) * 0.5).round() as i32;
        let _ = tt.draw_text_styled(
            self,
            x,
            ty,
            w as f32,
            font_sz,
            font_sz * 1.15,
            600,
            false,
            TextAlign::Center,
            label,
            fg,
            0,
            self.height as i32,
        );
    }

    pub fn draw_text(&mut self, x: i32, y: i32, scale: u32, text: &str, rgba: [u8; 4]) -> i32 {
        let scale = scale.max(1);
        let step = (6 * scale) as i32;
        let mut cx = x;
        let mut cy = y;
        for ch in text.chars() {
            if ch == '\n' {
                cx = x;
                cy += (9 * scale) as i32;
                continue;
            }
            let bmp = glyph_5x7(ch);
            for (row_i, bits) in bmp.iter().enumerate() {
                for col_i in 0..5 {
                    if (bits >> (4 - col_i)) & 1 == 1 {
                        let px = cx + (col_i as i32) * (scale as i32);
                        let py = cy + (row_i as i32) * (scale as i32);
                        if px >= 0 && py >= 0 && (px as u32) < self.width && (py as u32) < self.height {
                            self.fill_rect(
                                DirtyRect {
                                    x: px as u32,
                                    y: py as u32,
                                    w: scale,
                                    h: scale,
                                },
                                rgba,
                            );
                        }
                    }
                }
            }
            cx += step;
        }
        (cy - y) + (9 * scale) as i32
    }

    /// Porter-Duff source-over alpha-blended RGBA blit with smooth vertical clipping `(clip_top..clip_bottom)`.
    pub fn blit_rgba_clipped(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        w: u32,
        h: u32,
        src: &[u8],
        clip_top: i32,
        clip_bottom: i32,
    ) {
        let top = clip_top.max(0);
        let bottom = clip_bottom.min(self.height as i32);
        for sy in 0..h {
            let dy = dst_y + sy as i32;
            if dy < top || dy >= bottom {
                continue;
            }
            let drow = (dy as usize) * (self.width as usize) * 4;
            let srow = (sy as usize) * (w as usize) * 4;
            for sx in 0..w {
                let dx = dst_x + sx as i32;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let soff = srow + (sx as usize) * 4;
                let a = src[soff + 3] as u32;
                if a == 0 {
                    continue;
                }
                let doff = drow + (dx as usize) * 4;
                if a == 255 {
                    self.pixels[doff..doff + 4].copy_from_slice(&src[soff..soff + 4]);
                } else {
                    let inv = 255 - a;
                    self.pixels[doff] = ((src[soff] as u32 * a + self.pixels[doff] as u32 * inv) / 255) as u8;
                    self.pixels[doff + 1] = ((src[soff + 1] as u32 * a + self.pixels[doff + 1] as u32 * inv) / 255) as u8;
                    self.pixels[doff + 2] = ((src[soff + 2] as u32 * a + self.pixels[doff + 2] as u32 * inv) / 255) as u8;
                    self.pixels[doff + 3] = 255;
                }
            }
        }
        self.mark_dirty(DirtyRect {
            x: dst_x.max(0) as u32,
            y: dst_y.max(top) as u32,
            w: w.min(self.width),
            h: h.min(self.height),
        });
    }

    pub fn blit_rgba(&mut self, dst_x: i32, dst_y: i32, w: u32, h: u32, src: &[u8]) {
        self.blit_rgba_clipped(dst_x, dst_y, w, h, src, 0, self.height as i32);
    }

    pub fn mark_dirty(&mut self, rect: DirtyRect) {
        self.dirty = Some(match self.dirty {
            Some(prev) => prev.union(rect, self.width, self.height),
            None => rect,
        });
    }

    pub fn take_dirty(&mut self) -> Option<DirtyRect> {
        self.dirty.take()
    }

    pub fn count_non_bg_pixels(&self, rect: DirtyRect, bg: [u8; 4]) -> usize {
        let x1 = (rect.x + rect.w).min(self.width);
        let y1 = (rect.y + rect.h).min(self.height);
        let mut count = 0usize;
        for y in rect.y.min(self.height)..y1 {
            let row = (y as usize) * (self.width as usize) * 4;
            for x in rect.x.min(self.width)..x1 {
                let off = row + (x as usize) * 4;
                if self.pixels[off] != bg[0]
                    || self.pixels[off + 1] != bg[1]
                    || self.pixels[off + 2] != bg[2]
                {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn draw_canvas_ops(
        &mut self,
        ox: i32,
        oy: i32,
        ops: &[ultrax_render::CanvasDrawOp],
        tt: &mut TrueTypeRenderer,
    ) {
        for op in ops {
            match op {
                ultrax_render::CanvasDrawOp::FillRect { x, y, w, h, color } => {
                    let rx = (ox + *x as i32).max(0) as u32;
                    let ry = (oy + *y as i32).max(0) as u32;
                    self.fill_rect(
                        DirtyRect {
                            x: rx,
                            y: ry,
                            w: (*w).max(1.0) as u32,
                            h: (*h).max(1.0) as u32,
                        },
                        *color,
                    );
                }
                ultrax_render::CanvasDrawOp::StrokeRect { x, y, w, h, color } => {
                    let rx = (ox + *x as i32).max(0) as u32;
                    let ry = (oy + *y as i32).max(0) as u32;
                    let rw = (*w).max(2.0) as u32;
                    let rh = (*h).max(2.0) as u32;
                    self.fill_rect(DirtyRect { x: rx, y: ry, w: rw, h: 2 }, *color);
                    self.fill_rect(DirtyRect { x: rx, y: ry + rh.saturating_sub(2), w: rw, h: 2 }, *color);
                    self.fill_rect(DirtyRect { x: rx, y: ry, w: 2, h: rh }, *color);
                    self.fill_rect(DirtyRect { x: rx + rw.saturating_sub(2), y: ry, w: 2, h: rh }, *color);
                }
                ultrax_render::CanvasDrawOp::ClearRect { x, y, w, h } => {
                    let rx = (ox + *x as i32).max(0) as u32;
                    let ry = (oy + *y as i32).max(0) as u32;
                    self.fill_rect(
                        DirtyRect {
                            x: rx,
                            y: ry,
                            w: (*w).max(1.0) as u32,
                            h: (*h).max(1.0) as u32,
                        },
                        [18, 22, 28, 255],
                    );
                }
                ultrax_render::CanvasDrawOp::FillText { x, y, text, color } => {
                    let _ = tt.draw_text_into(self, ox + *x as i32, oy + *y as i32, 320.0, 16.0, text, *color);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_layout_document_themed(
        &mut self,
        doc: &ultrax_render::LayoutDocument,
        media_dir: &Path,
        media_cache: &mut BoundedByteCache<(u32, u32, Vec<u8>)>,
        scroll_y: i32,
        pan_x: i32,
        zoom: f32,
        tt: &mut TrueTypeRenderer,
        viewport_top: i32,
        viewport_bottom: i32,
        palette: &theme::ThemePalette,
        scale: theme::TextScale,
    ) -> i32 {
        let viewport_h = (viewport_bottom - viewport_top).max(1);
        let tiny = self.width <= 360 || self.height <= 260 || viewport_h <= 190;
        let compact = !tiny && (self.width < 760 || self.height < 520 || viewport_h < 400);
        let clamped_zoom = zoom.clamp(0.75, 3.0);
        let text_zoom = clamped_zoom.min(1.5);
        let margin_x: i32 = if tiny {
            if self.width <= 260 { 10 } else { 12 }
        } else if compact {
            20
        } else if self.width >= 960 {
            96
        } else {
            32
        };
        let pad_x = margin_x - pan_x;
        let max_w = (self.width as f32 - (margin_x * 2) as f32).max(48.0);
        let (
            top_pad,
            hr_gap,
            heading_gap,
            para_gap,
            list_gap,
            table_gap,
            hint_gap,
            media_gap,
            canvas_gap,
            meta_gap,
        ) = if tiny {
            (6, 8, 6, 7, 5, 8, 8, 10, 10, 6)
        } else if compact {
            (12, 12, 10, 10, 7, 10, 10, 14, 12, 8)
        } else {
            (20, 20, 14, 16, 10, 14, 14, 20, 16, 12)
        };
        let mut y: i32 = viewport_top + top_pad - scroll_y;
        let fit_metrics = |role: theme::TypeRole| -> theme::TypeMetrics {
            let m = theme::TypeMetrics::for_role(role, scale);
            if tiny {
                let (px_scale, lh_ratio, min_px) = match role {
                    theme::TypeRole::Meta => (0.56, 1.22, 11.0),
                    theme::TypeRole::Heading => (0.52, 1.20, 14.0),
                    _ => (0.52, 1.22, 13.0),
                };
                let px = (m.px * px_scale).max(min_px);
                theme::TypeMetrics {
                    px,
                    line_h: (px * lh_ratio).ceil(),
                    weight: m.weight,
                }
            } else if compact {
                let (px_scale, lh_ratio, min_px) = match role {
                    theme::TypeRole::Meta => (0.74, 1.26, 13.0),
                    theme::TypeRole::Heading => (0.72, 1.20, 18.0),
                    _ => (0.72, 1.28, 16.0),
                };
                let px = (m.px * px_scale).max(min_px);
                theme::TypeMetrics {
                    px,
                    line_h: (px * lh_ratio).ceil(),
                    weight: m.weight,
                }
            } else {
                m
            }
        };
        let body_m = fit_metrics(theme::TypeRole::Body);
        let prompt_m = fit_metrics(theme::TypeRole::Prompt);
        let heading_m = fit_metrics(theme::TypeRole::Heading);
        let meta_m = fit_metrics(theme::TypeRole::Meta);

        for block in &doc.blocks {
            if y >= viewport_bottom {
                break;
            }
            match block {
                ultrax_render::LayoutBlock::HorizontalRule => {
                    if y >= viewport_top.max(0) && y < viewport_bottom {
                        self.draw_hline(
                            margin_x as u32,
                            y as u32,
                            self.width.saturating_sub((margin_x * 2) as u32),
                            palette.border_subtle,
                        );
                    }
                    y += hr_gap;
                }
                ultrax_render::LayoutBlock::Heading { level, text, style } => {
                    let (sz, lh) = match level {
                        1 => (heading_m.px * 0.85, heading_m.line_h * 0.85),
                        2 => (prompt_m.px, prompt_m.line_h),
                        _ => (body_m.px, body_m.line_h),
                    };
                    let fg = style.color.unwrap_or(palette.text_primary);
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x,
                        y,
                        max_w,
                        sz * text_zoom,
                        lh * text_zoom,
                        600,
                        false,
                        TextAlign::Left,
                        text,
                        fg,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += dh + heading_gap;
                }
                ultrax_render::LayoutBlock::Paragraph { text, style } => {
                    let fg = style.color.unwrap_or(palette.text_primary);
                    let is_short = text.len() < 72 && !text.contains('\n');
                    let (sz, lh, align) = if is_short && doc.blocks.len() <= 5 {
                        (prompt_m.px, prompt_m.line_h, TextAlign::Center)
                    } else {
                        (body_m.px, body_m.line_h, TextAlign::Left)
                    };
                    if let Some(bg) = style.background_color {
                        let bg_pad = if tiny { 6.0 } else if compact { 8.0 } else { 12.0 };
                        let est_h = (lh * text_zoom + bg_pad).round() as u32;
                        let rect_top = y.max(viewport_top);
                        let rect_bot = (y + est_h as i32).min(viewport_bottom);
                        if rect_bot > rect_top {
                            self.fill_rounded_rect(
                                DirtyRect {
                                    x: pad_x.max(0) as u32,
                                    y: rect_top as u32,
                                    w: (max_w as u32).min(self.width.saturating_sub(pad_x.max(0) as u32)),
                                    h: (rect_bot - rect_top) as u32,
                                },
                                theme::RADIUS_SM,
                                bg,
                            );
                        }
                    }
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x,
                        y,
                        max_w,
                        sz * text_zoom,
                        lh * text_zoom,
                        if style.bold { 600 } else { 400 },
                        style.italic,
                        align,
                        text,
                        fg,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += dh + para_gap;
                }
                ultrax_render::LayoutBlock::ListItem { text, style } => {
                    let line = format!("•  {text}");
                    let fg = style.color.unwrap_or(palette.text_primary);
                    let list_indent = if tiny { 8 } else if compact { 10 } else { 12 };
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x + list_indent,
                        y,
                        (max_w - list_indent as f32).max(32.0),
                        body_m.px * text_zoom,
                        body_m.line_h * text_zoom,
                        if style.bold { 600 } else { 400 },
                        style.italic,
                        TextAlign::Left,
                        &line,
                        fg,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += dh + list_gap;
                }
                ultrax_render::LayoutBlock::Table { rows } => {
                    let cell_pad_x = if tiny { 4u32 } else if compact { 6u32 } else { 10u32 };
                    let cell_pad_y = if tiny { 4u32 } else if compact { 6u32 } else { 8u32 };
                    let min_col_w = if tiny || compact { 32u32 } else { 80u32 };
                    for (ri, row) in rows.iter().enumerate() {
                        if y >= viewport_bottom {
                            break;
                        }
                        let cols = row.len().max(1) as u32;
                        let col_w = ((max_w as u32) / cols).max(min_col_w);
                        let row_h = (meta_m.line_h + (cell_pad_y * 2) as f32).round() as u32;
                        let rect_top = y.max(viewport_top);
                        let rect_bot = (y + row_h as i32).min(viewport_bottom);
                        let table_w = (max_w as u32).min(self.width.saturating_sub(pad_x.max(0) as u32));
                        if rect_bot > rect_top {
                            let bg = if ri == 0 { palette.bg_surface } else { palette.bg_card };
                            self.fill_rect(
                                DirtyRect {
                                    x: pad_x.max(0) as u32,
                                    y: rect_top as u32,
                                    w: table_w,
                                    h: (rect_bot - rect_top) as u32,
                                },
                                bg,
                            );
                            let hr_y = y + row_h as i32 - 1;
                            if hr_y >= viewport_top.max(0) && hr_y < viewport_bottom {
                                self.draw_hline(
                                    pad_x.max(0) as u32,
                                    hr_y as u32,
                                    table_w,
                                    palette.border_subtle,
                                );
                            }
                        }
                        let mut max_cell_h = 0i32;
                        for (ci, (cell, is_hdr)) in row.iter().enumerate() {
                            let (_, ch) = tt.draw_text_styled(
                                self,
                                pad_x + (ci as u32 * col_w) as i32 + cell_pad_x as i32,
                                y + cell_pad_y as i32,
                                col_w.saturating_sub(cell_pad_x * 2).max(16) as f32,
                                meta_m.px,
                                meta_m.line_h,
                                if *is_hdr || ri == 0 { 600 } else { 400 },
                                false,
                                TextAlign::Left,
                                cell,
                                if *is_hdr || ri == 0 { palette.text_primary } else { palette.text_secondary },
                                viewport_top,
                                viewport_bottom,
                            );
                            max_cell_h = max_cell_h.max(ch);
                        }
                        y += (row_h as i32).max(max_cell_h + (cell_pad_y * 2) as i32);
                    }
                    y += table_gap;
                }
                ultrax_render::LayoutBlock::CollapsibleHint { summary, body, expanded } => {
                    let hint_pad_x = if tiny { 8 } else if compact { 12 } else { 16 };
                    let hint_pad_y = if tiny { 6 } else if compact { 8 } else { 10 };
                    let h_rect_h = if *expanded {
                        (body_m.line_h * 2.2) as u32
                    } else {
                        (meta_m.line_h + (hint_pad_y * 2) as f32) as u32
                    };
                    let rect_top = y.max(viewport_top);
                    let rect_bot = (y + h_rect_h as i32).min(viewport_bottom);
                    if rect_bot > rect_top {
                        self.fill_rounded_rect(
                            DirtyRect {
                                x: pad_x.max(0) as u32,
                                y: rect_top as u32,
                                w: (max_w as u32).min(self.width.saturating_sub(pad_x.max(0) as u32)),
                                h: (rect_bot - rect_top) as u32,
                            },
                            theme::RADIUS_MD,
                            palette.bg_surface,
                        );
                    }
                    let txt = if *expanded {
                        format!("{summary}: {body}")
                    } else {
                        format!("{summary}  (press H to expand)")
                    };
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x + hint_pad_x,
                        y + hint_pad_y,
                        (max_w - (hint_pad_x * 2) as f32).max(32.0),
                        meta_m.px,
                        meta_m.line_h,
                        if *expanded { 400 } else { 600 },
                        false,
                        TextAlign::Left,
                        &txt,
                        palette.text_secondary,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += (dh + hint_pad_y * 2).max(h_rect_h as i32) + hint_gap;
                }
                ultrax_render::LayoutBlock::Image { src } => {
                    let base_img_h = if tiny {
                        (viewport_h as f32).clamp(96.0, 220.0)
                    } else if compact {
                        (viewport_h as f32).clamp(160.0, 340.0)
                    } else {
                        460.0
                    };
                    let target_w = ((max_w * clamped_zoom).round() as u32).clamp(64, 2048);
                    let target_h = ((base_img_h * clamped_zoom).round() as u32).clamp(64, 1536);
                    let cache_key = format!("img:{src}@{target_w}x{target_h}");
                    let decoded = if let Some(hit) = media_cache.get(&cache_key) {
                        Some(hit.clone())
                    } else {
                        let full = media_dir.join(src);
                        let res = if src.to_ascii_lowercase().ends_with(".svg") {
                            std::fs::read_to_string(&full)
                                .ok()
                                .and_then(|svg| ultrax_render::rasterize_svg_bounded(&svg, target_w, target_h).ok())
                        } else {
                            ultrax_media::decode_file_bounded_rgba(&full, target_w, target_h).ok()
                        };
                        if let Some((iw, ih, rgba)) = res {
                            let b = rgba.len();
                            media_cache.insert(cache_key, b, (iw, ih, rgba.clone()));
                            Some((iw, ih, rgba))
                        } else {
                            None
                        }
                    };
                    if let Some((iw, ih, rgba)) = decoded {
                        let cx = if (iw as i32) < (max_w as i32) {
                            pad_x + ((max_w as i32 - iw as i32) / 2)
                        } else {
                            pad_x
                        };
                        if palette.mode == theme::ThemeMode::Dark && y + ih as i32 > viewport_top {
                            self.fill_rounded_rect(
                                DirtyRect {
                                    x: (cx - 8).max(0) as u32,
                                    y: (y - 8).max(viewport_top) as u32,
                                    w: (iw + 16).min(self.width),
                                    h: ih + 16,
                                },
                                theme::RADIUS_MD,
                                palette.media_paper,
                            );
                        }
                        self.blit_rgba_clipped(cx, y, iw, ih, &rgba, viewport_top, viewport_bottom);
                        y += ih as i32 + media_gap;
                    } else {
                        let (_, dh) = tt.draw_text_styled(
                            self,
                            pad_x,
                            y,
                            max_w,
                            meta_m.px,
                            meta_m.line_h,
                            400,
                            true,
                            TextAlign::Left,
                            &format!("[Image: {src}]"),
                            palette.text_muted,
                            viewport_top,
                            viewport_bottom,
                        );
                        y += dh + if tiny { 6 } else if compact { 8 } else { 10 };
                    }
                }
                ultrax_render::LayoutBlock::Svg { raw_xml } => {
                    let base_svg_h = if tiny {
                        (viewport_h as f32).clamp(80.0, 180.0)
                    } else if compact {
                        (viewport_h as f32).clamp(140.0, 260.0)
                    } else {
                        340.0
                    };
                    let target_w = ((max_w * clamped_zoom).round() as u32).clamp(64, self.width * 2);
                    let target_h = ((base_svg_h * clamped_zoom).round() as u32).clamp(48, self.height * 2);
                    let mut h: u64 = 0xcbf29ce484222325;
                    for &b in raw_xml.as_bytes() {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                    let svg_key = format!("svg:{h:016x}:{}:{target_w}x{target_h}", palette.mode == theme::ThemeMode::Dark);
                    let decoded_svg = if let Some(cached) = media_cache.get(&svg_key) {
                        Ok(cached.clone())
                    } else {
                        match ultrax_render::rasterize_svg_bounded(raw_xml, target_w, target_h) {
                            Ok(img) => {
                                media_cache.insert(svg_key, img.2.len(), img.clone());
                                Ok(img)
                            }
                            Err(e) => Err(e),
                        }
                    };
                    if let Ok((iw, ih, rgba)) = decoded_svg {
                        let cx = if (iw as i32) < (max_w as i32) {
                            pad_x + ((max_w as i32 - iw as i32) / 2)
                        } else {
                            pad_x
                        };
                        if palette.mode == theme::ThemeMode::Dark && y + ih as i32 > viewport_top {
                            self.fill_rounded_rect(
                                DirtyRect {
                                    x: (cx - 8).max(0) as u32,
                                    y: (y - 8).max(viewport_top) as u32,
                                    w: (iw + 16).min(self.width),
                                    h: ih + 16,
                                },
                                theme::RADIUS_MD,
                                palette.media_paper,
                            );
                        }
                        self.blit_rgba_clipped(cx, y, iw, ih, &rgba, viewport_top, viewport_bottom);
                        y += ih as i32 + media_gap;
                    }
                }
                ultrax_render::LayoutBlock::ImageOcclusionStack { base_src, mask_svg_src } => {
                    let base_svg_h = if tiny {
                        (viewport_h as f32).clamp(80.0, 180.0)
                    } else if compact {
                        (viewport_h as f32).clamp(140.0, 260.0)
                    } else {
                        340.0
                    };
                    let target_w = ((max_w * clamped_zoom).round() as u32).clamp(64, self.width * 2);
                    let target_h = ((base_svg_h * clamped_zoom).round() as u32).clamp(48, self.height * 2);
                    let mut stack_h = 0i32;
                    let base_path = media_dir.join(base_src);
                    if let Ok((iw, ih, rgba)) = ultrax_media::decode_file_bounded_rgba(&base_path, target_w, target_h) {
                        self.blit_rgba_clipped(pad_x, y, iw, ih, &rgba, viewport_top, viewport_bottom);
                        stack_h = ih as i32;
                        if let Ok(svg) = std::fs::read_to_string(media_dir.join(mask_svg_src)) {
                            if let Ok((mw, mh, mrgba)) = ultrax_render::rasterize_svg_bounded(&svg, iw, ih) {
                                self.blit_rgba_clipped(pad_x, y, mw, mh, &mrgba, viewport_top, viewport_bottom);
                            }
                        }
                    }
                    y += stack_h.max(24) + media_gap;
                }
                ultrax_render::LayoutBlock::Canvas { ops } => {
                    let cw = ((420.0 * clamped_zoom).round() as u32)
                        .min(self.width.saturating_sub(if tiny || compact { (margin_x * 2) as u32 } else { 40 }));
                    let base_ch = if tiny { 120.0 } else if compact { 160.0 } else { 220.0 };
                    let ch = ((base_ch * clamped_zoom).round() as u32).min(360);
                    let rect_top = y.max(viewport_top);
                    let rect_bot = (y + ch as i32).min(viewport_bottom);
                    if rect_bot > rect_top {
                        self.fill_rounded_rect(
                            DirtyRect {
                                x: pad_x.max(0) as u32,
                                y: rect_top as u32,
                                w: cw,
                                h: (rect_bot - rect_top) as u32,
                            },
                            theme::RADIUS_SM,
                            palette.media_paper,
                        );
                        self.draw_canvas_ops(pad_x, y, ops, tt);
                    }
                    y += ch as i32 + canvas_gap;
                }
                ultrax_render::LayoutBlock::AudioControl { filename } => {
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x,
                        y,
                        max_w,
                        meta_m.px,
                        meta_m.line_h,
                        600,
                        false,
                        TextAlign::Left,
                        &format!("Audio: {filename}"),
                        palette.accent_solid,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += dh + meta_gap;
                }
                ultrax_render::LayoutBlock::UnsupportedNotice { feature, detail } => {
                    let (_, dh) = tt.draw_text_styled(
                        self,
                        pad_x,
                        y,
                        max_w,
                        meta_m.px,
                        meta_m.line_h,
                        400,
                        true,
                        TextAlign::Left,
                        &format!("[Unsupported {feature}: {detail}]"),
                        palette.status_warn,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += dh + meta_gap;
                }
            }
        }
        let requested_scroll = scroll_y.max(0);
        if doc.blocks.is_empty() {
            return 0;
        }
        if y < viewport_bottom {
            let content_bottom_at_zero = (y as i64) + (scroll_y as i64);
            let max_scroll = (content_bottom_at_zero - (viewport_bottom as i64))
                .clamp(0, i32::MAX as i64) as i32;
            requested_scroll.min(max_scroll)
        } else {
            requested_scroll
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_layout_document(
        &mut self,
        doc: &ultrax_render::LayoutDocument,
        media_dir: &Path,
        media_cache: &mut BoundedByteCache<(u32, u32, Vec<u8>)>,
        scroll_y: i32,
        pan_x: i32,
        zoom: f32,
        tt: &mut TrueTypeRenderer,
        viewport_top: i32,
        viewport_bottom: i32,
    ) {
        let mut y: i32 = viewport_top + 12 - scroll_y;
        let pad_x = 28 - pan_x;
        let max_w = (self.width as f32 - 56.0).max(200.0);
        let clamped_zoom = zoom.clamp(0.75, 2.5);

        for block in &doc.blocks {
            if y >= viewport_bottom {
                break;
            }
            match block {
                ultrax_render::LayoutBlock::HorizontalRule => {
                    if y >= viewport_top && y < viewport_bottom {
                        self.fill_rect(
                            DirtyRect {
                                x: 28,
                                y: y as u32,
                                w: self.width.saturating_sub(56),
                                h: 2,
                            },
                            [56, 70, 90, 255],
                        );
                    }
                    y += 14;
                }
                ultrax_render::LayoutBlock::Heading { level, text, style } => {
                    let base = match level {
                        1 => 26.0,
                        2 => 22.0,
                        _ => 19.0,
                    };
                    let sz = style.font_size.unwrap_or(base) * clamped_zoom;
                    let col = style.color.unwrap_or([135, 210, 255, 255]);
                    let h = tt.draw_text_clipped(self, pad_x, y, max_w, sz, text, col, viewport_top, viewport_bottom);
                    y += h + 10;
                }
                ultrax_render::LayoutBlock::Paragraph { text, style } => {
                    let sz = style.font_size.unwrap_or(18.0) * clamped_zoom;
                    let col = style.color.unwrap_or([238, 243, 248, 255]);
                    let h = tt.draw_text_clipped(self, pad_x, y, max_w, sz, text, col, viewport_top, viewport_bottom);
                    y += h + 10;
                }
                ultrax_render::LayoutBlock::ListItem { text, style } => {
                    let sz = style.font_size.unwrap_or(18.0) * clamped_zoom;
                    let col = style.color.unwrap_or([225, 232, 240, 255]);
                    let h = tt.draw_text_clipped(
                        self,
                        pad_x + 16,
                        y,
                        (max_w - 16.0).max(120.0),
                        sz,
                        &format!("• {text}"),
                        col,
                        viewport_top,
                        viewport_bottom,
                    );
                    y += h + 8;
                }
                ultrax_render::LayoutBlock::Table { rows } => {
                    let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                    let table_w = self.width.saturating_sub(56);
                    let col_w = (table_w as i32 / col_count as i32).max(80);
                    for row in rows {
                        if y + 36 > viewport_top && y < viewport_bottom {
                            let is_hdr = row.first().map(|(_, h)| *h).unwrap_or(false);
                            let rbg = if is_hdr { [40, 52, 70, 255] } else { [26, 32, 42, 255] };
                            if y >= viewport_top {
                                self.fill_rect(
                                    DirtyRect {
                                        x: 28,
                                        y: y as u32,
                                        w: table_w,
                                        h: 36,
                                    },
                                    rbg,
                                );
                            }
                            for (ci, (cell, _)) in row.iter().enumerate() {
                                let _ = tt.draw_text_clipped(
                                    self,
                                    pad_x + 6 + (ci as i32) * col_w,
                                    y + 8,
                                    (col_w - 10) as f32,
                                    16.0,
                                    cell,
                                    [235, 240, 245, 255],
                                    viewport_top,
                                    viewport_bottom,
                                );
                            }
                        }
                        y += 40;
                    }
                    y += 8;
                }
                ultrax_render::LayoutBlock::Image { src } => {
                    let mw = ((self.width.saturating_sub(64) as f32) * clamped_zoom.min(1.5)) as u32;
                    let mh = ((360.0 * clamped_zoom.min(1.5)) as u32).min(self.height);
                    let cache_key = format!("img:{src}@{mw}x{mh}");
                    if media_cache.get(&cache_key).is_none() {
                        let p = media_dir.join(src);
                        let decoded = if src.to_ascii_lowercase().ends_with(".svg") {
                            std::fs::read_to_string(&p)
                                .map_err(|e| e.to_string())
                                .and_then(|s| ultrax_render::rasterize_svg_bounded(&s, mw, mh))
                        } else {
                            ultrax_media::decode_file_bounded_rgba(&p, mw, mh)
                        };
                        if let Ok((iw, ih, rgba)) = decoded {
                            let sz = rgba.len();
                            media_cache.insert(cache_key.clone(), sz, (iw, ih, rgba));
                        }
                    }
                    if let Some((iw, ih, rgba)) = media_cache.get(&cache_key) {
                        self.blit_rgba_clipped(pad_x, y, *iw, *ih, rgba, viewport_top, viewport_bottom);
                        y += *ih as i32 + 12;
                    } else {
                        let h = tt.draw_text_clipped(
                            self,
                            pad_x,
                            y,
                            max_w,
                            16.0,
                            &format!("[Missing local image: {src}]"),
                            [255, 180, 110, 255],
                            viewport_top,
                            viewport_bottom,
                        );
                        y += h + 8;
                    }
                }
                ultrax_render::LayoutBlock::ImageOcclusionStack {
                    base_src,
                    mask_svg_src,
                } => {
                    let mw = ((self.width.saturating_sub(64) as f32) * clamped_zoom.min(1.5)) as u32;
                    let mh = ((420.0 * clamped_zoom.min(1.5)) as u32).min(self.height);
                    let base_key = format!("img:{base_src}@{mw}x{mh}");
                    if media_cache.get(&base_key).is_none() {
                        if let Ok((iw, ih, rgba)) =
                            ultrax_media::decode_file_bounded_rgba(&media_dir.join(base_src), mw, mh)
                        {
                            let sz = rgba.len();
                            media_cache.insert(base_key.clone(), sz, (iw, ih, rgba));
                        }
                    }
                    let (bw, bh) = if let Some((iw, ih, rgba)) = media_cache.get(&base_key) {
                        self.blit_rgba_clipped(pad_x, y, *iw, *ih, rgba, viewport_top, viewport_bottom);
                        (*iw, *ih)
                    } else {
                        (mw.min(480), mh.min(240))
                    };
                    let mask_key = format!("svg:{mask_svg_src}@{bw}x{bh}");
                    if media_cache.get(&mask_key).is_none() {
                        if let Ok(svg_xml) = std::fs::read_to_string(media_dir.join(mask_svg_src)) {
                            if let Ok((sw, sh, rgba)) = ultrax_render::rasterize_svg_bounded(&svg_xml, bw, bh) {
                                let sz = rgba.len();
                                media_cache.insert(mask_key.clone(), sz, (sw, sh, rgba));
                            }
                        }
                    }
                    if let Some((sw, sh, rgba)) = media_cache.get(&mask_key) {
                        self.blit_rgba_clipped(pad_x, y, *sw, *sh, rgba, viewport_top, viewport_bottom);
                    }
                    y += bh as i32 + 14;
                }
                ultrax_render::LayoutBlock::Svg { raw_xml } => {
                    let mw = ((480.0 * clamped_zoom) as u32).min(self.width.saturating_sub(56));
                    let mh = ((240.0 * clamped_zoom) as u32).min(420);
                    let svg_key = format!("inline_svg:{}:@{mw}x{mh}", raw_xml.len());
                    if media_cache.get(&svg_key).is_none() {
                        if let Ok((sw, sh, rgba)) = ultrax_render::rasterize_svg_bounded(raw_xml, mw, mh) {
                            let sz = rgba.len();
                            media_cache.insert(svg_key.clone(), sz, (sw, sh, rgba));
                        }
                    }
                    if let Some((sw, sh, rgba)) = media_cache.get(&svg_key) {
                        self.blit_rgba_clipped(pad_x, y, *sw, *sh, rgba, viewport_top, viewport_bottom);
                        y += *sh as i32 + 14;
                    }
                }
                ultrax_render::LayoutBlock::Canvas { ops } => {
                    if y + 170 > viewport_top && y < viewport_bottom {
                        self.draw_canvas_ops(pad_x, y, ops, tt);
                    }
                    y += 176;
                }
                ultrax_render::LayoutBlock::CollapsibleHint {
                    summary,
                    body,
                    expanded,
                } => {
                    let label = if *expanded && !body.is_empty() {
                        format!("▼ {summary}: {body}")
                    } else if *expanded {
                        format!("▼ {summary}")
                    } else {
                        format!("▶ {summary} (press H to expand)")
                    };
                    if y >= viewport_top && y < viewport_bottom {
                        self.fill_rect(
                            DirtyRect {
                                x: 28,
                                y: y as u32,
                                w: self.width.saturating_sub(56),
                                h: 36,
                            },
                            [34, 44, 58, 255],
                        );
                    }
                    let h = tt.draw_text_clipped(
                        self,
                        pad_x + 8,
                        y + 8,
                        (max_w - 16.0).max(120.0),
                        16.0,
                        &label,
                        [175, 220, 255, 255],
                        viewport_top,
                        viewport_bottom,
                    );
                    y += h.max(36) + 10;
                }
                ultrax_render::LayoutBlock::AudioControl { filename } => {
                    if y >= viewport_top && y < viewport_bottom {
                        self.fill_rect(
                            DirtyRect {
                                x: 28,
                                y: y as u32,
                                w: 440u32.min(self.width.saturating_sub(56)),
                                h: 34,
                            },
                            [36, 48, 42, 255],
                        );
                    }
                    let _ = tt.draw_text_clipped(
                        self,
                        pad_x + 10,
                        y + 8,
                        420.0,
                        16.0,
                        &format!("▶ Audio: {filename}"),
                        [150, 235, 180, 255],
                        viewport_top,
                        viewport_bottom,
                    );
                    y += 42;
                }
                ultrax_render::LayoutBlock::UnsupportedNotice { feature, detail } => {
                    if y >= viewport_top && y < viewport_bottom {
                        self.fill_rect(
                            DirtyRect {
                                x: 28,
                                y: y as u32,
                                w: self.width.saturating_sub(56),
                                h: 42,
                            },
                            [78, 42, 34, 255],
                        );
                    }
                    let h = tt.draw_text_clipped(
                        self,
                        pad_x + 10,
                        y + 10,
                        (max_w - 20.0).max(120.0),
                        15.0,
                        &format!("[UNSUPPORTED: {feature}] {detail}"),
                        [255, 200, 135, 255],
                        viewport_top,
                        viewport_bottom,
                    );
                    y += h.max(42) + 10;
                }
            }
        }
    }
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::new()
    }
}

const DEFAULT_CJK_FONT_PATH: &str = "/data/fonts/DroidSansFallbackFull.ttf";
const MAX_CJK_FONT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CjkFallbackState {
    Unloaded,
    Loaded,
    Unavailable,
}

fn text_needs_cjk_fallback(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|ch| {
            matches!(
                ch as u32,
                0x1100..=0x11FF
                    | 0x2E80..=0x33FF
                    | 0x3400..=0x4DBF
                    | 0x4E00..=0x9FFF
                    | 0xAC00..=0xD7AF
                    | 0xF900..=0xFAFF
                    | 0xFE30..=0xFE4F
                    | 0xFF00..=0xFFEF
                    | 0x20000..=0x323AF
            )
        })
}

fn cjk_fallback_font_path() -> std::path::PathBuf {
    std::env::var_os("ULTRAX_CJK_FONT_PATH")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(DEFAULT_CJK_FONT_PATH))
}

fn read_bounded_regular_font_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    use std::io::Read;

    let lmeta = std::fs::symlink_metadata(path).ok()?;
    if lmeta.file_type().is_symlink()
        || !lmeta.file_type().is_file()
        || lmeta.len() == 0
        || lmeta.len() > max_bytes as u64
    {
        return None;
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }

    let mut file = opts.open(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !fmeta.file_type().is_file()
        || fmeta.len() == 0
        || fmeta.len() > max_bytes as u64
        || fmeta.len() != lmeta.len()
    {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return None;
        }
    }

    let mut bytes = vec![0u8; fmeta.len() as usize];
    file.read_exact(&mut bytes).ok()?;
    let mut extra = [0u8; 1];
    match file.read_exact(&mut extra) {
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Some(bytes),
        _ => None,
    }
}

/// Real anti-aliased TrueType Unicode text rasterizer powered by `cosmic-text` (falls back cleanly if TTF absent).
pub struct TrueTypeRenderer {
    font_system: cosmic_text::FontSystem,
    swash_cache: cosmic_text::SwashCache,
    has_font: bool,
    cjk_fallback: CjkFallbackState,
    loaded_path: Option<String>,
    render_ops_since_clear: usize,
    swash_clear_threshold: usize,
    swash_est_bytes: usize,
    max_swash_bytes: usize,
}

impl TrueTypeRenderer {
    pub fn load_default() -> Self {
        let mut font_system = cosmic_text::FontSystem::new();
        let has_font: bool;
        let loaded_path: Option<String>;
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(env_p) = std::env::var("ULTRAX_FONT_PATH") {
            if !env_p.is_empty() {
                candidates.push(env_p);
            }
        }
        // Load unmodified Atkinson Hyperlegible Next v2.001 (Regular, Italic, SemiBold, Bold)
        // embedded directly so standalone ARM64/VM binaries always have crisp typography.
        font_system.db_mut().load_font_data(
            include_bytes!("../../../assets/fonts/atkinson-hyperlegible-next/AtkinsonHyperlegibleNext-Regular.ttf").to_vec()
        );
        font_system.db_mut().load_font_data(
            include_bytes!("../../../assets/fonts/atkinson-hyperlegible-next/AtkinsonHyperlegibleNext-RegularItalic.ttf").to_vec()
        );
        font_system.db_mut().load_font_data(
            include_bytes!("../../../assets/fonts/atkinson-hyperlegible-next/AtkinsonHyperlegibleNext-SemiBold.ttf").to_vec()
        );
        font_system.db_mut().load_font_data(
            include_bytes!("../../../assets/fonts/atkinson-hyperlegible-next/AtkinsonHyperlegibleNext-Bold.ttf").to_vec()
        );
        has_font = true;
        loaded_path = Some("embedded:AtkinsonHyperlegibleNext".to_string());

        // Also load DejaVuSans (or ULTRAX_FONT_PATH) into the same FontSystem DB for Greek/medical/RTL fallback.
        for c in [
            "./assets/fonts/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        ] {
            candidates.push(c.to_string());
        }
        for candidate in candidates {
            if Path::new(&candidate).exists()
                && font_system.db_mut().load_font_file(&candidate).is_ok()
            {
                break;
            }
        }
        Self {
            font_system,
            swash_cache: cosmic_text::SwashCache::new(),
            has_font,
            cjk_fallback: CjkFallbackState::Unloaded,
            loaded_path,
            render_ops_since_clear: 0,
            swash_clear_threshold: 512,
            swash_est_bytes: 0,
            max_swash_bytes: 4 * 1024 * 1024,
        }
    }

    fn try_load_cjk_fallback_from_path(&mut self, path: &Path, max_bytes: usize) -> bool {
        if self.cjk_fallback != CjkFallbackState::Unloaded {
            return self.cjk_fallback == CjkFallbackState::Loaded;
        }
        self.cjk_fallback = CjkFallbackState::Unavailable;
        let Some(bytes) = read_bounded_regular_font_file(path, max_bytes) else {
            return false;
        };
        let before = self.font_system.db().faces().count();
        self.font_system.db_mut().load_font_data(bytes);
        if self.font_system.db().faces().count() > before {
            self.cjk_fallback = CjkFallbackState::Loaded;
            true
        } else {
            false
        }
    }

    fn ensure_cjk_fallback_for_text(&mut self, text: &str) {
        if self.cjk_fallback == CjkFallbackState::Unloaded && text_needs_cjk_fallback(text) {
            let path = cjk_fallback_font_path();
            self.try_load_cjk_fallback_from_path(&path, MAX_CJK_FONT_BYTES);
        }
    }

    pub fn loaded_font_path(&self) -> Option<&str> {
        self.loaded_path.as_deref()
    }

    pub fn maybe_evict_swash_cache(&mut self, est_new_bytes: usize) {
        self.render_ops_since_clear += 1;
        self.swash_est_bytes = self.swash_est_bytes.saturating_add(est_new_bytes);
        if self.render_ops_since_clear >= self.swash_clear_threshold
            || self.swash_est_bytes >= self.max_swash_bytes
        {
            self.swash_cache = cosmic_text::SwashCache::new();
            self.render_ops_since_clear = 0;
            self.swash_est_bytes = 0;
        }
    }

    pub fn estimated_swash_bytes(&self) -> usize {
        self.swash_est_bytes
    }

    /// Draws text into `fb` and returns the actual measured rendered height in pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_into(
        &mut self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        max_w: f32,
        font_size: f32,
        text: &str,
        rgba: [u8; 4],
    ) -> i32 {
        let h = fb.height() as i32;
        self.draw_text_clipped(fb, x, y, max_w, font_size, text, rgba, 0, h)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_clipped(
        &mut self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        max_w: f32,
        font_size: f32,
        text: &str,
        rgba: [u8; 4],
        clip_top: i32,
        clip_bottom: i32,
    ) -> i32 {
        self.maybe_evict_swash_cache(text.len().saturating_mul((font_size as usize).max(12) * 8));
        if !self.has_font {
            return fb.draw_text(x, y, (font_size / 8.0).round().max(1.0) as u32, text, rgba);
        }
        self.ensure_cjk_fallback_for_text(text);
        use cosmic_text::{Attrs, Buffer, Color, Family, Metrics, Shaping};
        let line_h = (font_size * 1.32).round();
        let metrics = Metrics::new(font_size, line_h);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(&mut self.font_system, Some(max_w), None);
        let attrs = Attrs::new().family(Family::Name("Atkinson Hyperlegible Next"));
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let run_count = buffer.layout_runs().count().max(1);
        let measured_h = (run_count as f32 * line_h).ceil() as i32;

        let top = clip_top.max(0);
        let bottom = clip_bottom.min(fb.height as i32);
        let fb_w = fb.width as i32;
        let color = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        buffer.draw(&mut self.font_system, &mut self.swash_cache, color, |gx, gy, _w, _h, c| {
            let px = x + gx;
            let py = y + gy;
            let a = c.a() as u32;
            if a == 0 || px < 0 || py < top || px >= fb_w || py >= bottom {
                return;
            }
            let off = ((py as usize) * (fb.width as usize) + (px as usize)) * 4;
            let inv = 255 - a;
            fb.pixels[off] = ((c.r() as u32 * a + fb.pixels[off] as u32 * inv) / 255) as u8;
            fb.pixels[off + 1] = ((c.g() as u32 * a + fb.pixels[off + 1] as u32 * inv) / 255) as u8;
            fb.pixels[off + 2] = ((c.b() as u32 * a + fb.pixels[off + 2] as u32 * inv) / 255) as u8;
            fb.pixels[off + 3] = 255;
        });
        fb.mark_dirty(DirtyRect {
            x: x.max(0) as u32,
            y: y.max(top) as u32,
            w: (max_w as u32).min(fb.width),
            h: (measured_h.max(1) as u32).min(fb.height),
        });
        measured_h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TrueTypeRenderer {
    /// Styled Atkinson Hyperlegible Next + DejaVu fallback text renderer returning `(measured_w, measured_h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_styled(
        &mut self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        max_w: f32,
        font_size: f32,
        line_h: f32,
        weight: u16,
        italic: bool,
        align: TextAlign,
        text: &str,
        rgba: [u8; 4],
        clip_top: i32,
        clip_bottom: i32,
    ) -> (i32, i32) {
        self.maybe_evict_swash_cache(text.len().saturating_mul((font_size as usize).max(12) * 8));
        if !self.has_font {
            let h = fb.draw_text(x, y, (font_size / 8.0).round().max(1.0) as u32, text, rgba);
            return (max_w as i32, h);
        }
        self.ensure_cjk_fallback_for_text(text);
        use cosmic_text::{Align, Attrs, Buffer, Color, Family, Metrics, Shaping, Style, Weight};
        let metrics = Metrics::new(font_size, line_h.max(font_size * 1.1));
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(&mut self.font_system, Some(max_w.max(16.0)), None);
        let attrs = Attrs::new()
            .family(Family::Name("Atkinson Hyperlegible Next"))
            .weight(Weight(weight))
            .style(if italic { Style::Italic } else { Style::Normal });
        let ct_align = match align {
            TextAlign::Left => Some(Align::Left),
            TextAlign::Center => Some(Align::Center),
            TextAlign::Right => Some(Align::Right),
        };
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        for line in buffer.lines.iter_mut() {
            line.set_align(ct_align);
        }
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut max_line_w = 0.0f32;
        let mut run_count = 0usize;
        for run in buffer.layout_runs() {
            run_count += 1;
            if run.line_w > max_line_w {
                max_line_w = run.line_w;
            }
        }
        let measured_h = (run_count.max(1) as f32 * line_h.max(font_size * 1.1)).ceil() as i32;
        let top = clip_top.max(0);
        let bottom = clip_bottom.min(fb.height as i32);
        let fb_w = fb.width as i32;
        let color = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        buffer.draw(&mut self.font_system, &mut self.swash_cache, color, |gx, gy, w, h, c| {
            if w == 0 || h == 0 || c.a() == 0 {
                return;
            }
            let px = x + gx;
            let py = y + gy;
            if px < 0 || py < top || px >= fb_w || py >= bottom {
                return;
            }
            let off = (py as usize * fb.width as usize + px as usize) * 4;
            let a = c.a() as u32;
            let inv = 255 - a;
            fb.pixels[off] = ((c.r() as u32 * a + fb.pixels[off] as u32 * inv) / 255) as u8;
            fb.pixels[off + 1] = ((c.g() as u32 * a + fb.pixels[off + 1] as u32 * inv) / 255) as u8;
            fb.pixels[off + 2] = ((c.b() as u32 * a + fb.pixels[off + 2] as u32 * inv) / 255) as u8;
            fb.pixels[off + 3] = 255;
        });
        fb.mark_dirty(DirtyRect {
            x: x.max(0) as u32,
            y: y.max(top) as u32,
            w: (max_w as u32).min(fb.width),
            h: (measured_h.max(1) as u32).min(fb.height),
        });
        (max_line_w.ceil() as i32, measured_h)
    }

    /// Measures single-line width in pixels using Atkinson Hyperlegible Next.
    pub fn measure_text_width(&mut self, font_size: f32, weight: u16, text: &str) -> f32 {
        if !self.has_font || text.is_empty() {
            return (text.chars().count() as f32) * font_size * 0.55;
        }
        self.ensure_cjk_fallback_for_text(text);
        use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Weight};
        let line_h = (font_size * 1.2).max(font_size + 2.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_h));
        buffer.set_size(&mut self.font_system, Some(4096.0), None);
        let attrs = Attrs::new()
            .family(Family::Name("Atkinson Hyperlegible Next"))
            .weight(Weight(weight));
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);
        buffer.layout_runs().next().map(|r| r.line_w).unwrap_or(0.0)
    }

    /// Truncates `text` to fit within `max_w` pixels on a single line, appending `…` if needed.
    pub fn ellipsize_to_width(&mut self, max_w: f32, font_size: f32, weight: u16, text: &str) -> String {
        let clean = text.replace('\n', " ").replace('\r', "");
        if max_w <= 12.0 || clean.is_empty() {
            return String::new();
        }
        if self.measure_text_width(font_size, weight, &clean) <= max_w {
            return clean;
        }
        let chars: Vec<char> = clean.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let mut cand: String = chars[..mid].iter().collect();
            cand.push('…');
            if self.measure_text_width(font_size, weight, &cand) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut out: String = chars[..lo].iter().collect();
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
        out
    }

    /// Draws a guaranteed single-line ellipsized string with strict vertical clipping.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_single_line(
        &mut self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        max_w: f32,
        font_size: f32,
        line_h: f32,
        weight: u16,
        align: TextAlign,
        text: &str,
        rgba: [u8; 4],
        clip_top: i32,
        clip_bottom: i32,
    ) -> (i32, i32) {
        let fitted = self.ellipsize_to_width(max_w, font_size, weight, text);
        self.draw_text_styled(
            fb, x, y, max_w, font_size, line_h, weight, false, align, &fitted, rgba, clip_top, clip_bottom,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_supports_dynamic_size_alpha_blend_and_png_export() {
        let mut fb = Framebuffer::with_size(800, 600);
        assert_eq!((fb.width(), fb.height()), (800, 600));
        assert_eq!(fb.byte_len(), 800 * 600 * 4);
        fb.fill_rect(DirtyRect::full(800, 600), [0, 0, 200, 255]);
        // 50% alpha red over blue should blend to purple (r~100, b~100), not overwrite
        let semi_red = vec![200u8, 0, 0, 128].repeat(4);
        fb.blit_rgba(10, 10, 2, 2, &semi_red);
        let off = (10 * 800 + 10) * 4;
        assert!(fb.pixels()[off] > 80 && fb.pixels()[off + 2] > 80);

        let mut tt = TrueTypeRenderer::load_default();
        let h = tt.draw_text_into(&mut fb, 24, 24, 720.0, 22.0, "ANATOMY", [230, 240, 250, 255]);
        assert!(h >= 20);
        let png = fb.export_png().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }
}

#[cfg(test)]
mod glyph_verification_tests {
    use super::*;

    #[test]
    fn verifies_actual_rendered_glyph_pixels_for_latin_medical_and_rtl() {
        let bg = [18, 22, 28, 255];
        let mut fb = Framebuffer::new();
        let mut tt = TrueTypeRenderer::load_default();
        fb.fill_rect(DirtyRect::full_screen(), bg);

        let _ = tt.draw_text_into(&mut fb, 20, 20, 960.0, 24.0, "α β μ ± ≥ ≤ ° → Δ H₂O Ca²⁺", [240, 245, 250, 255]);
        let med_px = fb.count_non_bg_pixels(DirtyRect { x: 20, y: 20, w: 900, h: 48 }, bg);
        assert!(med_px > 50, "medical symbols rendered too few pixels: {med_px}");

        let _ = tt.draw_text_into(&mut fb, 20, 100, 960.0, 24.0, "الطب القلبي", [240, 245, 250, 255]);
        let rtl_px = fb.count_non_bg_pixels(DirtyRect { x: 20, y: 100, w: 900, h: 48 }, bg);
        assert!(rtl_px > 50, "Arabic RTL rendered too few pixels: {rtl_px}");
    }

    #[test]
    fn cjk_fallback_is_lazy_for_latin_and_bounded_safe_without_retries() {
        assert!(!text_needs_cjk_fallback("Latin 123 α β ± الطب"));
        assert!(text_needs_cjk_fallback("中文"));
        assert!(text_needs_cjk_fallback("Hello 日本語"));

        let mut fb = Framebuffer::with_size(240, 80);
        let mut tt = TrueTypeRenderer::load_default();
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Unloaded);
        let _ = tt.measure_text_width(20.0, 400, "Latin medical αβ");
        let _ = tt.draw_text_styled(&mut fb, 8, 8, 220.0, 20.0, 24.0, 400, false, TextAlign::Left, "Latin only", [240; 4], 0, 80);
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Unloaded);

        let local_font = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/atkinson-hyperlegible-next/AtkinsonHyperlegibleNext-Regular.ttf");
        assert!(read_bounded_regular_font_file(&local_font, MAX_CJK_FONT_BYTES).is_some());
        assert!(read_bounded_regular_font_file(&local_font, 64).is_none());
        assert!(read_bounded_regular_font_file(Path::new(env!("CARGO_MANIFEST_DIR")), MAX_CJK_FONT_BYTES).is_none());

        let pid = std::process::id();
        #[cfg(unix)]
        {
            let link = std::env::temp_dir().join(format!("ultrax_cjk_link_{pid}.ttf"));
            let _ = std::fs::remove_file(&link);
            if std::os::unix::fs::symlink(&local_font, &link).is_ok() {
                let res = read_bounded_regular_font_file(&link, MAX_CJK_FONT_BYTES);
                let _ = std::fs::remove_file(&link);
                assert!(res.is_none(), "symlinks must be rejected");
            }
        }

        let bad = std::env::temp_dir().join(format!("ultrax_cjk_bad_{pid}.ttf"));
        let _ = std::fs::write(&bad, b"not-a-font");
        let loaded_bad = tt.try_load_cjk_fallback_from_path(&bad, MAX_CJK_FONT_BYTES);
        let _ = std::fs::remove_file(&bad);
        assert!(!loaded_bad);
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Unavailable);
        // Must not retry once marked unavailable even if given a valid font path.
        assert!(!tt.try_load_cjk_fallback_from_path(&local_font, MAX_CJK_FONT_BYTES));

        let mut tt2 = TrueTypeRenderer::load_default();
        let before = tt2.font_system.db().faces().count();
        assert!(tt2.try_load_cjk_fallback_from_path(&local_font, MAX_CJK_FONT_BYTES));
        assert_eq!(tt2.cjk_fallback, CjkFallbackState::Loaded);
        assert!(tt2.font_system.db().faces().count() > before);
    }

    #[test]
    fn opt_in_cjk_fallback_env_renders_distinct_glyphs_for_zhong_wen() {
        if std::env::var_os("ULTRAX_CJK_FONT_PATH").filter(|v| !v.is_empty()).is_none() {
            return;
        }
        let bg = [18, 22, 28, 255];
        let fg = [240, 245, 250, 255];
        let mut tt = TrueTypeRenderer::load_default();
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Unloaded);
        let _ = tt.measure_text_width(24.0, 400, "Latin");
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Unloaded);
        assert!(tt.measure_text_width(24.0, 400, "中文") > 0.0);
        assert_eq!(tt.cjk_fallback, CjkFallbackState::Loaded);

        let mut fb_a = Framebuffer::with_size(96, 64);
        let mut fb_b = Framebuffer::with_size(96, 64);
        fb_a.fill_rect(DirtyRect::full(96, 64), bg);
        fb_b.fill_rect(DirtyRect::full(96, 64), bg);
        let _ = tt.draw_text_styled(&mut fb_a, 12, 12, 72.0, 28.0, 34.0, 400, false, TextAlign::Left, "中", fg, 0, 64);
        let _ = tt.draw_text_styled(&mut fb_b, 12, 12, 72.0, 28.0, 34.0, 400, false, TextAlign::Left, "文", fg, 0, 64);
        assert!(fb_a.count_non_bg_pixels(DirtyRect::full(96, 64), bg) > 20);
        assert!(fb_b.count_non_bg_pixels(DirtyRect::full(96, 64), bg) > 20);
        assert_ne!(fb_a.pixels(), fb_b.pixels(), "fallback must supply distinct glyphs for 中文");
    }
}

#[cfg(test)]
mod design_system_tests {
    use super::*;

    #[test]
    fn all_42_svg_icons_rasterize_cleanly_in_bounded_cache() {
        let mut cache = icons::IconCache::new();
        let pal = theme::ThemePalette::light();
        for name in icons::ALL_ICON_NAMES {
            let tint = if *name == "mark" { None } else { Some(pal.text_primary) };
            let (w, h, rgba) = cache.get_or_rasterize(name, 24, tint).unwrap_or_else(|| panic!("icon {name} failed"));
            assert!(w > 0 && h > 0 && rgba.len() == (w * h * 4) as usize);
        }
        assert!(cache.used_bytes() < 512 * 1024);
    }

    #[test]
    fn sdf_rounded_rect_and_inset_focus_rim_render_cleanly() {
        let pal = theme::ThemePalette::light();
        let mut fb = Framebuffer::with_size(200, 120);
        fb.fill_rect(DirtyRect::full(200, 120), pal.bg_canvas);
        fb.fill_rounded_rect(DirtyRect { x: 20, y: 20, w: 160, h: 72 }, theme::RADIUS_MD, pal.focus_fill);
        fb.stroke_rounded_rect_inset(DirtyRect { x: 20, y: 20, w: 160, h: 72 }, theme::RADIUS_MD, theme::FOCUS_STROKE_PX, pal.focus_ring);
        let non_bg = fb.count_non_bg_pixels(DirtyRect { x: 20, y: 20, w: 160, h: 72 }, pal.bg_canvas);
        assert!(non_bg > 5000);
    }

    #[test]
    fn stroke_rounded_rect_and_circle_leave_interior_untouched() {
        let bg = [20, 24, 22, 255];
        let fg = [162, 213, 184, 255];
        let mut fb = Framebuffer::with_size(120, 120);
        fb.fill_rect(DirtyRect::full(120, 120), bg);
        fb.stroke_rounded_rect_inset(DirtyRect { x: 10, y: 10, w: 100, h: 60 }, 10.0, 2.0, fg);
        // Center pixel (60, 40) MUST remain bg, NOT filled with fg
        let c_off = (40 * 120 + 60) * 4;
        assert_eq!(&fb.pixels()[c_off..c_off + 4], &bg, "rounded rect stroke must not fill interior");
        // Top border pixel (60, 11) MUST be painted
        let b_off = (11 * 120 + 60) * 4;
        assert_ne!(&fb.pixels()[b_off..b_off + 4], &bg, "rounded rect border must be painted");

        fb.fill_rect(DirtyRect::full(120, 120), bg);
        fb.stroke_circle(60.0, 60.0, 30.0, 2.0, fg);
        let cc_off = (60 * 120 + 60) * 4;
        assert_eq!(&fb.pixels()[cc_off..cc_off + 4], &bg, "circle stroke must not fill interior");
    }

    #[test]
    fn render_layout_document_themed_clamps_vertical_overscroll() {
        let pal = theme::ThemePalette::light();
        let mut fb = Framebuffer::with_size(320, 240);
        let mut tt = TrueTypeRenderer::load_default();
        let mut cache: BoundedByteCache<(u32, u32, Vec<u8>)> = BoundedByteCache::new(1024 * 1024);
        let media_dir = Path::new(".");
        let vp_top = 8i32;
        let vp_bot = 168i32;

        let empty_doc = ultrax_render::parse_html_document("", "", false);
        assert_eq!(
            fb.render_layout_document_themed(
                &empty_doc,
                media_dir,
                &mut cache,
                500,
                0,
                1.0,
                &mut tt,
                vp_top,
                vp_bot,
                &pal,
                theme::TextScale::Default,
            ),
            0
        );

        let short_doc = ultrax_render::parse_html_document("<p>Short card</p>", "", false);
        fb.fill_rect(DirtyRect::full(320, 240), pal.bg_canvas);
        assert_eq!(
            fb.render_layout_document_themed(
                &short_doc,
                media_dir,
                &mut cache,
                0,
                0,
                1.0,
                &mut tt,
                vp_top,
                vp_bot,
                &pal,
                theme::TextScale::Default,
            ),
            0
        );
        assert_eq!(
            fb.render_layout_document_themed(
                &short_doc,
                media_dir,
                &mut cache,
                1008,
                0,
                1.0,
                &mut tt,
                vp_top,
                vp_bot,
                &pal,
                theme::TextScale::Default,
            ),
            0
        );

        let long_html: String = (0..20)
            .map(|i| format!("<p>Paragraph {i}: clinical review detail line</p>"))
            .collect();
        let long_doc = ultrax_render::parse_html_document(&long_html, "", false);
        fb.fill_rect(DirtyRect::full(320, 240), pal.bg_canvas);
        assert_eq!(
            fb.render_layout_document_themed(
                &long_doc,
                media_dir,
                &mut cache,
                72,
                0,
                1.0,
                &mut tt,
                vp_top,
                vp_bot,
                &pal,
                theme::TextScale::Default,
            ),
            72
        );
        let max_scroll = fb.render_layout_document_themed(
            &long_doc,
            media_dir,
            &mut cache,
            5000,
            0,
            1.0,
            &mut tt,
            vp_top,
            vp_bot,
            &pal,
            theme::TextScale::Default,
        );
        assert!(max_scroll > 72 && max_scroll < 5000, "unexpected max_scroll={max_scroll}");
        fb.fill_rect(DirtyRect::full(320, 240), pal.bg_canvas);
        assert_eq!(
            fb.render_layout_document_themed(
                &long_doc,
                media_dir,
                &mut cache,
                max_scroll,
                0,
                1.0,
                &mut tt,
                vp_top,
                vp_bot,
                &pal,
                theme::TextScale::Default,
            ),
            max_scroll
        );
        assert!(
            fb.count_non_bg_pixels(
                DirtyRect { x: 0, y: vp_top as u32, w: 320, h: (vp_bot - vp_top) as u32 },
                pal.bg_canvas
            ) > 0,
            "clamped bottom of long document must still show content"
        );
    }
}

#[cfg(test)]
mod themed_layout_regression_tests {
    use super::*;

    fn basic_answer_doc() -> ultrax_render::LayoutDocument {
        ultrax_render::LayoutDocument {
            blocks: vec![
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Synthetic Question #0".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
                ultrax_render::LayoutBlock::HorizontalRule,
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Synthetic Answer #0".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
            ],
            has_unsupported: false,
        }
    }

    fn front_and_hr_doc() -> ultrax_render::LayoutDocument {
        ultrax_render::LayoutDocument {
            blocks: vec![
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Synthetic Question #0".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
                ultrax_render::LayoutBlock::HorizontalRule,
            ],
            has_unsupported: false,
        }
    }

    fn render_doc(
        w: u32,
        h: u32,
        vp_top: i32,
        vp_bot: i32,
        scroll_y: i32,
        zoom: f32,
        scale: theme::TextScale,
        doc: &ultrax_render::LayoutDocument,
    ) -> Framebuffer {
        let pal = theme::ThemePalette::light();
        let mut fb = Framebuffer::with_size(w, h);
        fb.fill_rect(DirtyRect::full(w, h), pal.bg_canvas);
        let mut tt = TrueTypeRenderer::load_default();
        let mut cache = BoundedByteCache::new(1024 * 1024);
        fb.render_layout_document_themed(
            doc,
            Path::new("."),
            &mut cache,
            scroll_y,
            0,
            zoom,
            &mut tt,
            vp_top,
            vp_bot,
            &pal,
            scale,
        );
        fb
    }

    fn find_hr_row(fb: &Framebuffer, vp_top: i32, vp_bot: i32, color: [u8; 4]) -> Option<u32> {
        let w = fb.width() as usize;
        let min_span = (w * 3) / 4;
        let y0 = vp_top.max(0) as u32;
        let y1 = (vp_bot.min(fb.height() as i32)).max(0) as u32;
        for y in y0..y1 {
            let row = (y as usize) * w * 4;
            let mut hits = 0usize;
            for x in 0..w {
                let off = row + x * 4;
                if fb.pixels()[off..off + 4] == color {
                    hits += 1;
                }
            }
            if hits >= min_span {
                return Some(y);
            }
        }
        None
    }

    fn count_diff_pixels(a: &Framebuffer, b: &Framebuffer, rect: DirtyRect) -> usize {
        assert_eq!((a.width(), a.height()), (b.width(), b.height()));
        let x1 = (rect.x + rect.w).min(a.width());
        let y1 = (rect.y + rect.h).min(a.height());
        let mut diff = 0usize;
        for y in rect.y.min(a.height())..y1 {
            let row = (y as usize) * (a.width() as usize) * 4;
            for x in rect.x.min(a.width())..x1 {
                let off = row + (x as usize) * 4;
                if a.pixels()[off..off + 4] != b.pixels()[off..off + 4] {
                    diff += 1;
                }
            }
        }
        diff
    }

    #[test]
    fn basic_answer_pair_renders_question_hr_and_answer_pixels_across_small_and_portrait_viewports() {
        let pal = theme::ThemePalette::light();
        let full = basic_answer_doc();
        let front_hr = front_and_hr_doc();

        let cases = [
            ("320x240 Large 150px", 320u32, 240u32, 8i32, 158i32, theme::TextScale::Large),
            ("320x240 Large dock", 320, 240, 8, 166, theme::TextScale::Large),
            ("320x240 Default", 320, 240, 8, 158, theme::TextScale::Default),
            ("320x240 Small", 320, 240, 8, 158, theme::TextScale::Small),
            ("480x320 Large", 480, 320, 12, 233, theme::TextScale::Large),
            ("240x320 portrait Large", 240, 320, 8, 250, theme::TextScale::Large),
            ("320x480 portrait Large", 320, 480, 8, 406, theme::TextScale::Large),
            ("240x240 square Large", 240, 240, 8, 158, theme::TextScale::Large),
        ];

        for (label, w, h, vp_top, vp_bot, scale) in cases {
            let fb_full = render_doc(w, h, vp_top, vp_bot, 0, 1.0, scale, &full);
            let fb_front = render_doc(w, h, vp_top, vp_bot, 0, 1.0, scale, &front_hr);

            let hr_y = find_hr_row(&fb_full, vp_top, vp_bot, pal.border_subtle)
                .unwrap_or_else(|| panic!("{label}: horizontal rule not visible in {vp_top}..{vp_bot}"));

            let q_rect = DirtyRect {
                x: 0,
                y: vp_top as u32,
                w,
                h: hr_y.saturating_sub(vp_top as u32),
            };
            let q_px = fb_full.count_non_bg_pixels(q_rect, pal.bg_canvas);
            assert!(q_px > 50, "{label}: question pixels too low above hr_y={hr_y}: {q_px}");

            let a_y = hr_y + 1;
            let a_rect = DirtyRect {
                x: 0,
                y: a_y,
                w,
                h: (vp_bot as u32).saturating_sub(a_y),
            };
            let a_px = fb_full.count_non_bg_pixels(a_rect, pal.bg_canvas);
            let a_diff = count_diff_pixels(&fb_full, &fb_front, a_rect);
            assert!(
                a_px > 50 && a_diff > 50,
                "{label}: answer pixels missing below hr_y={hr_y} in {vp_top}..{vp_bot} (a_px={a_px}, a_diff={a_diff})"
            );

            // Must stay strictly inside vertical viewport and horizontal side gutters
            let above_px = fb_full.count_non_bg_pixels(DirtyRect { x: 0, y: 0, w, h: vp_top as u32 }, pal.bg_canvas);
            let below_px = fb_full.count_non_bg_pixels(
                DirtyRect { x: 0, y: vp_bot as u32, w, h: h.saturating_sub(vp_bot as u32) },
                pal.bg_canvas,
            );
            assert_eq!(above_px, 0, "{label}: painted above viewport_top");
            assert_eq!(below_px, 0, "{label}: painted below viewport_bottom");
            let left_edge = fb_full.count_non_bg_pixels(DirtyRect { x: 0, y: vp_top as u32, w: 4, h: (vp_bot - vp_top) as u32 }, pal.bg_canvas);
            let right_edge = fb_full.count_non_bg_pixels(DirtyRect { x: w - 4, y: vp_top as u32, w: 4, h: (vp_bot - vp_top) as u32 }, pal.bg_canvas);
            assert_eq!(left_edge, 0, "{label}: text overflowed left gutter");
            assert_eq!(right_edge, 0, "{label}: text overflowed right gutter");
        }
    }

    #[test]
    fn text_scale_remains_distinct_on_tiny_and_desktop_1024_is_not_shrunk() {
        let pal = theme::ThemePalette::light();
        let full = basic_answer_doc();
        let front_hr = front_and_hr_doc();

        let fb_s = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Small, &full);
        let fb_d = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Default, &full);
        let fb_l = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Large, &full);

        let hr_s = find_hr_row(&fb_s, 8, 158, pal.border_subtle).expect("small hr");
        let hr_d = find_hr_row(&fb_d, 8, 158, pal.border_subtle).expect("default hr");
        let hr_l = find_hr_row(&fb_l, 8, 158, pal.border_subtle).expect("large hr");
        assert!(hr_s < hr_d && hr_d < hr_l, "expected distinct scale progression: {hr_s} < {hr_d} < {hr_l}");

        let vp = DirtyRect { x: 0, y: 8, w: 320, h: 150 };
        let ink_s = fb_s.count_non_bg_pixels(vp, pal.bg_canvas);
        let ink_d = fb_d.count_non_bg_pixels(vp, pal.bg_canvas);
        let ink_l = fb_l.count_non_bg_pixels(vp, pal.bg_canvas);
        assert!(ink_s < ink_d && ink_d < ink_l, "expected increasing ink per scale: {ink_s} < {ink_d} < {ink_l}");

        // Desktop 1024x768 must retain unshrunk typography (Prompt Large line_h = 57.2 -> dh=58, hr_y=16+20+58+16=110) and 96px margins
        let fb_desk = render_doc(1024, 768, 16, 676, 0, 1.0, theme::TextScale::Large, &full);
        let fb_desk_front = render_doc(1024, 768, 16, 676, 0, 1.0, theme::TextScale::Large, &front_hr);
        let hr_desk = find_hr_row(&fb_desk, 16, 676, pal.border_subtle).expect("desktop hr");
        assert!(hr_desk >= 108, "desktop 1024x768 should not be shrunk (hr_y={hr_desk})");
        let desk_margin_px = fb_desk.count_non_bg_pixels(DirtyRect { x: 0, y: 16, w: 90, h: 660 }, pal.bg_canvas);
        assert_eq!(desk_margin_px, 0, "desktop 96px left margin should be preserved");
        let desk_ans_diff = count_diff_pixels(
            &fb_desk,
            &fb_desk_front,
            DirtyRect { x: 0, y: hr_desk + 1, w: 1024, h: 676 - (hr_desk + 1) },
        );
        assert!(desk_ans_diff > 300, "desktop answer pixels too low: {desk_ans_diff}");
    }

    #[test]
    fn line_wrapping_manual_zoom_scroll_and_all_blocks_work_on_compact_viewports() {
        let pal = theme::ThemePalette::light();

        // 1. Actual multi-line wrapping on narrow portrait 240x320 (not truncated to 1 line, no right overflow)
        let wrapped_doc = ultrax_render::LayoutDocument {
            blocks: vec![
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Alpha beta gamma delta epsilon zeta eta theta iota kappa".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
                ultrax_render::LayoutBlock::HorizontalRule,
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Synthetic Answer #0".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
            ],
            has_unsupported: false,
        };
        let fb_wrap = render_doc(240, 320, 8, 250, 0, 1.0, theme::TextScale::Large, &wrapped_doc);
        let hr_wrap = find_hr_row(&fb_wrap, 8, 250, pal.border_subtle).expect("wrapped doc hr");
        // Single line would put hr at ~8 + 6 + 25 + 7 = 46; multi-line wrap pushes hr well past 65
        assert!(hr_wrap > 65, "expected wrapped multi-line paragraph before hr, got hr_y={hr_wrap}");
        let ans_after_wrap = fb_wrap.count_non_bg_pixels(
            DirtyRect { x: 0, y: hr_wrap + 1, w: 240, h: 250 - (hr_wrap + 1) },
            pal.bg_canvas,
        );
        assert!(ans_after_wrap > 50, "answer missing after wrapped question: {ans_after_wrap}");
        assert_eq!(
            fb_wrap.count_non_bg_pixels(DirtyRect { x: 236, y: 8, w: 4, h: 242 }, pal.bg_canvas),
            0,
            "wrapped paragraph overflowed right edge"
        );

        // 2. Manual zoom enlarges text and advances layout on 320x240
        let basic = basic_answer_doc();
        let fb_z1 = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Default, &basic);
        let fb_z15 = render_doc(320, 240, 8, 158, 0, 1.5, theme::TextScale::Default, &basic);
        let hr_z1 = find_hr_row(&fb_z1, 8, 158, pal.border_subtle).expect("zoom 1.0 hr");
        let hr_z15 = find_hr_row(&fb_z15, 8, 158, pal.border_subtle).expect("zoom 1.5 hr");
        assert!(hr_z15 > hr_z1, "manual zoom should increase rendered height: {hr_z15} <= {hr_z1}");

        // 3. Manual scroll brings offscreen tail content into view on 320x240
        let mut head_blocks = Vec::new();
        for i in 0..6 {
            head_blocks.push(ultrax_render::LayoutBlock::Paragraph {
                text: format!("Line {i}"),
                style: ultrax_render::CssStyle::default(),
            });
        }
        let doc_head = ultrax_render::LayoutDocument { blocks: head_blocks.clone(), has_unsupported: false };
        head_blocks.push(ultrax_render::LayoutBlock::Paragraph {
            text: "Tail Answer".to_string(),
            style: ultrax_render::CssStyle::default(),
        });
        let doc_tail = ultrax_render::LayoutDocument { blocks: head_blocks, has_unsupported: false };
        let vp = DirtyRect { x: 0, y: 8, w: 320, h: 150 };
        let fb_s0_head = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Large, &doc_head);
        let fb_s0_tail = render_doc(320, 240, 8, 158, 0, 1.0, theme::TextScale::Large, &doc_tail);
        assert_eq!(count_diff_pixels(&fb_s0_head, &fb_s0_tail, vp), 0, "tail should start offscreen at scroll_y=0");
        let fb_sc_head = render_doc(320, 240, 8, 158, 130, 1.0, theme::TextScale::Large, &doc_head);
        let fb_sc_tail = render_doc(320, 240, 8, 158, 130, 1.0, theme::TextScale::Large, &doc_tail);
        assert!(
            count_diff_pixels(&fb_sc_head, &fb_sc_tail, vp) > 50,
            "manual scroll should reveal offscreen tail answer"
        );

        // 4. All LayoutBlock variants render cleanly without panic on 320x240
        let all_blocks_doc = ultrax_render::LayoutDocument {
            blocks: vec![
                ultrax_render::LayoutBlock::Heading {
                    level: 1,
                    text: "Heading".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
                ultrax_render::LayoutBlock::Paragraph {
                    text: "Highlighted".to_string(),
                    style: ultrax_render::CssStyle {
                        background_color: Some(pal.cloze_bg),
                        ..ultrax_render::CssStyle::default()
                    },
                },
                ultrax_render::LayoutBlock::HorizontalRule,
                ultrax_render::LayoutBlock::ListItem {
                    text: "Bullet item".to_string(),
                    style: ultrax_render::CssStyle::default(),
                },
                ultrax_render::LayoutBlock::Table {
                    rows: vec![
                        vec![("A".to_string(), true), ("B".to_string(), true), ("C".to_string(), true), ("D".to_string(), true)],
                        vec![("1".to_string(), false), ("2".to_string(), false), ("3".to_string(), false), ("4".to_string(), false)],
                    ],
                },
                ultrax_render::LayoutBlock::CollapsibleHint {
                    summary: "Hint".to_string(),
                    body: "Detail".to_string(),
                    expanded: true,
                },
                ultrax_render::LayoutBlock::AudioControl { filename: "clip.mp3".to_string() },
                ultrax_render::LayoutBlock::UnsupportedNotice {
                    feature: "video".to_string(),
                    detail: "omitted".to_string(),
                },
                ultrax_render::LayoutBlock::Image { src: "nonexistent.png".to_string() },
                ultrax_render::LayoutBlock::Svg {
                    raw_xml: r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#20604e"/></svg>"##.to_string(),
                },
                ultrax_render::LayoutBlock::ImageOcclusionStack {
                    base_src: "nonexistent_base.png".to_string(),
                    mask_svg_src: "nonexistent_mask.svg".to_string(),
                },
                ultrax_render::LayoutBlock::Canvas {
                    ops: vec![ultrax_render::CanvasDrawOp::FillRect {
                        x: 4.0,
                        y: 4.0,
                        w: 24.0,
                        h: 12.0,
                        color: pal.accent_solid,
                    }],
                },
            ],
            has_unsupported: true,
        };
        for scroll in [0, 120, 240] {
            let fb_all = render_doc(320, 240, 8, 158, scroll, 1.0, theme::TextScale::Large, &all_blocks_doc);
            assert!(fb_all.count_non_bg_pixels(vp, pal.bg_canvas) > 40);
        }
    }
}

/// Tracks dirty screen rectangles for partial presentation with automatic full-frame fallback (§06, P1 08).
#[derive(Debug, Default, Clone)]
pub struct DirtyRegionTracker {
    regions: Vec<DirtyRect>,
    full_dirty: bool,
}

impl DirtyRegionTracker {
    pub fn new() -> Self {
        Self {
            regions: Vec::new(),
            full_dirty: true,
        }
    }

    pub fn mark_full(&mut self) {
        self.full_dirty = true;
        self.regions.clear();
    }

    pub fn mark_rect(&mut self, rect: DirtyRect) {
        if self.full_dirty || rect.w == 0 || rect.h == 0 {
            return;
        }
        self.regions.push(rect);
    }

    pub fn is_dirty(&self) -> bool {
        self.full_dirty || !self.regions.is_empty()
    }

    /// Consumes the pending dirty state, returning a single unioned `DirtyRect` or full frame
    /// if the union exceeds 50% of screen area.
    pub fn take_damage(&mut self, fb_w: u32, fb_h: u32) -> Option<DirtyRect> {
        if !self.is_dirty() {
            return None;
        }
        let full = DirtyRect { x: 0, y: 0, w: fb_w, h: fb_h };
        if self.full_dirty || self.regions.is_empty() {
            self.full_dirty = false;
            self.regions.clear();
            return Some(full);
        }
        let mut min_x = fb_w;
        let mut min_y = fb_h;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for r in self.regions.drain(..) {
            min_x = min_x.min(r.x.min(fb_w));
            min_y = min_y.min(r.y.min(fb_h));
            max_x = max_x.max(r.x.saturating_add(r.w).min(fb_w));
            max_y = max_y.max(r.y.saturating_add(r.h).min(fb_h));
        }
        if max_x <= min_x || max_y <= min_y {
            return None;
        }
        let w = max_x - min_x;
        let h = max_y - min_y;
        if (w as u64) * (h as u64) * 2 >= (fb_w as u64) * (fb_h as u64) {
            Some(full)
        } else {
            Some(DirtyRect { x: min_x, y: min_y, w, h })
        }
    }
}
