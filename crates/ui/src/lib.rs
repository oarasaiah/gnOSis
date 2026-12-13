//! Event-driven 1024x768 software framebuffer & dirty-rect UI prototype (R02, R07, R19).
//! Single 3.00 MiB RGBA8888 canvas; DRM-KMS/fbdev backend blits only dirty rectangles at G4.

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
    Question,
    Answer,
}

pub struct StudyUiPrototype {
    pub fb: Framebuffer,
    pub state: UiScreenState,
}

impl StudyUiPrototype {
    pub fn new() -> Self {
        let mut fb = Framebuffer::new();
        // Initial background + header bar + footer bar
        fb.fill_rect(DirtyRect::full_screen(), [18, 20, 24, 255]);
        fb.fill_rect(DirtyRect { x: 0, y: 0, w: SCREEN_W, h: 48 }, [30, 34, 42, 255]);
        fb.fill_rect(DirtyRect { x: 0, y: SCREEN_H - 56, w: SCREEN_W, h: 56 }, [30, 34, 42, 255]);
        Self { fb, state: UiScreenState::Question }
    }

    /// Renders a question card (updates only the central card pane, not header/footer).
    pub fn render_question(&mut self) -> Option<DirtyRect> {
        self.state = UiScreenState::Question;
        let pane = DirtyRect { x: 32, y: 64, w: SCREEN_W - 64, h: SCREEN_H - 136 };
        self.fb.fill_rect(pane, [26, 29, 36, 255]);
        self.fb.take_dirty()
    }

    /// Reveals the answer section (updates only the lower half of the card pane!).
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
    fn framebuffer_is_exact_3mib_and_tracks_partial_dirty_rects() {
        let mut ui = StudyUiPrototype::new();
        assert_eq!(ui.fb.byte_len(), 3_145_728);
        let _ = ui.fb.take_dirty();
        let d = ui.render_reveal().unwrap();
        assert!(d.area() < DirtyRect::full_screen().area() / 2);
        assert_eq!(ui.state, UiScreenState::Answer);
    }
}
