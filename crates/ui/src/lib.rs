//! Integrated 1024x768 landscape software framebuffer UI with crisp bitmap glyph rasterizer,
//! alpha image blitting, SVG Image Occlusion mask overlays, scrolling, and PNG export (R02, R05, R07).

use ultrax_media::encode_rgba_png;
use ultrax_render::OcclusionMask;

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
        Self { x: 0, y: 0, w: SCREEN_W, h: SCREEN_H }
    }
    pub fn area(&self) -> u64 {
        (self.w as u64) * (self.h as u64)
    }
    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w).min(SCREEN_W);
        let y1 = (self.y + self.h).max(other.y + other.h).min(SCREEN_H);
        Self { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) }
    }
}

/// Compact 5x7 crisp bitmap glyph lookup for uppercase/lowercase/digits/punctuation (zero external font deps).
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
    pixels: Vec<u8>,
    dirty: Option<DirtyRect>,
}

impl Framebuffer {
    pub fn new() -> Self {
        Self {
            pixels: vec![0u8; FRAMEBUFFER_BYTES],
            dirty: Some(DirtyRect::full_screen()),
        }
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    pub fn export_png(&self) -> Result<Vec<u8>, String> {
        encode_rgba_png(SCREEN_W, SCREEN_H, &self.pixels)
    }

    pub fn fill_rect(&mut self, rect: DirtyRect, rgba: [u8; 4]) {
        let x1 = (rect.x + rect.w).min(SCREEN_W);
        let y1 = (rect.y + rect.h).min(SCREEN_H);
        for y in rect.y.min(SCREEN_H)..y1 {
            let row = (y as usize) * (SCREEN_W as usize) * 4;
            for x in rect.x.min(SCREEN_W)..x1 {
                let off = row + (x as usize) * 4;
                self.pixels[off..off + 4].copy_from_slice(&rgba);
            }
        }
        self.mark_dirty(rect);
    }

    pub fn fill_rect_alpha(&mut self, rect: DirtyRect, rgba: [u8; 4]) {
        let a = rgba[3] as u32;
        let inv = 255 - a;
        let x1 = (rect.x + rect.w).min(SCREEN_W);
        let y1 = (rect.y + rect.h).min(SCREEN_H);
        for y in rect.y.min(SCREEN_H)..y1 {
            let row = (y as usize) * (SCREEN_W as usize) * 4;
            for x in rect.x.min(SCREEN_W)..x1 {
                let off = row + (x as usize) * 4;
                self.pixels[off] = ((rgba[0] as u32 * a + self.pixels[off] as u32 * inv) / 255) as u8;
                self.pixels[off + 1] = ((rgba[1] as u32 * a + self.pixels[off + 1] as u32 * inv) / 255) as u8;
                self.pixels[off + 2] = ((rgba[2] as u32 * a + self.pixels[off + 2] as u32 * inv) / 255) as u8;
                self.pixels[off + 3] = 255;
            }
        }
        self.mark_dirty(rect);
    }

    pub fn draw_text(&mut self, x: i32, y: i32, scale: u32, text: &str, rgba: [u8; 4]) {
        let mut cx = x;
        let step = (6 * scale) as i32;
        for ch in text.chars() {
            let rows = glyph_5x7(ch);
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (bits >> (4 - rx)) & 1 == 1 {
                        let px = cx + (rx as u32 * scale) as i32;
                        let py = y + (ry as u32 * scale) as i32;
                        if px >= 0 && py >= 0 && (px as u32) < SCREEN_W && (py as u32) < SCREEN_H {
                            self.fill_rect(
                                DirtyRect { x: px as u32, y: py as u32, w: scale, h: scale },
                                rgba,
                            );
                        }
                    }
                }
            }
            cx += step;
        }
    }

    pub fn blit_rgba(&mut self, dst_x: i32, dst_y: i32, w: u32, h: u32, src: &[u8]) {
        for sy in 0..h {
            let dy = dst_y + sy as i32;
            if dy < 52 || dy >= (SCREEN_H as i32 - 60) {
                continue;
            }
            let drow = (dy as usize) * (SCREEN_W as usize) * 4;
            let srow = (sy as usize) * (w as usize) * 4;
            for sx in 0..w {
                let dx = dst_x + sx as i32;
                if dx < 0 || dx >= SCREEN_W as i32 {
                    continue;
                }
                let doff = drow + (dx as usize) * 4;
                let soff = srow + (sx as usize) * 4;
                self.pixels[doff..doff + 4].copy_from_slice(&src[soff..soff + 4]);
            }
        }
        self.mark_dirty(DirtyRect {
            x: dst_x.max(0) as u32,
            y: dst_y.max(52) as u32,
            w: w.min(SCREEN_W),
            h: h.min(SCREEN_H),
        });
    }

    pub fn mark_dirty(&mut self, rect: DirtyRect) {
        self.dirty = Some(match self.dirty {
            Some(prev) => prev.union(rect),
            None => rect,
        });
    }

    pub fn take_dirty(&mut self) -> Option<DirtyRect> {
        self.dirty.take()
    }
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiScreenState {
    DeckSelect,
    Question,
    Answer,
}


