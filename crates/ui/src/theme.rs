//! Canonical StudyOS Light ("Warm Paper") and Dark ("Low-Glare Charcoal") design tokens
//! ported directly from `assets/design/tokens.json`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    PureLight,
    TrueBlack,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Light => "Warm Paper",
            ThemeMode::Dark => "Charcoal",
            ThemeMode::PureLight => "Off-White",
            ThemeMode::TrueBlack => "True Black",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::PureLight,
            ThemeMode::PureLight => ThemeMode::TrueBlack,
            ThemeMode::TrueBlack => ThemeMode::Light,
        }
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentColor {
    Sage,
    Ocean,
    Indigo,
    Amber,
    Crimson,
    Teal,
    Slate,
}

impl AccentColor {
    pub const ALL: [AccentColor; 7] = [
        AccentColor::Sage,
        AccentColor::Ocean,
        AccentColor::Indigo,
        AccentColor::Amber,
        AccentColor::Crimson,
        AccentColor::Teal,
        AccentColor::Slate,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AccentColor::Sage => "Sage Green",
            AccentColor::Ocean => "Ocean Blue",
            AccentColor::Indigo => "Indigo",
            AccentColor::Amber => "Amber Gold",
            AccentColor::Crimson => "Crimson Rose",
            AccentColor::Teal => "Teal",
            AccentColor::Slate => "Monochrome Slate",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AccentColor::Sage => "sage",
            AccentColor::Ocean => "ocean",
            AccentColor::Indigo => "indigo",
            AccentColor::Amber => "amber",
            AccentColor::Crimson => "crimson",
            AccentColor::Teal => "teal",
            AccentColor::Slate => "slate",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "ocean" | "blue" => AccentColor::Ocean,
            "indigo" | "violet" | "purple" => AccentColor::Indigo,
            "amber" | "gold" | "yellow" => AccentColor::Amber,
            "crimson" | "rose" | "red" => AccentColor::Crimson,
            "teal" | "cyan" => AccentColor::Teal,
            "slate" | "mono" | "monochrome" => AccentColor::Slate,
            _ => AccentColor::Sage,
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextScale {
    Small,
    Default,
    Large,
}

impl TextScale {
    pub fn factor(self) -> f32 {
        match self {
            TextScale::Small => 1.0,
            TextScale::Default => 1.15,
            TextScale::Large => 1.30,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TextScale::Small => "Small (100%)",
            TextScale::Default => "Default (115%)",
            TextScale::Large => "Large (130%)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            TextScale::Small => TextScale::Default,
            TextScale::Default => TextScale::Large,
            TextScale::Large => TextScale::Small,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionPolicy {
    Standard,
    Reduced,
    Off,
}

impl MotionPolicy {
    pub fn label(self) -> &'static str {
        match self {
            MotionPolicy::Standard => "Standard",
            MotionPolicy::Reduced => "Reduced",
            MotionPolicy::Off => "Off",
        }
    }

    pub fn next(self) -> Self {
        match self {
            MotionPolicy::Standard => MotionPolicy::Reduced,
            MotionPolicy::Reduced => MotionPolicy::Off,
            MotionPolicy::Off => MotionPolicy::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeRole {
    Heading,
    Prompt,
    Body,
    Row,
    Label,
    Meta,
    Cap,
}

#[derive(Debug, Clone, Copy)]
pub struct TypeMetrics {
    pub px: f32,
    pub line_h: f32,
    pub weight: u16,
}

impl TypeMetrics {
    pub fn for_role(role: TypeRole, scale: TextScale) -> Self {
        let (base_px, base_line, weight) = match role {
            TypeRole::Heading => (40.0, 48.0, 600),
            TypeRole::Prompt => (30.0, 44.0, 400),
            TypeRole::Body => (28.0, 40.0, 400),
            TypeRole::Row => (26.0, 36.0, 400),
            TypeRole::Label => (22.0, 28.0, 600),
            TypeRole::Meta => (20.0, 26.0, 400),
            TypeRole::Cap => (18.0, 24.0, 600),
        };
        let f = scale.factor();
        Self {
            px: (base_px * f).max(16.0),
            line_h: (base_line * f).max(20.0),
            weight,
        }
    }
}

pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 18.0;
pub const FOCUS_STROKE_PX: f32 = 2.0;

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub mode: ThemeMode,
    pub bg_canvas: [u8; 4],
    pub bg_surface: [u8; 4],
    pub bg_elevated: [u8; 4],
    pub bg_card: [u8; 4],
    pub bg_scrim: [u8; 4],
    pub border_subtle: [u8; 4],
    pub border_strong: [u8; 4],
    pub focus_ring: [u8; 4],
    pub focus_fill: [u8; 4],
    pub accent_solid: [u8; 4],
    pub text_primary: [u8; 4],
    pub text_secondary: [u8; 4],
    pub text_muted: [u8; 4],
    pub text_on_accent: [u8; 4],
    pub anki_new: [u8; 4],
    pub anki_learn: [u8; 4],
    pub anki_review: [u8; 4],
    pub cloze_bg: [u8; 4],
    pub cloze_text: [u8; 4],
    pub grade_again: [u8; 4],
    pub grade_again_bg: [u8; 4],
    pub grade_hard: [u8; 4],
    pub grade_hard_bg: [u8; 4],
    pub grade_good: [u8; 4],
    pub grade_good_bg: [u8; 4],
    pub grade_easy: [u8; 4],
    pub grade_easy_bg: [u8; 4],
    pub flags: [[u8; 4]; 7],
    pub status_ok: [u8; 4],
    pub status_warn: [u8; 4],
    pub status_error: [u8; 4],
    pub caption_bg: [u8; 4],
    pub caption_ink: [u8; 4],
    pub plot_grid: [u8; 4],
    pub plot_wash: [u8; 4],
    pub plot_line: [u8; 4],
    pub media_paper: [u8; 4],
    pub media_ink: [u8; 4],
    pub btn_x_blue: [u8; 4],
    pub btn_a_red: [u8; 4],
    pub btn_b_yellow: [u8; 4],
    pub btn_y_green: [u8; 4],
}

pub const fn hex_rgba(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}

impl ThemePalette {
    pub const fn for_mode(mode: ThemeMode) -> Self {
        Self::for_mode_and_accent(mode, AccentColor::Sage)
    }

    /// Returns the Light or Dark palette with the user's chosen AccentColor applied consistently
    /// across focus rings, tinted focus fills, solid accents, progress bars, and charts.
    pub const fn for_mode_and_accent(mode: ThemeMode, accent: AccentColor) -> Self {
        let mut p = match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
            ThemeMode::PureLight => {
                let mut b = Self::light();
                b.mode = ThemeMode::PureLight;
                b.bg_canvas = [0xF7, 0xF7, 0xF7, 0xFF];
                b.bg_surface = [0xFF, 0xFF, 0xFF, 0xFF];
                b.bg_elevated = [0xEE, 0xEE, 0xEE, 0xFF];
                b.bg_card = [0xFF, 0xFF, 0xFF, 0xFF];
                b.text_primary = [0x11, 0x11, 0x11, 0xFF];
                b
            }
            ThemeMode::TrueBlack => {
                let mut b = Self::dark();
                b.mode = ThemeMode::TrueBlack;
                b.bg_canvas = [0x00, 0x00, 0x00, 0xFF];
                b.bg_surface = [0x0D, 0x0D, 0x0D, 0xFF];
                b.bg_elevated = [0x18, 0x18, 0x18, 0xFF];
                b.bg_card = [0x08, 0x08, 0x08, 0xFF];
                b.text_primary = [0xF2, 0xF2, 0xF2, 0xFF];
                b
            }
        };
        let accent_mode = match mode {
            ThemeMode::Light | ThemeMode::PureLight => ThemeMode::Light,
            ThemeMode::Dark | ThemeMode::TrueBlack => ThemeMode::Dark,
        };
        let (ring, fill, solid, wash) = match (accent_mode, accent) {
            (_, AccentColor::Sage) => return p,
            (ThemeMode::Light, AccentColor::Ocean) => (
                hex_rgba(0x1E, 0x56, 0x8F, 0xFF),
                hex_rgba(0xDC, 0xE9, 0xF5, 0xFF),
                hex_rgba(0x1E, 0x56, 0x8F, 0xFF),
                hex_rgba(0xCF, 0xE2, 0xF3, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Ocean) => (
                hex_rgba(0x88, 0xC2, 0xF8, 0xFF),
                hex_rgba(0x28, 0x3D, 0x52, 0xFF),
                hex_rgba(0x96, 0xCA, 0xFA, 0xFF),
                hex_rgba(0x2B, 0x42, 0x59, 0xFF),
            ),
            (ThemeMode::Light, AccentColor::Indigo) => (
                hex_rgba(0x4F, 0x3D, 0x99, 0xFF),
                hex_rgba(0xE6, 0xE1, 0xF7, 0xFF),
                hex_rgba(0x4F, 0x3D, 0x99, 0xFF),
                hex_rgba(0xDC, 0xD6, 0xF3, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Indigo) => (
                hex_rgba(0xB8, 0xA8, 0xFA, 0xFF),
                hex_rgba(0x37, 0x30, 0x54, 0xFF),
                hex_rgba(0xC2, 0xB4, 0xFC, 0xFF),
                hex_rgba(0x3D, 0x35, 0x5E, 0xFF),
            ),
            (ThemeMode::Light, AccentColor::Amber) => (
                hex_rgba(0x96, 0x5B, 0x10, 0xFF),
                hex_rgba(0xF6, 0xEA, 0xD4, 0xFF),
                hex_rgba(0x96, 0x5B, 0x10, 0xFF),
                hex_rgba(0xF2, 0xE1, 0xC2, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Amber) => (
                hex_rgba(0xF5, 0xC6, 0x76, 0xFF),
                hex_rgba(0x48, 0x3B, 0x26, 0xFF),
                hex_rgba(0xF7, 0xCE, 0x86, 0xFF),
                hex_rgba(0x4F, 0x40, 0x29, 0xFF),
            ),
            (ThemeMode::Light, AccentColor::Crimson) => (
                hex_rgba(0x99, 0x36, 0x42, 0xFF),
                hex_rgba(0xF5, 0xDF, 0xE2, 0xFF),
                hex_rgba(0x99, 0x36, 0x42, 0xFF),
                hex_rgba(0xF0, 0xD3, 0xD7, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Crimson) => (
                hex_rgba(0xF4, 0x9A, 0xA4, 0xFF),
                hex_rgba(0x4A, 0x2C, 0x31, 0xFF),
                hex_rgba(0xF7, 0xAA, 0xB2, 0xFF),
                hex_rgba(0x52, 0x31, 0x36, 0xFF),
            ),
            (ThemeMode::Light, AccentColor::Teal) => (
                hex_rgba(0x16, 0x66, 0x6B, 0xFF),
                hex_rgba(0xD8, 0xEC, 0xED, 0xFF),
                hex_rgba(0x16, 0x66, 0x6B, 0xFF),
                hex_rgba(0xCC, 0xE5, 0xE7, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Teal) => (
                hex_rgba(0x7E, 0xD4, 0xD8, 0xFF),
                hex_rgba(0x26, 0x44, 0x47, 0xFF),
                hex_rgba(0x8E, 0xDC, 0xE0, 0xFF),
                hex_rgba(0x2B, 0x4B, 0x4E, 0xFF),
            ),
            (ThemeMode::Light, AccentColor::Slate) => (
                hex_rgba(0x36, 0x3D, 0x3B, 0xFF),
                hex_rgba(0xE4, 0xE6, 0xE2, 0xFF),
                hex_rgba(0x36, 0x3D, 0x3B, 0xFF),
                hex_rgba(0xDC, 0xDE, 0xDA, 0xFF),
            ),
            (ThemeMode::Dark, AccentColor::Slate) => (
                hex_rgba(0xCC, 0xD2, 0xCC, 0xFF),
                hex_rgba(0x38, 0x3D, 0x38, 0xFF),
                hex_rgba(0xD8, 0xDD, 0xD8, 0xFF),
                hex_rgba(0x3E, 0x43, 0x3E, 0xFF),
            ),
            _ => unreachable!(),
        };
        p.focus_ring = ring;
        p.focus_fill = fill;
        p.accent_solid = solid;
        p.plot_line = solid;
        p.plot_wash = wash;
        p
    }

    pub const fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            bg_canvas: hex_rgba(0xF8, 0xF6, 0xEF, 0xFF),
            bg_surface: hex_rgba(0xF1, 0xEF, 0xE6, 0xFF),
            bg_elevated: hex_rgba(0xFF, 0xFD, 0xF7, 0xFF),
            bg_card: hex_rgba(0xF8, 0xF6, 0xEF, 0xFF),
            bg_scrim: hex_rgba(0x15, 0x1B, 0x19, 0xA3),
            border_subtle: hex_rgba(0xDA, 0xD9, 0xCF, 0xFF),
            border_strong: hex_rgba(0x79, 0x7D, 0x72, 0xFF),
            focus_ring: hex_rgba(0x20, 0x60, 0x4E, 0xFF),
            focus_fill: hex_rgba(0xDC, 0xEB, 0xE0, 0xFF),
            accent_solid: hex_rgba(0x21, 0x5A, 0x48, 0xFF),
            text_primary: hex_rgba(0x22, 0x2F, 0x2B, 0xFF),
            text_secondary: hex_rgba(0x47, 0x56, 0x4F, 0xFF),
            text_muted: hex_rgba(0x56, 0x63, 0x5C, 0xFF),
            text_on_accent: hex_rgba(0xFF, 0xFD, 0xF6, 0xFF),
            anki_new: hex_rgba(0x30, 0x5C, 0x85, 0xFF),
            anki_learn: hex_rgba(0x91, 0x45, 0x27, 0xFF),
            anki_review: hex_rgba(0x21, 0x60, 0x49, 0xFF),
            cloze_bg: hex_rgba(0xF6, 0xE4, 0xC6, 0xFF),
            cloze_text: hex_rgba(0x80, 0x42, 0x16, 0xFF),
            grade_again: hex_rgba(0x91, 0x3D, 0x35, 0xFF),
            grade_again_bg: hex_rgba(0xF5, 0xE3, 0xDC, 0xFF),
            grade_hard: hex_rgba(0x75, 0x4B, 0x14, 0xFF),
            grade_hard_bg: hex_rgba(0xF4, 0xEA, 0xD4, 0xFF),
            grade_good: hex_rgba(0x1F, 0x59, 0x45, 0xFF),
            grade_good_bg: hex_rgba(0xDF, 0xED, 0xE0, 0xFF),
            grade_easy: hex_rgba(0x2D, 0x52, 0x7F, 0xFF),
            grade_easy_bg: hex_rgba(0xE1, 0xEA, 0xF4, 0xFF),
            flags: [
                hex_rgba(0xB2, 0x3C, 0x37, 0xFF),
                hex_rgba(0xA8, 0x51, 0x10, 0xFF),
                hex_rgba(0x36, 0x73, 0x45, 0xFF),
                hex_rgba(0x37, 0x5F, 0xAA, 0xFF),
                hex_rgba(0xB5, 0x35, 0x72, 0xFF),
                hex_rgba(0x08, 0x72, 0x6F, 0xFF),
                hex_rgba(0x75, 0x46, 0x9E, 0xFF),
            ],
            status_ok: hex_rgba(0x21, 0x60, 0x49, 0xFF),
            status_warn: hex_rgba(0x84, 0x4D, 0x15, 0xFF),
            status_error: hex_rgba(0x96, 0x3D, 0x37, 0xFF),
            caption_bg: [0x15, 0x1B, 0x19, 0xE8],
            caption_ink: [0xF8, 0xF6, 0xEF, 0xFF],
            plot_grid: hex_rgba(0xEB, 0xDD, 0xD1, 0xFF),
            plot_wash: hex_rgba(0xCF, 0xE6, 0xD9, 0xFF),
            plot_line: hex_rgba(0x20, 0x4E, 0x43, 0xFF),
            media_paper: hex_rgba(0xFD, 0xF9, 0xF1, 0xFF),
            media_ink: hex_rgba(0x20, 0x4E, 0x43, 0xFF),
            btn_x_blue: hex_rgba(0x26, 0x5C, 0x9A, 0xFF),
            btn_a_red: hex_rgba(0xA6, 0x3A, 0x33, 0xFF),
            btn_b_yellow: hex_rgba(0x9A, 0x6E, 0x10, 0xFF),
            btn_y_green: hex_rgba(0x25, 0x6D, 0x48, 0xFF),
        }
    }

    pub const fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            bg_canvas: hex_rgba(0x21, 0x24, 0x20, 0xFF),
            bg_surface: hex_rgba(0x2B, 0x2E, 0x29, 0xFF),
            bg_elevated: hex_rgba(0x32, 0x36, 0x2F, 0xFF),
            bg_card: hex_rgba(0x21, 0x24, 0x20, 0xFF),
            bg_scrim: hex_rgba(0x08, 0x0B, 0x09, 0xAD),
            border_subtle: hex_rgba(0x45, 0x4A, 0x41, 0xFF),
            border_strong: hex_rgba(0x9D, 0xA5, 0x98, 0xFF),
            focus_ring: hex_rgba(0xA2, 0xD5, 0xB8, 0xFF),
            focus_fill: hex_rgba(0x30, 0x4A, 0x40, 0xFF),
            accent_solid: hex_rgba(0xAD, 0xD9, 0xBF, 0xFF),
            text_primary: hex_rgba(0xF4, 0xF0, 0xE6, 0xFF),
            text_secondary: hex_rgba(0xD6, 0xD6, 0xCA, 0xFF),
            text_muted: hex_rgba(0xC2, 0xC7, 0xB9, 0xFF),
            text_on_accent: hex_rgba(0x18, 0x2C, 0x23, 0xFF),
            anki_new: hex_rgba(0x9C, 0xCD, 0xF7, 0xFF),
            anki_learn: hex_rgba(0xF9, 0xB4, 0x90, 0xFF),
            anki_review: hex_rgba(0xA4, 0xE0, 0xB9, 0xFF),
            cloze_bg: hex_rgba(0x54, 0x43, 0x2D, 0xFF),
            cloze_text: hex_rgba(0xFF, 0xDC, 0xAB, 0xFF),
            grade_again: hex_rgba(0xFF, 0xB6, 0xB0, 0xFF),
            grade_again_bg: hex_rgba(0x43, 0x2E, 0x2C, 0xFF),
            grade_hard: hex_rgba(0xFF, 0xDA, 0x98, 0xFF),
            grade_hard_bg: hex_rgba(0x43, 0x3B, 0x2A, 0xFF),
            grade_good: hex_rgba(0xB7, 0xEB, 0xC8, 0xFF),
            grade_good_bg: hex_rgba(0x2D, 0x44, 0x37, 0xFF),
            grade_easy: hex_rgba(0xBC, 0xD9, 0xFF, 0xFF),
            grade_easy_bg: hex_rgba(0x2C, 0x3C, 0x4D, 0xFF),
            flags: [
                hex_rgba(0xFD, 0x95, 0x8C, 0xFF),
                hex_rgba(0xFF, 0xB3, 0x72, 0xFF),
                hex_rgba(0xA7, 0xDC, 0x86, 0xFF),
                hex_rgba(0x9E, 0xC0, 0xFF, 0xFF),
                hex_rgba(0xF7, 0x9A, 0xC8, 0xFF),
                hex_rgba(0x78, 0xD6, 0xCC, 0xFF),
                hex_rgba(0xCD, 0xA6, 0xFC, 0xFF),
            ],
            status_ok: hex_rgba(0xA4, 0xE0, 0xB9, 0xFF),
            status_warn: hex_rgba(0xFF, 0xD0, 0x8C, 0xFF),
            status_error: hex_rgba(0xFF, 0xA8, 0x9D, 0xFF),
            caption_bg: [0x15, 0x1B, 0x19, 0xE8],
            caption_ink: [0xF8, 0xF6, 0xEF, 0xFF],
            plot_grid: hex_rgba(0x40, 0x3A, 0x34, 0xFF),
            plot_wash: hex_rgba(0x35, 0x4F, 0x44, 0xFF),
            plot_line: hex_rgba(0xB7, 0xDF, 0xCA, 0xFF),
            media_paper: hex_rgba(0xFD, 0xF9, 0xF1, 0xFF),
            media_ink: hex_rgba(0x20, 0x4E, 0x43, 0xFF),
            btn_x_blue: hex_rgba(0x78, 0xB4, 0xFA, 0xFF),
            btn_a_red: hex_rgba(0xF6, 0x8A, 0x82, 0xFF),
            btn_b_yellow: hex_rgba(0xF5, 0xCE, 0x68, 0xFF),
            btn_y_green: hex_rgba(0x82, 0xD6, 0xA0, 0xFF),
        }
    }
}
