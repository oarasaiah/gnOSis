#![allow(dead_code)]
//! Modular App Registry, Home layout persistence, and measured responsive grid calculator (§05, §07, P1 07, P1 10).

use serde::{Deserialize, Serialize};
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
    pub hero_rect: DirtyRect,
    pub tile_rects: Vec<DirtyRect>,
}

pub fn compute_home_layout(w: u32, h: u32, tile_count: usize) -> HomeLayout {
    let compact = w < 640 || h < 420;
    let margin = if compact { 12u32 } else { 48u32 };
    let gap = if compact { 8u32 } else { 16u32 };
    let avail_w = w.saturating_sub(margin * 2).max(120);
    let min_tile_w = if compact { 136u32 } else { 200u32 };
    let cols = (((avail_w + gap) / (min_tile_w + gap)).clamp(1, 4)) as usize;

    let hero_y = if compact { 44u32 } else { 144u32 };
    let hero_h = if compact { 48u32 } else { 152u32 };
    let hero_rect = DirtyRect {
        x: margin,
        y: hero_y,
        w: avail_w,
        h: hero_h,
    };

    let grid_y = hero_y + hero_h + if compact { 14 } else { 80 };
    let tile_w = (avail_w.saturating_sub(gap * (cols as u32).saturating_sub(1))) / (cols as u32).max(1);
    let tile_h = if compact { 44u32 } else { 134u32 };

    let mut tile_rects = Vec::with_capacity(tile_count);
    for i in 0..tile_count {
        let col = (i % cols) as u32;
        let row = (i / cols) as u32;
        let x = margin + col * (tile_w + gap);
        let y = grid_y + row * (tile_h + gap);
        tile_rects.push(DirtyRect {
            x,
            y,
            w: tile_w.max(40),
            h: tile_h,
        });
    }

    HomeLayout {
        cols,
        compact,
        hero_rect,
        tile_rects,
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
}
