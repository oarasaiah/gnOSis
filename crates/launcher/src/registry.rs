#![allow(dead_code)]
//! Modular App Registry, Home layout persistence, and measured responsive grid calculator (§05, §07, P1 07, P1 10).

use serde::{Deserialize, Serialize};
use ultrax_ui::theme::{TextScale, TypeMetrics, TypeRole};
use ultrax_ui::DirtyRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppId {
    Anki,
    Slides,
    Media,
    Notebooks,
    Reader,
    Inbox,
    Files,
    YouTube,
    Settings,
}

impl AppId {
    pub const ALL: [AppId; 9] = [
        AppId::Anki,
        AppId::Slides,
        AppId::Media,
        AppId::Notebooks,
        AppId::Reader,
        AppId::Inbox,
        AppId::Files,
        AppId::YouTube,
        AppId::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AppId::Anki => "Anki",
            AppId::Slides => "Slides",
            AppId::Media => "Media",
            AppId::Notebooks => "Notebooks",
            AppId::Reader => "Reader",
            AppId::Inbox => "Inbox",
            AppId::Files => "Files",
            AppId::YouTube => "YouTube",
            AppId::Settings => "Settings",
        }
    }

    /// Every icon name is verified against `crates/ui/src/icons.rs` by unit test!
    pub fn icon(self) -> &'static str {
        match self {
            AppId::Anki => "decks",
            AppId::Slides => "file",
            AppId::Media => "audio",
            AppId::Notebooks => "book",
            AppId::Reader => "bookmark",
            AppId::Inbox => "download",
            AppId::Files => "folder",
            AppId::YouTube => "play",
            AppId::Settings => "settings",
        }
    }

    pub fn is_system_core(self) -> bool {
        matches!(self, AppId::Files | AppId::Settings)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModuleState {
    Disabled,
    EnabledUnloaded,
    Opening,
    Focused,
    BackgroundAudio,
    Closed,
}

#[derive(Debug, Clone)]
pub struct AppManifest {
    pub id: AppId,
    pub version: &'static str,
    pub optional: bool,
    pub estimated_peak_mib: u16,
    pub state: ModuleState,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppRegistryConfig {
    pub pinned_order: Vec<AppId>,
    pub disabled_apps: Vec<AppId>,
    pub privacy_hide_continue: bool,
}

impl Default for AppRegistryConfig {
    fn default() -> Self {
        // 8 usable, functional tiles on Home (clean 4x2 grid on 1024x768).
        // YouTube is optional and disabled by default until enabled in Settings -> Apps.
        Self {
            pinned_order: vec![
                AppId::Anki,
                AppId::Slides,
                AppId::Media,
                AppId::Notebooks,
                AppId::Reader,
                AppId::Inbox,
                AppId::Files,
                AppId::Settings,
            ],
            disabled_apps: vec![AppId::YouTube],
            privacy_hide_continue: false,
        }
    }
}

pub struct AppRegistry {
    pub manifests: Vec<AppManifest>,
    pub config: AppRegistryConfig,
}

impl AppRegistry {
    pub fn from_config(mut cfg: AppRegistryConfig) -> Self {
        // Auto-upgrade saved configs that don't yet include Inbox (unless disabled)
        if !cfg.pinned_order.contains(&AppId::Inbox) && !cfg.disabled_apps.contains(&AppId::Inbox) {
            if let Some(pos) = cfg.pinned_order.iter().position(|x| *x == AppId::Files) {
                cfg.pinned_order.insert(pos, AppId::Inbox);
            } else {
                cfg.pinned_order.push(AppId::Inbox);
            }
        }
        let mut manifests = Vec::new();
        for id in AppId::ALL {
            let disabled = !id.is_system_core() && cfg.disabled_apps.contains(&id);
            let pinned = !disabled && cfg.pinned_order.contains(&id);
            manifests.push(AppManifest {
                id,
                version: "0.2.0-alpha",
                optional: !id.is_system_core(),
                estimated_peak_mib: match id {
                    AppId::Anki => 40,
                    AppId::Slides => 55,
                    AppId::Media => 60,
                    AppId::Notebooks => 20,
                    AppId::Reader => 25,
                    AppId::Inbox => 8,
                    AppId::Files => 10,
                    AppId::YouTube => 90,
                    AppId::Settings => 10,
                },
                state: if disabled {
                    ModuleState::Disabled
                } else {
                    ModuleState::EnabledUnloaded
                },
                pinned,
            });
        }
        Self {
            manifests,
            config: cfg,
        }
    }

    pub fn is_enabled(&self, id: AppId) -> bool {
        self.manifests
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.state != ModuleState::Disabled)
            .unwrap_or(false)
    }

    pub fn home_tiles(&self) -> Vec<AppId> {
        let mut out = Vec::new();
        for id in &self.config.pinned_order {
            if self.is_enabled(*id) && !out.contains(id) {
                out.push(*id);
            }
        }
        if out.is_empty() {
            out.push(AppId::Files);
            out.push(AppId::Settings);
        }
        out
    }

    pub fn disable_app(&mut self, id: AppId) -> Result<(), String> {
        if id.is_system_core() {
            return Err(format!("{} is a core system app and cannot be disabled", id.label()));
        }
        if let Some(m) = self.manifests.iter_mut().find(|m| m.id == id) {
            m.state = ModuleState::Disabled;
            m.pinned = false;
        }
        if !self.config.disabled_apps.contains(&id) {
            self.config.disabled_apps.push(id);
        }
        Ok(())
    }

    pub fn enable_app(&mut self, id: AppId) {
        self.config.disabled_apps.retain(|x| *x != id);
        if let Some(m) = self.manifests.iter_mut().find(|m| m.id == id) {
            if m.state == ModuleState::Disabled {
                m.state = ModuleState::EnabledUnloaded;
            }
            m.pinned = true;
        }
        if !self.config.pinned_order.contains(&id) {
            if let Some(pos) = self.config.pinned_order.iter().position(|x| *x == AppId::Settings) {
                self.config.pinned_order.insert(pos, id);
            } else {
                self.config.pinned_order.push(id);
            }
        }
    }

    pub fn toggle_app(&mut self, id: AppId) -> Result<bool, String> {
        if self.is_enabled(id) {
            self.disable_app(id)?;
            Ok(false)
        } else {
            self.enable_app(id);
            Ok(true)
        }
    }

    pub fn move_pinned(&mut self, id: AppId, delta: isize) -> bool {
        let Some(idx) = self.config.pinned_order.iter().position(|x| *x == id) else {
            return false;
        };
        let len = self.config.pinned_order.len() as isize;
        let next = (idx as isize + delta).clamp(0, len - 1) as usize;
        if next == idx {
            return false;
        }
        let item = self.config.pinned_order.remove(idx);
        self.config.pinned_order.insert(next, item);
        true
    }

    pub fn reset_order(&mut self) {
        let disabled = self.config.disabled_apps.clone();
        self.config = AppRegistryConfig::default();
        self.config.disabled_apps = disabled;
    }
}

#[derive(Debug, Clone)]
pub struct HomeLayout {
    pub cols: usize,
    pub compact: bool,
    pub show_hero: bool,
    pub heading_y: Option<u32>,
    pub hero_rect: DirtyRect,
    pub apps_label_y: Option<u32>,
    pub grid_top_y: u32,
    pub tile_h: u32,
    pub total_rows: usize,
    pub visible_rows: usize,
    pub scroll_row: usize,
    pub tile_rects: Vec<DirtyRect>,
    pub visible_tiles: Vec<(usize, DirtyRect)>,
}

pub fn compute_home_layout(w: u32, h: u32, tile_count: usize) -> HomeLayout {
    compute_home_layout_for(w, h, tile_count, true, TextScale::Default, None)
}

pub fn compute_home_layout_for(
    w: u32,
    h: u32,
    tile_count: usize,
    show_hero: bool,
    text_scale: TextScale,
    focused_tile_idx: Option<usize>,
) -> HomeLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let pr = TypeMetrics::for_role(TypeRole::Prompt, text_scale);
    let lb = TypeMetrics::for_role(TypeRole::Label, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let compact = w < 640 || h < 520;
    let margin = if compact {
        if w <= 360 { 10u32 } else { 14u32 }
    } else if w < 800 {
        28u32
    } else {
        48u32
    };
    let gap = if compact {
        if h <= 280 { 6u32 } else { 8u32 }
    } else {
        12u32
    };
    let bottom_pad = if compact { 6u32 } else { 14u32 };
    let avail_w = w.saturating_sub(margin.saturating_mul(2)).max(w.min(120)).max(1);
    let min_tile_w = if compact { 132u32 } else { 190u32 };
    let cols = (((avail_w + gap) / (min_tile_w + gap)).clamp(1, 4)) as usize;
    let total_rows = if tile_count == 0 {
        0
    } else {
        (tile_count + cols - 1) / cols
    };

    let status_h = if w < 520 || h < 360 {
        30u32
    } else {
        (16 + mt.line_h.ceil() as u32).clamp(42, 52)
    };
    let mut cursor = status_h;

    let heading_y = if h >= 360 {
        if compact {
            let hy = cursor + 2;
            let hh = (hd.line_h * 0.68).ceil().clamp(26.0, 38.0) as u32;
            cursor = hy + hh + 6;
            Some(hy)
        } else {
            let hy = cursor;
            let hh = hd.line_h.ceil() as u32;
            cursor = hy + hh + 6;
            Some(hy)
        }
    } else {
        cursor += 4;
        None
    };

    let hero_rect = if show_hero {
        let hero_h = if !compact {
            let title_line_h = (pr.line_h * 0.78).ceil();
            let needed = (mt.line_h * 2.0 + title_line_h + 26.0).ceil();
            needed.clamp(116.0, 142.0) as u32
        } else if h <= 260 {
            52u32
        } else if h <= 360 {
            58u32
        } else {
            (mt.line_h * 2.0 + 18.0).round().clamp(64.0, 96.0) as u32
        };
        let rect = DirtyRect {
            x: margin,
            y: cursor,
            w: avail_w,
            h: hero_h,
        };
        cursor = rect.y + rect.h + if compact { 8 } else { 10 };
        rect
    } else {
        DirtyRect {
            x: margin,
            y: cursor,
            w: 0,
            h: 0,
        }
    };

    let apps_label_y = if !compact || h >= 520 {
        let ay = cursor;
        cursor += lb.line_h.ceil().min(40.0) as u32 + 4;
        Some(ay)
    } else {
        None
    };

    let grid_top_y = cursor;
    let avail_grid_h = h.saturating_sub(grid_top_y + bottom_pad).max(32);

    let (min_tile_h, max_tile_h) = if !compact {
        let lbl_h = lb.line_h.min(36.0).ceil() as u32;
        ((32 + 8 + lbl_h + 22).max(96), 142u32)
    } else if h <= 260 {
        (38u32, 48u32)
    } else if h <= 360 {
        (44u32, 54u32)
    } else {
        ((mt.line_h.ceil() as u32 + 16).clamp(44, 68), 96u32)
    };

    let (tile_h, visible_rows, scroll_row) = if total_rows == 0 {
        (min_tile_h, 0, 0)
    } else {
        let needed_gaps = gap.saturating_mul((total_rows as u32).saturating_sub(1));
        let fit_h = avail_grid_h.saturating_sub(needed_gaps) / (total_rows as u32);
        if fit_h >= min_tile_h {
            (fit_h.min(max_tile_h), total_rows, 0)
        } else {
            let th = min_tile_h.min(avail_grid_h).max(28);
            let step = th + gap;
            let vis = (((avail_grid_h + gap) / step.max(1)).max(1) as usize).min(total_rows);
            let focused_row = focused_tile_idx
                .map(|ti| ti.min(tile_count.saturating_sub(1)) / cols)
                .unwrap_or(0);
            let sr = if focused_row >= vis {
                (focused_row + 1 - vis).min(total_rows.saturating_sub(vis))
            } else {
                0
            };
            (th, vis, sr)
        }
    };

    let tile_w = (avail_w.saturating_sub(gap * (cols as u32).saturating_sub(1))) / (cols as u32).max(1);
    let mut tile_rects = Vec::with_capacity(tile_count);
    let mut visible_tiles = Vec::with_capacity(tile_count);
    for i in 0..tile_count {
        let col = (i % cols) as u32;
        let row = i / cols;
        let x = margin + col * (tile_w + gap);
        let virt_y = grid_top_y + (row as u32) * (tile_h + gap);
        let tw = tile_w.max(40).min(w.saturating_sub(x).max(1));
        tile_rects.push(DirtyRect {
            x,
            y: virt_y,
            w: tw,
            h: tile_h,
        });
        if row >= scroll_row && row < scroll_row + visible_rows {
            let vis_r = (row - scroll_row) as u32;
            let y = grid_top_y + vis_r * (tile_h + gap);
            visible_tiles.push((
                i,
                DirtyRect {
                    x,
                    y,
                    w: tw,
                    h: tile_h,
                },
            ));
        }
    }

    HomeLayout {
        cols,
        compact,
        show_hero,
        heading_y,
        hero_rect,
        apps_label_y,
        grid_top_y,
        tile_h,
        total_rows,
        visible_rows,
        scroll_row,
        tile_rects,
        visible_tiles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_id_icon_exists_in_ui_icon_pack() {
        for id in AppId::ALL {
            assert!(
                ultrax_ui::icons::icon_svg(id.icon()).is_some(),
                "AppId::{id:?} uses nonexistent icon '{}'",
                id.icon()
            );
        }
    }

    #[test]
    fn responsive_home_layout_valid_across_all_9_coverage_resolutions() {
        let sizes = [
            (320, 240),
            (480, 320),
            (480, 480),
            (640, 480),
            (720, 720),
            (800, 480),
            (1024, 768),
            (1280, 720),
            (480, 800),
        ];
        for (w, h) in sizes {
            let lay = compute_home_layout(w, h, 8);
            assert!(lay.cols >= 1 && lay.cols <= 4, "bad cols for {w}x{h}");
            assert!(lay.hero_rect.w > 0 && lay.hero_rect.h > 0);
            assert!(lay.hero_rect.x + lay.hero_rect.w <= w);
            for r in &lay.tile_rects {
                assert!(r.w > 0 && r.h > 0);
                assert!(r.x + r.w <= w, "tile overflowed width on {w}x{h}: {r:?}");
            }
        }
    }

    #[test]
    fn disabling_anki_and_youtube_removes_them_from_home_and_reenables_offline() {
        let mut reg = AppRegistry::from_config(AppRegistryConfig::default());
        assert_eq!(reg.home_tiles().len(), 8);
        assert!(!reg.is_enabled(AppId::YouTube));
        assert!(!reg.home_tiles().contains(&AppId::YouTube));
        reg.disable_app(AppId::Anki).unwrap();
        assert!(!reg.is_enabled(AppId::Anki));
        assert!(!reg.home_tiles().contains(&AppId::Anki));
        assert!(reg.disable_app(AppId::Settings).is_err());
        reg.enable_app(AppId::Anki);
        assert!(reg.is_enabled(AppId::Anki));
        assert!(reg.home_tiles().contains(&AppId::Anki));
    }

    #[test]
    fn home_layout_fits_nine_apps_and_continue_on_1024x768_large() {
        let lay = compute_home_layout_for(1024, 768, 9, true, TextScale::Large, Some(8));
        assert!(lay.show_hero);
        assert!(!lay.compact);
        assert_eq!(lay.scroll_row, 0, "all 9 apps + Continue must fit without scrolling on 1024x768 Large");
        assert_eq!(lay.visible_tiles.len(), 9);
        assert!(lay.hero_rect.w > 0 && lay.hero_rect.h > 0);
        assert!(lay.hero_rect.x + lay.hero_rect.w <= 1024);
        assert!(lay.hero_rect.y + lay.hero_rect.h <= lay.grid_top_y);
        for (idx_a, ra) in &lay.visible_tiles {
            assert!(ra.w > 0 && ra.h > 0);
            assert!(ra.x + ra.w <= 1024, "tile {idx_a} overflowed width: {ra:?}");
            assert!(ra.y >= lay.grid_top_y, "tile {idx_a} overlapped hero/header: {ra:?}");
            assert!(ra.y + ra.h <= 768, "tile {idx_a} overflowed height: {ra:?}");
            for (idx_b, rb) in &lay.visible_tiles {
                if idx_a < idx_b {
                    let sep_x = ra.x + ra.w <= rb.x || rb.x + rb.w <= ra.x;
                    let sep_y = ra.y + ra.h <= rb.y || rb.y + rb.h <= ra.y;
                    assert!(sep_x || sep_y, "tiles {idx_a} and {idx_b} overlapped: {ra:?} vs {rb:?}");
                }
            }
        }
    }

    #[test]
    fn compact_home_layout_scrolls_with_focus_without_overlapping_hero() {
        let compact_sizes = [(320, 240), (480, 320), (480, 480), (480, 800)];
        let scales = [TextScale::Small, TextScale::Default, TextScale::Large];
        for (w, h) in compact_sizes {
            for scale in scales {
                for show_hero in [true, false] {
                    for focus_tile in 0..9usize {
                        let lay = compute_home_layout_for(w, h, 9, show_hero, scale, Some(focus_tile));
                        if show_hero {
                            assert!(lay.hero_rect.w > 0 && lay.hero_rect.h > 0);
                            assert!(lay.hero_rect.x + lay.hero_rect.w <= w);
                            assert!(lay.grid_top_y >= lay.hero_rect.y + lay.hero_rect.h);
                        } else {
                            assert_eq!(lay.hero_rect.h, 0);
                            assert_eq!(lay.hero_rect.w, 0);
                        }
                        assert!(
                            lay.visible_tiles.iter().any(|(idx, _)| *idx == focus_tile),
                            "focused tile {focus_tile} not visible on {w}x{h} {scale:?} show_hero={show_hero}"
                        );
                        for (idx, r) in &lay.visible_tiles {
                            assert!(r.x + r.w <= w, "tile {idx} width overflow on {w}x{h}: {r:?}");
                            assert!(r.y + r.h <= h, "tile {idx} height overflow on {w}x{h}: {r:?}");
                            assert!(
                                r.y >= lay.grid_top_y,
                                "tile {idx} drew above grid_top_y ({}) on {w}x{h}: {r:?}",
                                lay.grid_top_y
                            );
                            if show_hero {
                                assert!(
                                    r.y >= lay.hero_rect.y + lay.hero_rect.h,
                                    "tile {idx} overlapped hero on {w}x{h}: tile={r:?}, hero={:?}",
                                    lay.hero_rect
                                );
                            }
                        }
                    }
                }
            }
        }
        // Specifically verify scrolling engages on 320x240 when focusing the last of 9 apps
        let tiny = compute_home_layout_for(320, 240, 9, true, TextScale::Large, Some(8));
        assert!(tiny.scroll_row > 0, "expected scrolling on 320x240 for tile 8");
        assert!(tiny.visible_tiles.iter().any(|(idx, _)| *idx == 8));
    }
}