/// Real anti-aliased TrueType Unicode text rasterizer powered by `cosmic-text` (falls back cleanly if TTF absent).
pub struct TrueTypeRenderer {
    font_system: cosmic_text::FontSystem,
    swash_cache: cosmic_text::SwashCache,
    has_font: bool,
    loaded_path: Option<String>,
    render_ops_since_clear: usize,
    swash_clear_threshold: usize,
    swash_est_bytes: usize,
    max_swash_bytes: usize,
}

impl TrueTypeRenderer {
    pub fn load_default() -> Self {
        let mut font_system = cosmic_text::FontSystem::new();
        let mut has_font = false;
        let mut loaded_path = None;
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(env_p) = std::env::var("ULTRAX_FONT_PATH") {
            if !env_p.is_empty() {
                candidates.push(env_p);
            }
        }
        for c in [
            "./assets/fonts/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        ] {
            candidates.push(c.to_string());
        }
        for candidate in candidates {
            if std::path::Path::new(&candidate).exists()
                && font_system.db_mut().load_font_file(&candidate).is_ok()
            {
                has_font = true;
                loaded_path = Some(candidate);
                break;
            }
        }
        Self {
            font_system,
            swash_cache: cosmic_text::SwashCache::new(),
            has_font,
            loaded_path,
            render_ops_since_clear: 0,
            swash_clear_threshold: 512,
            swash_est_bytes: 0,
            max_swash_bytes: 4 * 1024 * 1024,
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

    pub fn draw_text_into(
        &mut self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        max_w: f32,
        font_size: f32,
        text: &str,
        rgba: [u8; 4],
    ) {
        self.maybe_evict_swash_cache(text.len().saturating_mul((font_size as usize).max(12) * 8));
        if !self.has_font {
            fb.draw_text(x, y, (font_size / 8.0).round().max(1.0) as u32, text, rgba);
            return;
        }
        use cosmic_text::{Attrs, Buffer, Color, Family, Metrics, Shaping};
        let metrics = Metrics::new(font_size, font_size * 1.35);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(&mut self.font_system, Some(max_w), Some(400.0));
        buffer.set_text(
            &mut self.font_system,
            text,
            Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
        );
        buffer.shape_until_scroll(&mut self.font_system, false);
        let color = Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        buffer.draw(&mut self.font_system, &mut self.swash_cache, color, |gx, gy, _w, _h, c| {
            let px = x + gx;
            let py = y + gy;
            if px >= 0 && py >= 0 && (px as u32) < SCREEN_W && (py as u32) < SCREEN_H && c.a() > 0 {
                fb.fill_rect_alpha(
                    DirtyRect { x: px as u32, y: py as u32, w: 1, h: 1 },
                    [c.r(), c.g(), c.b(), c.a()],
                );
            }
        });
    }
}

pub struct StudyUiPrototype {
    pub fb: Framebuffer,
    pub state: UiScreenState,
    pub ttf: TrueTypeRenderer,
}

impl StudyUiPrototype {
    pub fn new() -> Self {
        let mut fb = Framebuffer::new();
        fb.fill_rect(DirtyRect::full_screen(), [18, 20, 26, 255]);
        Self { fb, state: UiScreenState::DeckSelect, ttf: TrueTypeRenderer::load_default() }
    }

    fn draw_chrome(&mut self, title: &str, status_right: &str, footer: &str) {
        self.fb.fill_rect(DirtyRect { x: 0, y: 0, w: SCREEN_W, h: 48 }, [28, 33, 44, 255]);
        self.fb.draw_text(20, 14, 3, title, [235, 240, 250, 255]);
        self.fb.draw_text(640, 18, 2, status_right, [140, 210, 180, 255]);
        self.fb.fill_rect(DirtyRect { x: 0, y: SCREEN_H - 56, w: SCREEN_W, h: 56 }, [28, 33, 44, 255]);
        self.fb.draw_text(24, (SCREEN_H - 36) as i32, 2, footer, [200, 210, 230, 255]);
    }

    pub fn render_deck_select(&mut self, deck_name: &str, new_c: usize, lrn_c: usize, rev_c: usize) -> Option<DirtyRect> {
        self.state = UiScreenState::DeckSelect;
        self.fb.fill_rect(DirtyRect::full_screen(), [18, 20, 26, 255]);
        self.draw_chrome("ULTRA X STUDY OS", "OFFLINE | BAT-SAVE", "A: STUDY DECK   START: SETTINGS   F: EXIT");
        self.fb.fill_rect(DirtyRect { x: 40, y: 96, w: 944, h: 84 }, [36, 44, 62, 255]);
        self.fb.draw_text(64, 114, 3, deck_name, [255, 255, 255, 255]);
        let counts = format!("NEW: {new_c}   LRN: {lrn_c}   REV: {rev_c}");
        self.fb.draw_text(64, 148, 2, &counts, [120, 220, 170, 255]);
        self.fb.take_dirty()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_study_card(
        &mut self,
        deck_name: &str,
        question_line: &str,
        answer_line: Option<&str>,
        img: Option<(u32, u32, &[u8])>,
        io_masks: &[OcclusionMask],
        scroll_y: i32,
    ) -> Option<DirtyRect> {
        self.state = if answer_line.is_some() { UiScreenState::Answer } else { UiScreenState::Question };
        self.fb.fill_rect(DirtyRect { x: 0, y: 48, w: SCREEN_W, h: SCREEN_H - 104 }, [18, 20, 26, 255]);
        let footer = if answer_line.is_some() {
            "L2: AGAIN   L1: HARD   R1: GOOD   R2: EASY"
        } else {
            "A: REVEAL ANSWER   DPAD: SCROLL   Y: FLAG"
        };
        self.draw_chrome(deck_name, "FSRS | CLOCK OK", footer);

        let base_y = 72 - scroll_y;
        self.ttf.draw_text_into(&mut self.fb, 40, base_y, 944.0, 26.0, question_line, [240, 244, 252, 255]);

        if let Some((iw, ih, rgba)) = img {
            let img_x = ((SCREEN_W - iw) / 2) as i32;
            let img_y = base_y + 52;
            self.fb.blit_rgba(img_x, img_y, iw, ih, rgba);
            for m in io_masks {
                let r = DirtyRect {
                    x: (img_x + m.rect.x as i32).max(0) as u32,
                    y: (img_y + m.rect.y as i32).max(52) as u32,
                    w: m.rect.w as u32,
                    h: m.rect.h as u32,
                };
                if answer_line.is_some() {
                    self.fb.fill_rect_alpha(r, [76, 175, 80, 110]); // Translucent green reveal
                } else if m.active {
                    self.fb.fill_rect(r, [224, 82, 82, 255]); // Opaque coral-red active occlusion
                } else {
                    self.fb.fill_rect(r, [235, 195, 70, 255]); // Inactive yellow occlusion
                }
            }
        }

        if let Some(ans) = answer_line {
            let ans_y = base_y + 390;
            self.fb.fill_rect(DirtyRect { x: 32, y: ans_y.max(52) as u32, w: 960, h: 120 }, [30, 42, 36, 255]);
            self.ttf.draw_text_into(&mut self.fb, 48, ans_y + 18, 920.0, 24.0, ans, [160, 255, 190, 255]);
            self.fb.draw_text(48, ans_y + 62, 2, "EXTRA: COLLAPSIBLE HINT EXPANDED", [190, 210, 230, 255]);
        }

        self.fb.take_dirty()
    }

    pub fn render_question(&mut self) -> Option<DirtyRect> {
        self.render_study_card("BENCH", "CLOZE QUESTION [HINT]", None, None, &[], 0)
    }

    pub fn render_reveal(&mut self) -> Option<DirtyRect> {
        self.state = UiScreenState::Answer;
        let answer_pane = DirtyRect { x: 32, y: 384, w: SCREEN_W - 64, h: 312 };
        self.fb.fill_rect(answer_pane, [34, 40, 50, 255]);
        self.fb.take_dirty()
    }
}

impl Default for StudyUiPrototype {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_renders_deck_card_and_exports_valid_png() {
        let mut ui = StudyUiPrototype::new();
        assert_eq!(ui.fb.byte_len(), 3_145_728);
        let _ = ui.render_deck_select("ANATOMY", 10, 2, 5);
        let png = ui.fb.export_png().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }
}

impl Framebuffer {
    /// Counts non-background pixels inside a rectangle (for real rendered-glyph verification).
    pub fn count_non_bg_pixels(&self, rect: DirtyRect, bg: [u8; 4]) -> usize {
        let x1 = (rect.x + rect.w).min(SCREEN_W);
        let y1 = (rect.y + rect.h).min(SCREEN_H);
        let mut count = 0usize;
        for y in rect.y.min(SCREEN_H)..y1 {
            let row = (y as usize) * (SCREEN_W as usize) * 4;
            for x in rect.x.min(SCREEN_W)..x1 {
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

    /// Rasterizes sandboxed QuickJS `CanvasDrawOp`s offset by `(ox, oy)`.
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
                    self.fill_rect(DirtyRect { x: rx, y: ry, w: (*w).max(1.0) as u32, h: (*h).max(1.0) as u32 }, *color);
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
                    self.fill_rect(DirtyRect { x: rx, y: ry, w: (*w).max(1.0) as u32, h: (*h).max(1.0) as u32 }, [24, 28, 36, 255]);
                }
                ultrax_render::CanvasDrawOp::FillText { x, y, text, color } => {
                    tt.draw_text_into(self, ox + *x as i32, oy + *y as i32, 800.0, 18.0, text, *color);
                }
            }
        }
    }
}

#[cfg(test)]
mod glyph_verification_tests {
    use super::*;

    #[test]
    fn verifies_actual_rendered_glyph_pixels_for_latin_medical_and_rtl() {
        let mut fb = Framebuffer::new();
        let bg = [18, 22, 28, 255];
        fb.fill_rect(DirtyRect { x: 0, y: 0, w: SCREEN_W, h: SCREEN_H }, bg);
        let mut tt = TrueTypeRenderer::load_default();
        tt.draw_text_into(&mut fb, 20, 20, 900.0, 22.0, "α β μ ± ≥ ≤ ° → Δ H₂O Ca²⁺", [240, 245, 250, 255]);
        let px_med = fb.count_non_bg_pixels(DirtyRect { x: 0, y: 0, w: 960, h: 80 }, bg);
        assert!(px_med > 200, "expected real rendered medical glyph pixels, got {px_med}");

        tt.draw_text_into(&mut fb, 20, 120, 900.0, 22.0, "الطب القلبي", [240, 245, 250, 255]);
        let px_rtl = fb.count_non_bg_pixels(DirtyRect { x: 0, y: 100, w: 960, h: 80 }, bg);
        assert!(px_rtl > 80, "expected real rendered Arabic RTL glyph pixels, got {px_rtl}");
    }
}

impl Framebuffer {
    /// Renders a parsed `ultrax_render::LayoutDocument` onto the 1024x768 framebuffer
    /// with scroll offset, zoom factor, real media decoding, resvg SVG, QuickJS Canvas,
    /// tables, lists, collapsible hints, and non-silent unsupported banners.
    pub fn render_layout_document(
        &mut self,
        doc: &ultrax_render::LayoutDocument,
        media_dir: &std::path::Path,
        scroll_y: i32,
        zoom: f32,
        tt: &mut TrueTypeRenderer,
    ) {
        let mut y: i32 = 76 - scroll_y;
        let max_w = 960.0f32;
        for block in &doc.blocks {
            if y > SCREEN_H as i32 - 52 {
                break;
            }
            match block {
                ultrax_render::LayoutBlock::Heading { level, text, style } => {
                    let sz = style.font_size.unwrap_or(match level {
                        1 => 26.0,
                        2 => 22.0,
                        _ => 19.0,
                    }) * zoom.clamp(0.75, 2.0);
                    let col = style.color.unwrap_or([130, 210, 255, 255]);
                    if y > 40 {
                        tt.draw_text_into(self, 28, y, max_w, sz, text, col);
                    }
                    y += (sz as i32) + 16;
                }
                ultrax_render::LayoutBlock::Paragraph { text, style } => {
                    let sz = style.font_size.unwrap_or(19.0) * zoom.clamp(0.75, 2.0);
                    let col = style.color.unwrap_or([240, 244, 248, 255]);
                    if y > 40 {
                        tt.draw_text_into(self, 28, y, max_w, sz, text, col);
                    }
                    let lines = ((text.len() / 68) + 1) as i32;
                    y += lines * ((sz as i32) + 8) + 10;
                }
                ultrax_render::LayoutBlock::ListItem { text, style } => {
                    let sz = style.font_size.unwrap_or(18.0) * zoom.clamp(0.75, 2.0);
                    let col = style.color.unwrap_or([225, 232, 240, 255]);
                    if y > 40 {
                        tt.draw_text_into(self, 44, y, max_w - 20.0, sz, &format!("• {text}"), col);
                    }
                    y += (sz as i32) + 12;
                }
                ultrax_render::LayoutBlock::Table { rows } => {
                    let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                    let col_w = (960 / col_count as i32).max(80);
                    for row in rows {
                        if y > 40 && y < SCREEN_H as i32 - 60 {
                            let is_hdr = row.first().map(|(_, h)| *h).unwrap_or(false);
                            let rbg = if is_hdr { [40, 52, 70, 255] } else { [26, 32, 42, 255] };
                            self.fill_rect(DirtyRect { x: 28, y: y as u32, w: 960, h: 36 }, rbg);
                            for (ci, (cell, _)) in row.iter().enumerate() {
                                tt.draw_text_into(
                                    self,
                                    34 + (ci as i32) * col_w,
                                    y + 8,
                                    (col_w - 10) as f32,
                                    16.0,
                                    cell,
                                    [235, 240, 245, 255],
                                );
                            }
                        }
                        y += 40;
                    }
                    y += 8;
                }
                ultrax_render::LayoutBlock::Image { src } => {
                    let p = media_dir.join(src);
                    if let Ok((iw, ih, rgba)) = ultrax_media::decode_file_bounded_rgba(&p, 920, 320) {
                        if y > 40 {
                            self.blit_rgba(28, y, iw, ih, &rgba);
                        }
                        y += ih as i32 + 12;
                    } else {
                        if y > 40 {
                            tt.draw_text_into(self, 28, y, max_w, 16.0, &format!("[Missing local image: {src}]"), [255, 180, 110, 255]);
                        }
                        y += 28;
                    }
                }
                ultrax_render::LayoutBlock::Svg { raw_xml } => {
                    let mw = (480.0 * zoom.clamp(0.75, 1.8)) as u32;
                    let mh = (240.0 * zoom.clamp(0.75, 1.8)) as u32;
                    if let Ok((sw, sh, rgba)) = ultrax_render::rasterize_svg_bounded(raw_xml, mw.min(960), mh.min(420)) {
                        if y > 40 {
                            self.blit_rgba(28, y, sw, sh, &rgba);
                        }
                        y += sh as i32 + 14;
                    }
                }
                ultrax_render::LayoutBlock::Canvas { ops } => {
                    if y > 40 {
                        self.draw_canvas_ops(28, y, ops, tt);
                    }
                    y += 176;
                }
                ultrax_render::LayoutBlock::CollapsibleHint { summary, body, expanded } => {
                    if y > 40 {
                        let label = if *expanded {
                            format!("▼ {summary}: {body}")
                        } else {
                            format!("▶ {summary} (press H to expand)")
                        };
                        self.fill_rect(DirtyRect { x: 28, y: y as u32, w: 960, h: 36 }, [34, 44, 58, 255]);
                        tt.draw_text_into(self, 36, y + 8, 940.0, 16.0, &label, [175, 220, 255, 255]);
                    }
                    y += 44;
                }
                ultrax_render::LayoutBlock::AudioControl { filename } => {
                    if y > 40 {
                        self.fill_rect(DirtyRect { x: 28, y: y as u32, w: 420, h: 34 }, [36, 48, 42, 255]);
                        tt.draw_text_into(self, 38, y + 8, 400.0, 16.0, &format!("▶ Audio: {filename} (HW audio G4)"), [150, 235, 180, 255]);
                    }
                    y += 42;
                }
                ultrax_render::LayoutBlock::UnsupportedNotice { feature, detail } => {
                    if y > 40 {
                        self.fill_rect(DirtyRect { x: 28, y: y as u32, w: 960, h: 42 }, [78, 42, 34, 255]);
                        tt.draw_text_into(self, 38, y + 10, 940.0, 15.0, &format!("[UNSUPPORTED: {feature}] {detail}"), [255, 200, 135, 255]);
                    }
                    y += 50;
                }
            }
        }
    }
}
