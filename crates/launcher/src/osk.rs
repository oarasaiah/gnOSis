//! Shared On-Screen Gamepad Keyboard (OSK) for Wi-Fi passphrases, Files rename/new folder,
//! and future search/typed-answer entry. Zeroes secret buffers on close.

use std::path::PathBuf;

use ultrax_ui::theme::{TextScale, TypeMetrics, TypeRole};
use ultrax_ui::DirtyRect;

pub const MAX_LEN: usize = 96;

const MASK_STARS: &str = concat!(
    "****************",
    "****************",
    "****************",
    "****************",
    "****************",
    "****************",
);

const LOWER_ROWS: [&[&str]; 4] = [
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
    &["a", "s", "d", "f", "g", "h", "j", "k", "l", "-"],
    &["z", "x", "c", "v", "b", "n", "m", ".", "_", "/"],
];

const UPPER_ROWS: [&[&str]; 4] = [
    &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
    &["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
    &["A", "S", "D", "F", "G", "H", "J", "K", "L", "+"],
    &["Z", "X", "C", "V", "B", "N", "M", ",", ":", "?"],
];

const SYMBOL_ROWS: [&[&str]; 4] = [
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
    &["-", "_", "=", "+", "[", "]", "{", "}", "\\", "|"],
    &[";", ":", "'", "\"", ",", ".", "<", ">", "/", "?"],
];

const SYMBOL_SHIFT_ROWS: [&[&str]; 4] = [
    &["`", "~", "(", ")", "[", "]", "{", "}", "<", ">"],
    &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
    &["-", "_", "=", "+", "[", "]", "{", "}", "\\", "|"],
    &[";", ":", "'", "\"", ",", ".", "<", ">", "/", "?"],
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskPurpose {
    WifiPassphrase { ssid: String },
    RenameFile { path: PathBuf },
    NewFolder { parent: PathBuf },
    AnkiSyncUser,
    AnkiSyncPass { username: String },
    AnkiSyncEndpoint,
    DeckSteps { is_relearn: bool },
    #[allow(dead_code)]
    TypeAnswer,
    YouTubeSearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskResult {
    Submitted { purpose: OskPurpose, value: String },
}

#[derive(Debug, Clone)]
pub struct OskState {
    pub title: String,
    pub purpose: OskPurpose,
    pub buffer: String,
    pub secret: bool,
    pub masked: bool,
    pub shift: bool,
    pub symbols: bool,
    pub row: usize,
    pub col: usize,
}

impl OskState {
    pub fn new(title: impl Into<String>, purpose: OskPurpose, initial: &str, secret: bool) -> Self {
        Self {
            title: title.into(),
            purpose,
            buffer: initial.chars().take(MAX_LEN).collect(),
            secret,
            masked: secret,
            shift: false,
            symbols: false,
            row: 1,
            col: 0,
        }
    }

    pub fn char_rows(&self) -> [&'static [&'static str]; 4] {
        if self.symbols {
            if self.shift {
                SYMBOL_SHIFT_ROWS
            } else {
                SYMBOL_ROWS
            }
        } else if self.shift {
            UPPER_ROWS
        } else {
            LOWER_ROWS
        }
    }

    pub fn action_row_labels(&self) -> [&'static str; 6] {
        self.action_row_labels_for_width(false)
    }

    pub fn action_row_labels_for_width(&self, compact: bool) -> [&'static str; 6] {
        let shift_lbl = if self.symbols {
            if self.shift { "`~*" } else { "`~" }
        } else if compact {
            if self.shift { "SHF*" } else { "Shf" }
        } else if self.shift {
            "SHIFT*"
        } else {
            "Shift"
        };
        [
            shift_lbl,
            if self.symbols { "ABC" } else { "123" },
            if compact { "Spc" } else { "Space" },
            "Del",
            if self.secret {
                if self.masked { "Show" } else { "Hide" }
            } else if compact {
                "Clr"
            } else {
                "Clear"
            },
            "Done",
        ]
    }

    /// Borrows the display text source for rendering without cloning `self.buffer`
    /// or allocating a copy of unmasked secret bytes.
    /// Returns `(force_truncated, text_slice)`.
    pub fn render_source_text(&self) -> (bool, &str) {
        if self.secret && self.masked {
            let count = self.buffer.chars().count();
            if count > MASK_STARS.len() {
                (true, MASK_STARS)
            } else {
                (false, &MASK_STARS[..count])
            }
        } else {
            (false, self.buffer.as_str())
        }
    }

    pub fn mode_badge(&self) -> &'static str {
        if self.symbols {
            if self.shift { "SYM+" } else { "123" }
        } else if self.shift {
            "SHIFT"
        } else {
            "abc"
        }
    }

    pub fn row_len(&self, r: usize) -> usize {
        if r < 4 { 10 } else { 6 }
    }

    pub fn nav_up(&mut self) {
        self.row = self.row.saturating_sub(1);
        self.col = self.col.min(self.row_len(self.row) - 1);
    }

    pub fn nav_down(&mut self) {
        self.row = (self.row + 1).min(4);
        self.col = self.col.min(self.row_len(self.row) - 1);
    }

    pub fn nav_left(&mut self) {
        if self.col == 0 {
            self.col = self.row_len(self.row) - 1;
        } else {
            self.col -= 1;
        }
    }

    pub fn nav_right(&mut self) {
        let len = self.row_len(self.row);
        self.col = (self.col + 1) % len;
    }

    pub fn backspace(&mut self) {
        self.buffer.pop();
    }

    pub fn push_space(&mut self) {
        if self.buffer.chars().count() < MAX_LEN {
            self.buffer.push(' ');
        }
    }

    pub fn toggle_shift(&mut self) {
        self.shift = !self.shift;
    }

    pub fn display_text(&self) -> String {
        if self.secret && self.masked {
            "*".repeat(self.buffer.chars().count())
        } else {
            self.buffer.clone()
        }
    }

    pub fn press_confirm(&mut self) -> Option<OskResult> {
        if self.row < 4 {
            let rows = self.char_rows();
            if let Some(&ch) = rows[self.row].get(self.col) {
                if self.buffer.chars().count() < MAX_LEN {
                    self.buffer.push_str(ch);
                }
            }
            return None;
        }
        match self.col {
            0 => self.shift = !self.shift,
            1 => self.symbols = !self.symbols,
            2 => self.push_space(),
            3 => self.backspace(),
            4 => {
                if self.secret {
                    self.masked = !self.masked;
                } else {
                    self.buffer.clear();
                }
            }
            _ => {
                let value = self.buffer.clone();
                let purpose = self.purpose.clone();
                if self.secret {
                    self.clear_secret();
                }
                return Some(OskResult::Submitted { purpose, value });
            }
        }
        None
    }

    pub fn clear_secret(&mut self) {
        // Overwrite UTF-8 backing bytes before clearing
        unsafe {
            for b in self.buffer.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.buffer.clear();
    }
}

impl Drop for OskState {
    fn drop(&mut self) {
        if self.secret && !self.buffer.is_empty() {
            self.clear_secret();
        }
    }
}

/// Selects the longest suffix (tail) of `text` that fits inside `avail_w` alongside a
/// trailing cursor (`cursor_w`) and, if truncated, a leading ellipsis (`ellipsis_w`).
/// Borrows directly from `text` without cloning or allocating copies of secret bytes.
pub fn visible_tail_slice<'a>(
    text: &'a str,
    force_truncated: bool,
    avail_w: f32,
    ellipsis_w: f32,
    cursor_w: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> (bool, &'a str) {
    let usable_full = (avail_w - cursor_w).max(0.0);
    if text.is_empty() {
        return (force_truncated, "");
    }
    if !force_truncated && measure(text) <= usable_full {
        return (false, text);
    }
    let usable_trunc = (avail_w - cursor_w - ellipsis_w).max(0.0);
    if usable_trunc <= 0.0 {
        return (true, "");
    }
    let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let mut lo = 0usize;
    let mut hi = offsets.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let cand = &text[offsets[mid]..];
        if measure(cand) <= usable_trunc {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let start = offsets[lo];
    (force_truncated || start > 0, &text[start..])
}

#[derive(Debug, Clone, PartialEq)]
pub struct OskLayout {
    pub screen_w: u32,
    pub screen_h: u32,
    pub content_rect: DirtyRect,
    pub header_rect: DirtyRect,
    pub field_rect: DirtyRect,
    pub char_rects: [[DirtyRect; 10]; 4],
    pub action_rects: [DirtyRect; 6],
    pub footer_rect: Option<DirtyRect>,
    pub footer_hint: &'static str,
    pub compact_actions: bool,
    pub show_mode_badge: bool,
    pub title_px: f32,
    pub title_lh: f32,
    pub field_px: f32,
    pub field_lh: f32,
    pub char_px: f32,
    pub char_lh: f32,
    pub action_px: f32,
    pub action_lh: f32,
    pub footer_px: f32,
    pub footer_lh: f32,
    pub key_radius: f32,
}

impl OskLayout {
    pub fn key_rect(&self, row: usize, col: usize) -> Option<DirtyRect> {
        if row < 4 {
            self.char_rects[row].get(col).copied()
        } else if row == 4 {
            self.action_rects.get(col).copied()
        } else {
            None
        }
    }

    pub fn grid_bounds(&self) -> DirtyRect {
        let first = self.char_rects[0][0];
        let last_char = self.char_rects[0][9];
        let last_act = self.action_rects[5];
        let x0 = first.x.min(self.action_rects[0].x);
        let x1 = (last_char.x + last_char.w).max(last_act.x + last_act.w);
        let y0 = first.y;
        let y1 = last_act.y + last_act.h;
        DirtyRect {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }
}

/// Computes a responsive, unclipped fullscreen OSK layout fitting header, input field,
/// all 4x10 character keys, all 6 action keys, and gamepad shortcut hints across
/// 240x320 / 320x240 through 1280x720 / 720x1280 at any `TextScale`.
pub fn compute_osk_layout(w: u32, h: u32, text_scale: TextScale) -> OskLayout {
    let w = w.max(160);
    let h = h.max(160);
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let pad_x: u32 = if w < 300 {
        4
    } else if w < 440 {
        6
    } else if w < 700 {
        12
    } else {
        24
    };
    let pad_y: u32 = if h < 280 {
        4
    } else if h < 400 {
        8
    } else if h < 600 {
        12
    } else {
        20
    };

    let inner_w = w.saturating_sub(pad_x * 2).min(1160).max(120.min(w));
    let content_x = w.saturating_sub(inner_w) / 2;
    let inner_h = h.saturating_sub(pad_y * 2).max(120.min(h));

    let gap_x: u32 = if inner_w < 300 {
        2
    } else if inner_w < 460 {
        3
    } else if inner_w < 720 {
        6
    } else {
        8
    };
    let gap_y: u32 = if inner_h < 260 {
        3
    } else if inner_h < 400 {
        4
    } else if inner_h < 600 {
        6
    } else {
        8
    };

    let header_h: u32 = if inner_h < 260 {
        22
    } else if inner_h < 360 {
        26
    } else if inner_h < 520 {
        34
    } else {
        44
    };
    let field_h: u32 = if inner_h < 260 {
        30
    } else if inner_h < 360 {
        36
    } else if inner_h < 520 {
        48
    } else {
        66
    };
    let show_footer = inner_h >= 210;
    let footer_h: u32 = if !show_footer {
        0
    } else if inner_h < 260 {
        15
    } else if inner_h < 360 {
        18
    } else if inner_h < 520 {
        22
    } else {
        28
    };

    let gap_header_field: u32 = if inner_h < 260 { 4 } else if inner_h < 400 { 6 } else { 10 };
    let gap_field_grid: u32 = if inner_h < 260 { 5 } else if inner_h < 400 { 8 } else { 14 };
    let gap_grid_footer: u32 = if !show_footer {
        0
    } else if inner_h < 260 {
        3
    } else if inner_h < 400 {
        6
    } else {
        10
    };

    let chrome_h = header_h + gap_header_field + field_h + gap_field_grid + gap_grid_footer + footer_h;
    let grid_avail_h = inner_h.saturating_sub(chrome_h);
    let raw_key_h = grid_avail_h.saturating_sub(gap_y * 4) / 5;

    let char_total_w = inner_w.saturating_sub(gap_x * 9);
    let char_base_w = (char_total_w / 10).max(1);
    let char_rem_w = char_total_w % 10;

    let max_key_h = (char_base_w * 3 / 2).clamp(48, 92);
    let key_h = raw_key_h.min(max_key_h).max(16);
    let grid_h = key_h * 5 + gap_y * 4;

    let total_used_h = chrome_h + grid_h;
    let top_y = pad_y + inner_h.saturating_sub(total_used_h) / 2;

    let header_rect = DirtyRect {
        x: content_x,
        y: top_y,
        w: inner_w,
        h: header_h,
    };
    let field_y = header_rect.y + header_rect.h + gap_header_field;
    let field_rect = DirtyRect {
        x: content_x,
        y: field_y,
        w: inner_w,
        h: field_h,
    };
    let grid_y = field_rect.y + field_rect.h + gap_field_grid;

    let mut char_rects = [[DirtyRect { x: 0, y: 0, w: 0, h: 0 }; 10]; 4];
    for r in 0..4usize {
        let ky = grid_y + (r as u32) * (key_h + gap_y);
        let mut kx = content_x;
        for c in 0..10usize {
            let kw = char_base_w + if (c as u32) < char_rem_w { 1 } else { 0 };
            char_rects[r][c] = DirtyRect { x: kx, y: ky, w: kw, h: key_h };
            kx += kw + gap_x;
        }
    }

    // Weighted 6-column action row: Shift (18), 123/ABC (14), Space (20), Del (14), Show/Clear (17), Done (17)
    const ACTION_WEIGHTS: [u32; 6] = [18, 14, 20, 14, 17, 17];
    let action_total_w = inner_w.saturating_sub(gap_x * 5);
    let ay = grid_y + 4 * (key_h + gap_y);
    let mut action_rects = [DirtyRect { x: 0, y: 0, w: 0, h: 0 }; 6];
    let mut ax = content_x;
    let mut used_w = 0u32;
    for c in 0..6usize {
        let kw = if c == 5 {
            action_total_w.saturating_sub(used_w).max(1)
        } else {
            (action_total_w * ACTION_WEIGHTS[c] / 100).max(1)
        };
        action_rects[c] = DirtyRect { x: ax, y: ay, w: kw, h: key_h };
        used_w += kw;
        ax += kw + gap_x;
    }

    let footer_rect = if show_footer {
        let fy = ay + key_h + gap_grid_footer;
        Some(DirtyRect {
            x: content_x,
            y: fy,
            w: inner_w,
            h: footer_h,
        })
    } else {
        None
    };

    let footer_hint = if inner_w >= 460 {
        "A Type · X Erase · Y Shift · B Cancel"
    } else if inner_w >= 285 {
        "X Erase · Y Shift · B Cancel"
    } else {
        "X Del · Y Shift · B Cancel"
    };

    let compact_actions = inner_w < 300;
    let show_mode_badge = inner_w >= 280;

    let title_px = (hd.px * 0.65).clamp(11.0, (header_h as f32 * 0.72).max(11.0));
    let title_lh = (title_px * 1.18).ceil().min(header_h as f32);

    let field_px = (rw.px * 0.90).clamp(12.0, (field_h as f32 * 0.62).max(12.0));
    let field_lh = (field_px * 1.18).ceil().min(field_h.saturating_sub(2) as f32);

    let char_px = (rw.px * 0.92).clamp(
        11.0,
        ((key_h as f32 * 0.56).min(char_base_w as f32 * 0.62)).max(11.0),
    );
    let char_lh = (char_px * 1.16).ceil().min(key_h as f32);

    let min_action_ratio_w = action_rects
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let max_chars = match (i, compact_actions) {
                (0, true) => 4.0f32,
                (0, false) => 6.0f32,
                (1, _) => 3.0f32,
                (2, true) => 3.0f32,
                (2, false) => 5.0f32,
                (3, _) => 3.0f32,
                (4, true) => 4.0f32,
                (4, false) => 5.0f32,
                _ => 4.0f32,
            };
            (r.w.saturating_sub(4) as f32) / (max_chars * 0.62)
        })
        .fold(f32::INFINITY, f32::min);
    let action_px = (mt.px * 0.92)
        .min(key_h as f32 * 0.50)
        .min(min_action_ratio_w)
        .clamp(9.5, 24.0);
    let action_lh = (action_px * 1.16).ceil().min(key_h as f32);

    let footer_px = (mt.px * 0.72)
        .min((footer_h as f32 * 0.78).max(9.5))
        .clamp(9.5, 18.0);
    let footer_lh = (footer_px * 1.16).ceil().min(footer_h.max(12) as f32);

    let key_radius = if key_h <= 28 { 4.0 } else { 6.0 };

    OskLayout {
        screen_w: w,
        screen_h: h,
        content_rect: DirtyRect {
            x: content_x,
            y: top_y,
            w: inner_w,
            h: total_used_h.min(inner_h),
        },
        header_rect,
        field_rect,
        char_rects,
        action_rects,
        footer_rect,
        footer_hint,
        compact_actions,
        show_mode_badge,
        title_px,
        title_lh,
        field_px,
        field_lh,
        char_px,
        char_lh,
        action_px,
        action_lh,
        footer_px,
        footer_lh,
        key_radius,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osk_types_shifts_masks_and_clears_secret() {
        let mut osk = OskState::new(
            "Wi-Fi Password",
            OskPurpose::WifiPassphrase { ssid: "Campus".into() },
            "",
            true,
        );
        assert!(osk.masked);
        // Row 1 col 0 = 'q'
        assert!(osk.press_confirm().is_none());
        osk.toggle_shift();
        // Row 1 col 0 with shift = 'Q'
        assert!(osk.press_confirm().is_none());
        assert_eq!(osk.display_text(), "**");
        // Navigate to row 4 col 4 (Show/Hide)
        osk.row = 4;
        osk.col = 4;
        assert!(osk.press_confirm().is_none());
        assert_eq!(osk.display_text(), "qQ");
        // Submit at row 4 col 5 (Done)
        osk.col = 5;
        let res = osk.press_confirm().unwrap();
        assert_eq!(
            res,
            OskResult::Submitted {
                purpose: OskPurpose::WifiPassphrase { ssid: "Campus".into() },
                value: "qQ".into(),
            }
        );
        assert!(osk.buffer.is_empty());
    }

    #[test]
    fn osk_covers_full_printable_ascii_including_backtick_and_tilde() {
        // Verify fixed 10-col char rows + 6-col action row (no added columns)
        let probe = OskState::new("ASCII", OskPurpose::YouTubeSearch, "", false);
        for r in 0..4 {
            assert_eq!(probe.row_len(r), 10);
        }
        assert_eq!(probe.row_len(4), 6);
        for rows in [LOWER_ROWS, UPPER_ROWS, SYMBOL_ROWS, SYMBOL_SHIFT_ROWS] {
            for row in rows {
                assert_eq!(row.len(), 10);
            }
        }

        // Every printable ASCII byte 0x20 (' ') through 0x7E ('~') must be typable via OskState
        let mut missing = Vec::new();
        for code in 0x20u8..=0x7Eu8 {
            let target = code as char;
            let mut osk = OskState::new("ASCII", OskPurpose::YouTubeSearch, "", false);
            let typed = if target == ' ' {
                osk.row = 4;
                osk.col = 2;
                let _ = osk.press_confirm();
                osk.buffer == " "
            } else {
                let mut found = false;
                'layers: for &(sym, shf) in &[
                    (false, false),
                    (false, true),
                    (true, false),
                    (true, true),
                ] {
                    osk.symbols = sym;
                    osk.shift = shf;
                    let rows = osk.char_rows();
                    for (r, row) in rows.iter().enumerate() {
                        for (c, &k) in row.iter().enumerate() {
                            if k.len() == 1 && k.as_bytes()[0] == code {
                                osk.row = r;
                                osk.col = c;
                                let _ = osk.press_confirm();
                                found = osk.buffer.len() == 1 && osk.buffer.as_bytes()[0] == code;
                                break 'layers;
                            }
                        }
                    }
                }
                found
            };
            if !typed {
                missing.push(target);
            }
        }
        assert!(
            missing.is_empty(),
            "missing printable ASCII keys from OSK: {missing:?}"
        );

        // Explicitly verify backtick and tilde in shifted symbols mode + action label hint
        let mut osk = OskState::new("Symbols", OskPurpose::YouTubeSearch, "", false);
        osk.symbols = true;
        assert_eq!(osk.action_row_labels()[0], "`~");
        osk.toggle_shift();
        assert_eq!(osk.action_row_labels()[0], "`~*");
        assert_eq!(osk.char_rows()[0][0], "`");
        assert_eq!(osk.char_rows()[0][1], "~");
    }

    #[test]
    fn osk_responsive_layout_fits_all_viewports_and_portrait_without_clipping_or_overlap() {
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (320, 480),
            (640, 480),
            (480, 640),
            (800, 600),
            (600, 800),
            (1024, 768),
            (768, 1024),
            (1280, 720),
            (720, 1280),
        ];
        for &(w, h) in &viewports {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                let lay = compute_osk_layout(w, h, scale);
                assert!(lay.header_rect.w > 0 && lay.header_rect.h > 0);
                assert!(lay.header_rect.x + lay.header_rect.w <= w);
                assert!(lay.field_rect.w > 0 && lay.field_rect.h > 0);
                assert!(lay.field_rect.x + lay.field_rect.w <= w);
                assert!(
                    lay.header_rect.y + lay.header_rect.h < lay.field_rect.y,
                    "header overlaps field at {w}x{h} {scale:?}"
                );
                assert!(
                    lay.field_rect.y + lay.field_rect.h < lay.char_rects[0][0].y,
                    "field overlaps row 0 at {w}x{h} {scale:?}"
                );

                // All 4x10 character keys inside viewport, non-overlapping horizontally & vertically
                for r in 0..4usize {
                    for c in 0..10usize {
                        let kr = lay.char_rects[r][c];
                        assert!(kr.w >= 20 && kr.h >= 16, "char key too small at {w}x{h} {scale:?}: {kr:?}");
                        assert!(kr.x + kr.w <= w, "char key clips right at {w}x{h} r={r} c={c}");
                        assert!(kr.y + kr.h <= h, "char key clips bottom at {w}x{h} r={r} c={c}");
                        if c + 1 < 10 {
                            assert!(
                                kr.x + kr.w < lay.char_rects[r][c + 1].x,
                                "char keys overlap horizontally at {w}x{h} r={r} c={c}"
                            );
                        }
                    }
                    if r + 1 < 4 {
                        assert!(
                            lay.char_rects[r][0].y + lay.char_rects[r][0].h < lay.char_rects[r + 1][0].y,
                            "char rows overlap vertically at {w}x{h} r={r}"
                        );
                    }
                }
                assert!(
                    lay.char_rects[3][0].y + lay.char_rects[3][0].h < lay.action_rects[0].y,
                    "row 3 overlaps action row at {w}x{h}"
                );

                // All 6 action keys inside viewport & non-overlapping
                for c in 0..6usize {
                    let ar = lay.action_rects[c];
                    assert!(ar.w >= 24 && ar.h >= 16, "action key too small at {w}x{h} c={c}: {ar:?}");
                    assert!(ar.x + ar.w <= w, "action key clips right at {w}x{h} c={c}");
                    assert!(ar.y + ar.h <= h, "action key clips bottom at {w}x{h} c={c}");
                    if c + 1 < 6 {
                        assert!(
                            ar.x + ar.w < lay.action_rects[c + 1].x,
                            "action keys overlap horizontally at {w}x{h} c={c}"
                        );
                    }
                }

                // Footer fits cleanly without overlapping action row or clipping viewport
                let foot = lay.footer_rect.expect("footer hint must fit at >=240px height");
                assert!(lay.action_rects[0].y + lay.action_rects[0].h < foot.y);
                assert!(foot.x + foot.w <= w);
                assert!(foot.y + foot.h <= h, "footer clips bottom at {w}x{h} {scale:?}");
                assert!(lay.footer_hint.contains("X ") && lay.footer_hint.contains("Y Shift") && lay.footer_hint.contains("B Cancel"));

                // Typography fits vertically inside every box
                assert!(lay.title_px * 1.1 <= lay.header_rect.h as f32 + 0.5);
                assert!(lay.field_px * 1.1 <= lay.field_rect.h as f32 + 0.5);
                assert!(lay.char_px * 1.1 <= lay.char_rects[0][0].h as f32 + 0.5);
                assert!(lay.action_px * 1.1 <= lay.action_rects[0].h as f32 + 0.5);
                assert!(lay.footer_px * 1.1 <= foot.h as f32 + 0.5);
            }
        }
    }

    #[test]
    fn osk_visible_tail_keeps_suffix_and_cursor_without_cloning_secret() {
        assert_eq!(MASK_STARS.len(), MAX_LEN);

        // Monospace mock measure: 10px per char
        let mono = |s: &str| (s.chars().count() as f32) * 10.0;

        // Short string fits untouched
        let (trunc, tail) = visible_tail_slice("hello", false, 120.0, 12.0, 6.0, mono);
        assert!(!trunc);
        assert_eq!(tail, "hello");

        // Long string keeps exact suffix and stays within avail_w - ellipsis_w - cursor_w
        let long = "abcdefghijklmnopqrstuvwxyz0123456789_TAIL_END!";
        let (trunc, tail) = visible_tail_slice(long, false, 140.0, 12.0, 6.0, mono);
        assert!(trunc);
        assert!(tail.ends_with("_TAIL_END!"));
        assert!(12.0 + mono(tail) + 6.0 <= 140.0);
        // Zero-clone proof: returned slice points directly inside `long`
        let base = long.as_ptr() as usize;
        let ptr = tail.as_ptr() as usize;
        assert!(ptr >= base && ptr <= base + long.len());

        // UTF-8 multibyte safety
        let utf8 = "αβγδεζηθικλμνξοπρστυφχψω_end";
        let (trunc, tail) = visible_tail_slice(utf8, false, 100.0, 12.0, 6.0, mono);
        assert!(trunc);
        assert!(tail.ends_with("_end"));
        assert!(12.0 + mono(tail) + 6.0 <= 100.0);

        // Secret masking never exposes plaintext; unmasked borrows directly without cloning
        let mut osk = OskState::new(
            "Pass",
            OskPurpose::WifiPassphrase { ssid: "Lab".into() },
            "TopSecretPassphrase99",
            true,
        );
        let (ft, masked_src) = osk.render_source_text();
        assert!(!ft);
        assert_eq!(masked_src, "*********************");
        assert!(!masked_src.contains("Secret"));

        osk.masked = false;
        let (ft2, raw_src) = osk.render_source_text();
        assert!(!ft2);
        assert_eq!(raw_src.as_ptr(), osk.buffer.as_ptr());

        // Direct oversized buffer mutation (> MAX_LEN) stays safe when masked
        osk.masked = true;
        osk.buffer = "x".repeat(MAX_LEN + 10);
        let (ft3, stars_src) = osk.render_source_text();
        assert!(ft3);
        assert_eq!(stars_src.len(), MAX_LEN);
    }
}
