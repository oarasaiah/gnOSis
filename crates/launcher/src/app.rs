//! Unified backend-driven StudyOS multi-activity shell implementing the Warm Paper /
//! Low-Glare Charcoal design system (`assets/design/tokens.json`), 42 embedded SVG icons,
//! Atkinson Hyperlegible Next + DejaVu fallback typography, real Anki 26.11 FSRS intervals,
//! hierarchical deck tree, student stats, and handheld-ergonomic overlays.

use std::path::{Path, PathBuf};
use std::time::Instant;

use ultrax_anki_adapter::{
    CardId, DeckId, DeckRow, DueCounts, PresentedCard, StudentStats, StudyBackend, StudyClock,
    StudyGrade,
};
use ultrax_platform::{LinuxPlatform, Platform};
use ultrax_shared_study::BoundedByteCache;
use ultrax_telemetry::{sample_system_telemetry, SystemTelemetrySnapshot};
use ultrax_ui::icons::IconCache;
use ultrax_ui::theme::{
    MotionPolicy, TextScale, ThemeMode, ThemePalette, TypeMetrics, TypeRole, FOCUS_STROKE_PX,
    RADIUS_LG, RADIUS_MD, RADIUS_SM,
};
use ultrax_ui::{DirtyRect, Framebuffer, TextAlign, TrueTypeRenderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Home,
    AnkiReview,
    DeckSelect,
    Slides,
    Stats,
    PowerHud,
    Settings,
}

impl Activity {
    pub fn label(self) -> &'static str {
        match self {
            Activity::Home => "Home",
            Activity::AnkiReview => "Anki",
            Activity::DeckSelect => "Decks",
            Activity::Slides => "Slides",
            Activity::Stats => "Study stats",
            Activity::PowerHud => "Power & diagnostics",
            Activity::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPowerRequest {
    Reboot,
    PowerOff,
}

#[derive(Debug, Clone)]
struct PersistedSettings {
    theme_mode: String,
    text_scale: String,
    motion_policy: String,
    brightness_pct: u8,
    volume_pct: u8,
    wifi_enabled: bool,
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            theme_mode: "light".into(),
            text_scale: "default".into(),
            motion_policy: "standard".into(),
            brightness_pct: 65,
            volume_pct: 45,
            wifi_enabled: false,
        }
    }
}

impl PersistedSettings {
    fn load(path: &Path) -> Self {
        let mut out = Self::default();
        let Ok(raw) = std::fs::read_to_string(path) else {
            return out;
        };
        for line in raw.lines() {
            let l = line.trim().trim_end_matches(',');
            let Some((k, v)) = l.split_once(':') else { continue };
            let key = k.trim().trim_matches('"');
            let val = v.trim().trim_matches('"');
            match key {
                "theme_mode" => out.theme_mode = val.to_string(),
                "text_scale" => out.text_scale = val.to_string(),
                "motion_policy" => out.motion_policy = val.to_string(),
                "brightness_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        out.brightness_pct = n;
                    }
                }
                "volume_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        out.volume_pct = n;
                    }
                }
                "wifi_enabled" => out.wifi_enabled = val == "true",
                _ => {}
            }
        }
        out
    }

    fn save_atomic(&self, path: &Path) {
        let json = format!(
            "{{\n  \"theme_mode\": \"{}\",\n  \"text_scale\": \"{}\",\n  \"motion_policy\": \"{}\",\n  \"brightness_pct\": {},\n  \"volume_pct\": {},\n  \"wifi_enabled\": {}\n}}\n",
            self.theme_mode,
            self.text_scale,
            self.motion_policy,
            self.brightness_pct,
            self.volume_pct,
            self.wifi_enabled
        );
        let tmp = path.with_extension("json.tmp");
        if let Ok(mut f) = std::fs::File::create(&tmp) {
            use std::io::Write;
            if f.write_all(json.as_bytes()).is_ok() && f.sync_all().is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    fn to_theme_mode(&self) -> ThemeMode {
        match self.theme_mode.as_str() {
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::Light,
        }
    }

    fn to_text_scale(&self) -> TextScale {
        match self.text_scale.as_str() {
            "small" => TextScale::Small,
            "large" => TextScale::Large,
            _ => TextScale::Default,
        }
    }

    fn to_motion_policy(&self) -> MotionPolicy {
        match self.motion_policy.as_str() {
            "reduced" => MotionPolicy::Reduced,
            "off" => MotionPolicy::Off,
            _ => MotionPolicy::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    CardActions,
    FlagPicker,
    QuickSwitcher,
    QuickControls,
    ClockRecovery,
    PowerConfirm,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    SwitchActivity(Activity),
    NavUp,
    NavDown,
    NavLeft,
    NavRight,
    Confirm,
    Back,
    Reveal,
    Grade(StudyGrade),
    Undo,
    Flag(u32),
    Suspend,
    SuspendNote,
    Bury,
    ScrollUp,
    ScrollDown,
    PanLeft,
    PanRight,
    ToggleZoom,
    ToggleHints,
    NextDeck,
    ToggleActions,
    ToggleSwitcher,
    ToggleQuickControls,
    ToggleTheme,
    CycleTextScale,
    CycleMotion,
    AdjustBrightness(i32),
    AdjustVolume(i32),
    ToggleWifi,
    RecoverClock(i64),
    OpenPowerMenu,
}

#[derive(Debug, Clone)]
pub struct ActionOutcome {
    pub ok: bool,
    pub message: String,
    pub latency_us: u64,
    pub active_card_id: Option<i64>,
    pub revealed: bool,
}

const HOME_APPS: &[(&str, &str)] = &[
    ("Anki", "decks"),
    ("Slides", "file"),
    ("Lectures", "audio"),
    ("NotebookLM", "book"),
    ("YouTube", "play"),
    ("Quizlet", "card"),
    ("Files", "download"),
    ("Settings", "settings"),
];

const FLAG_NAMES: &[&str] = &[
    "Red", "Orange", "Green", "Blue", "Pink", "Turquoise", "Purple",
];

pub struct StudyApp {
    pub activity: Activity,
    pub overlay: Overlay,
    pub theme_mode: ThemeMode,
    pub text_scale: TextScale,
    pub motion_policy: MotionPolicy,
    pub backend: StudyBackend,
    pub clock: Box<dyn StudyClock>,
    pub platform: LinuxPlatform,
    pub media_dir: PathBuf,
    pub settings_path: PathBuf,
    pub decks: Vec<(DeckId, String)>,
    pub deck_rows: Vec<DeckRow>,
    pub selected_deck_idx: usize,
    pub home_focus_idx: usize,
    pub settings_idx: usize,
    pub overlay_idx: usize,
    pub pending_power: Option<SystemPowerRequest>,
    pub brightness_pct: u8,
    pub volume_pct: u8,
    pub wifi_enabled: bool,
    pub current_card: Option<PresentedCard>,
    pub presented_card_id: Option<CardId>,
    pub clock_recovery_unix: i64,
    pub manual_clock_anchor: Option<(i64, u64)>,
    pub cached_due: DueCounts,
    pub cached_stats: StudentStats,
    pub cached_doc: Option<ultrax_render::LayoutDocument>,
    pub media_cache: BoundedByteCache<(u32, u32, Vec<u8>)>,
    pub icon_cache: IconCache,
    pub slides: crate::slides::SlidesState,
    pub revealed: bool,
    pub scroll_y: i32,
    pub pan_x: i32,
    pub zoom: f32,
    pub hints_expanded: bool,
    pub status_msg: String,
    pub toast: Option<String>,
    pub last_action_us: u64,
    pub latencies_us: Vec<u64>,
    pub review_start: Instant,
    pub last_telemetry: SystemTelemetrySnapshot,
    pub fb: Framebuffer,
    pub tt: TrueTypeRenderer,
}

impl StudyApp {
    pub fn open(col_dir: &Path, clock: Box<dyn StudyClock>) -> Result<Self, String> {
        Self::open_with_size(col_dir, clock, 1024, 768)
    }

    pub fn open_with_size(
        col_dir: &Path,
        clock: Box<dyn StudyClock>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let col_path = col_dir.join("collection.anki2");
        let ckpt_path = col_dir.join("clock.ckpt");
        let media_dir = col_dir.join("collection.media");
        let settings_path = col_dir.join("settings.json");
        let saved = PersistedSettings::load(&settings_path);
        let init_brightness = saved.brightness_pct.clamp(5, 100);
        let init_volume = saved.volume_pct.min(100);
        let _ = ultrax_platform::power::SysfsPowerControl::system_default()
            .set_backlight_pct(init_brightness);
        let platform = LinuxPlatform::detect();
        let mut backend = StudyBackend::open_with_wall_hint(
            &col_path,
            &ckpt_path,
            clock.mono_secs(),
            Some(clock.wall_unix_secs()),
        )?;
        let decks = backend.list_decks().unwrap_or_default();
        let deck_rows = backend.deck_tree_rows().unwrap_or_default();
        let current_card = backend.peek_current_card()?;
        let cached_due = backend.due_counts().unwrap_or(DueCounts {
            new_count: 0,
            learning_count: 0,
            review_count: 0,
        });
        let cached_stats = backend.student_stats(clock.wall_unix_secs());
        let status_msg = match &current_card {
            Some(c) => format!("Loaded deck '{}' — Card #{}", c.deck_name, c.card_id.0),
            None => "Collection open — no due cards in current deck".to_string(),
        };
        let mut app = Self {
            activity: Activity::AnkiReview,
            overlay: Overlay::None,
            theme_mode: saved.to_theme_mode(),
            text_scale: saved.to_text_scale(),
            motion_policy: saved.to_motion_policy(),
            backend,
            clock,
            platform,
            media_dir,
            settings_path,
            decks,
            deck_rows,
            selected_deck_idx: 0,
            home_focus_idx: 0,
            settings_idx: 0,
            overlay_idx: 0,
            pending_power: None,
            brightness_pct: init_brightness,
            volume_pct: init_volume,
            wifi_enabled: saved.wifi_enabled,
            current_card,
            presented_card_id: None,
            clock_recovery_unix: 1_770_000_000,
            manual_clock_anchor: None,
            cached_due,
            cached_stats,
            cached_doc: None,
            media_cache: BoundedByteCache::new(16 * 1024 * 1024),
            icon_cache: IconCache::new(),
            slides: crate::slides::SlidesState::new(col_dir.join("Slides"), col_dir.join("slides_state.json")),
            revealed: false,
            scroll_y: 0,
            pan_x: 0,
            zoom: 1.0,
            hints_expanded: false,
            status_msg,
            toast: None,
            last_action_us: 0,
            latencies_us: Vec::new(),
            review_start: Instant::now(),
            last_telemetry: sample_system_telemetry(),
            fb: Framebuffer::with_size(width, height),
            tt: TrueTypeRenderer::load_default(),
        };
        app.rebuild_cached_doc();
        app.render_frame();
        Ok(app)
    }

    fn effective_wall_secs(&self) -> i64 {
        match self.manual_clock_anchor {
            Some((base_wall, base_mono)) => {
                base_wall.saturating_add(self.clock.mono_secs().saturating_sub(base_mono) as i64)
            }
            None => self.clock.wall_unix_secs(),
        }
    }


    pub fn save_settings(&self) {
        let ps = PersistedSettings {
            theme_mode: match self.theme_mode {
                ThemeMode::Light => "light".into(),
                ThemeMode::Dark => "dark".into(),
            },
            text_scale: match self.text_scale {
                TextScale::Small => "small".into(),
                TextScale::Default => "default".into(),
                TextScale::Large => "large".into(),
            },
            motion_policy: match self.motion_policy {
                MotionPolicy::Standard => "standard".into(),
                MotionPolicy::Reduced => "reduced".into(),
                MotionPolicy::Off => "off".into(),
            },
            brightness_pct: self.brightness_pct,
            volume_pct: self.volume_pct,
            wifi_enabled: self.wifi_enabled,
        };
        ps.save_atomic(&self.settings_path);
    }

    fn toggle_wifi_checked(&mut self) -> Result<String, String> {
        let target = !self.wifi_enabled;
        match ultrax_platform::power::SysfsPowerControl::system_default()
            .set_wifi_soft_block(!target)
        {
            Ok(n) if n > 0 => {
                self.wifi_enabled = target;
                self.save_settings();
                Ok(if target { "Wi-Fi on".into() } else { "Offline".into() })
            }
            Ok(_) => {
                self.wifi_enabled = false;
                Err("No Wi-Fi rfkill device detected".into())
            }
            Err(e) => Err(format!("Wi-Fi toggle failed: {e}")),
        }
    }

    fn transition_activity(&mut self, next: Activity) {
        if self.activity == Activity::AnkiReview && next != Activity::AnkiReview {
            self.revealed = false;
            self.presented_card_id = None;
            self.rebuild_cached_doc();
        }
        self.activity = next;
        match next {
            Activity::PowerHud => self.last_telemetry = sample_system_telemetry(),
            Activity::Stats => self.cached_stats = self.backend.student_stats(self.effective_wall_secs()),
            Activity::DeckSelect => self.deck_rows = self.backend.deck_tree_rows().unwrap_or_default(),
            _ => {}
        }
    }

    fn rebuild_cached_doc(&mut self) {
        self.cached_doc = self.current_card.as_ref().map(|card| {
            let html = if self.revealed {
                &card.answer_html
            } else {
                &card.question_html
            };
            ultrax_render::parse_html_document(html, &card.css, self.hints_expanded)
        });
    }

    pub fn refresh_current_card(&mut self) -> Result<(), String> {
        self.current_card = self.backend.peek_current_card()?;
        self.cached_due = self.backend.due_counts().unwrap_or(self.cached_due.clone());
        self.deck_rows = self.backend.deck_tree_rows().unwrap_or_default();
        self.cached_stats = self.backend.student_stats(self.effective_wall_secs());
        self.revealed = false;
        self.presented_card_id = None;
        self.scroll_y = 0;
        self.pan_x = 0;
        self.zoom = 1.0;
        self.hints_expanded = false;
        self.review_start = Instant::now();
        self.rebuild_cached_doc();
        Ok(())
    }

    pub fn handle_action(&mut self, action: AppAction) -> ActionOutcome {
        let t0 = Instant::now();
        self.toast = None;

        // Global overlay toggles & appearance shortcuts always work
        let res: Result<String, String> = match action {
            AppAction::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggle();
                self.save_settings();
                Ok(format!("Theme: {}", self.theme_mode.label()))
            }
            AppAction::CycleTextScale => {
                self.text_scale = self.text_scale.next();
                self.save_settings();
                Ok(format!("Text size: {}", self.text_scale.label()))
            }
            AppAction::CycleMotion => {
                self.motion_policy = self.motion_policy.next();
                self.save_settings();
                Ok(format!("Motion: {}", self.motion_policy.label()))
            }
            AppAction::ToggleActions if self.activity == Activity::Slides && self.slides.open_doc.is_some() => {
                self.slides.cycle_zoom()
            }
            AppAction::ToggleActions => {
                if self.activity != Activity::AnkiReview {
                    Err("Card actions are only available while reviewing a card".into())
                } else {
                    self.overlay = if self.overlay == Overlay::CardActions {
                        Overlay::None
                    } else {
                        self.overlay_idx = 0;
                        Overlay::CardActions
                    };
                    Ok("Card actions".into())
                }
            }
            AppAction::ToggleSwitcher => {
                self.overlay = if self.overlay == Overlay::QuickSwitcher {
                    Overlay::None
                } else {
                    self.overlay_idx = 0;
                    Overlay::QuickSwitcher
                };
                Ok("Quick switcher".into())
            }
            AppAction::ToggleQuickControls => {
                self.overlay = if self.overlay == Overlay::QuickControls {
                    Overlay::None
                } else {
                    self.overlay_idx = 0;
                    Overlay::QuickControls
                };
                Ok("Quick controls".into())
            }
            AppAction::AdjustBrightness(d) => {
                self.brightness_pct = (self.brightness_pct as i32 + d).clamp(5, 100) as u8;
                let _ = ultrax_platform::power::SysfsPowerControl::system_default()
                    .set_backlight_pct(self.brightness_pct);
                self.save_settings();
                Ok(format!("Brightness {}%", self.brightness_pct))
            }
            AppAction::AdjustVolume(d) => {
                self.volume_pct = (self.volume_pct as i32 + d).clamp(0, 100) as u8;
                self.save_settings();
                Ok(format!("Volume {}%", self.volume_pct))
            }
            AppAction::ToggleWifi => self.toggle_wifi_checked(),
            AppAction::RecoverClock(ts) => {
                let mono = self.clock.mono_secs();
                match self.backend.recover_clock_manual(ts, mono) {
                    Ok(()) => {
                        self.clock_recovery_unix = ts;
                        self.manual_clock_anchor = Some((ts, mono));
                        self.overlay = Overlay::None;
                        self.toast = Some("Offline clock recovered".into());
                        Ok(format!("Clock recovered to unix={ts}"))
                    }
                    Err(e) => Err(e),
                }
            }
            AppAction::OpenPowerMenu => {
                if self.overlay == Overlay::PowerConfirm {
                    self.overlay = Overlay::None;
                    Ok("Closed power menu".into())
                } else {
                    self.overlay = Overlay::PowerConfirm;
                    self.overlay_idx = 0;
                    Ok("Opened power confirmation".into())
                }
            }
            AppAction::Back => {
                if self.overlay != Overlay::None {
                    self.overlay = if self.overlay == Overlay::FlagPicker {
                        Overlay::CardActions
                    } else {
                        Overlay::None
                    };
                    Ok("Closed overlay".into())
                } else {
                    if self.activity == Activity::Slides && self.slides.go_back_browser() {
                        Ok("Slides back".into())
                    } else {
                        let next = match self.activity {
                            Activity::PowerHud => Activity::Settings,
                            Activity::AnkiReview => Activity::DeckSelect,
                            Activity::DeckSelect | Activity::Slides | Activity::Stats | Activity::Settings => Activity::Home,
                            Activity::Home => Activity::Home,
                        };
                        self.transition_activity(next);
                        Ok(format!("View: {}", self.activity.label()))
                    }
                }
            }
            AppAction::SwitchActivity(act) => {
                self.overlay = Overlay::None;
                self.transition_activity(act);
                Ok(format!("Switched to {}", act.label()))
            }
            _ if self.overlay != Overlay::None => self.handle_overlay_action(action),
            _ => self.handle_screen_action(action),
        };

        let us = t0.elapsed().as_micros() as u64;
        self.last_action_us = us;
        self.latencies_us.push(us);
        if self.latencies_us.len() > 2048 {
            self.latencies_us.remove(0);
        }

        let (ok, message) = match res {
            Ok(m) => {
                self.status_msg = m.clone();
                (true, m)
            }
            Err(e) => {
                self.status_msg = format!("Error: {e}");
                self.toast = Some(e.clone());
                (false, e)
            }
        };
        self.render_frame();
        ActionOutcome {
            ok,
            message,
            latency_us: us,
            active_card_id: self.current_card.as_ref().map(|c| c.card_id.0),
            revealed: self.revealed,
        }
    }

    fn handle_overlay_action(&mut self, action: AppAction) -> Result<String, String> {
        let count = match self.overlay {
            Overlay::CardActions => 7,
            Overlay::FlagPicker => 8,
            Overlay::QuickSwitcher => 6,
            Overlay::QuickControls => 5,
            Overlay::ClockRecovery => 2,
            Overlay::PowerConfirm => 3,
            Overlay::None => 0,
        };
        match action {
            AppAction::NavUp => {
                self.overlay_idx = self.overlay_idx.saturating_sub(1);
                Ok("Nav up".into())
            }
            AppAction::NavDown => {
                if count > 0 {
                    self.overlay_idx = (self.overlay_idx + 1).min(count - 1);
                }
                Ok("Nav down".into())
            }
            AppAction::NavLeft if self.overlay == Overlay::ClockRecovery => {
                self.clock_recovery_unix = (self.clock_recovery_unix - 3600).max(1_735_689_600);
                Ok(format!("Clock target unix={}", self.clock_recovery_unix))
            }
            AppAction::NavRight if self.overlay == Overlay::ClockRecovery => {
                self.clock_recovery_unix += 3600;
                Ok(format!("Clock target unix={}", self.clock_recovery_unix))
            }
            AppAction::NavLeft if self.overlay == Overlay::QuickControls => match self.overlay_idx {
                0 => {
                    self.brightness_pct = self.brightness_pct.saturating_sub(5).max(5);
                    let _ = ultrax_platform::power::SysfsPowerControl::system_default()
                        .set_backlight_pct(self.brightness_pct);
                    self.save_settings();
                    Ok(format!("Brightness {}%", self.brightness_pct))
                }
                1 => {
                    self.volume_pct = self.volume_pct.saturating_sub(5);
                    self.save_settings();
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                2 => {
                    self.theme_mode = self.theme_mode.toggle();
                    self.save_settings();
                    Ok(format!("Theme: {}", self.theme_mode.label()))
                }
                3 => self.toggle_wifi_checked(),
                _ => Ok("".into()),
            },
            AppAction::NavRight if self.overlay == Overlay::QuickControls => match self.overlay_idx {
                0 => {
                    self.brightness_pct = (self.brightness_pct + 5).min(100);
                    let _ = ultrax_platform::power::SysfsPowerControl::system_default()
                        .set_backlight_pct(self.brightness_pct);
                    self.save_settings();
                    Ok(format!("Brightness {}%", self.brightness_pct))
                }
                1 => {
                    self.volume_pct = (self.volume_pct + 5).min(100);
                    self.save_settings();
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                2 => {
                    self.theme_mode = self.theme_mode.toggle();
                    self.save_settings();
                    Ok(format!("Theme: {}", self.theme_mode.label()))
                }
                3 => self.toggle_wifi_checked(),
                _ => Ok("".into()),
            },
            AppAction::Confirm | AppAction::Reveal => match self.overlay {
                Overlay::CardActions => {
                    let idx = self.overlay_idx;
                    if idx == 1 {
                        self.overlay = Overlay::FlagPicker;
                        self.overlay_idx = 0;
                        return Ok("Flag picker".into());
                    }
                    self.overlay = Overlay::None;
                    match idx {
                        0 => self.handle_screen_action(AppAction::Undo),
                        2 => self.handle_screen_action(AppAction::Suspend),
                        3 => self.handle_screen_action(AppAction::SuspendNote),
                        4 => self.handle_screen_action(AppAction::Bury),
                        5 => self.handle_screen_action(AppAction::ToggleHints),
                        6 => {
                            self.toast = Some("Audio replay requested".into());
                            Ok("Audio replay".into())
                        }
                        _ => Ok("".into()),
                    }
                }
                Overlay::FlagPicker => {
                    let flag_val = if self.overlay_idx < 7 {
                        (self.overlay_idx + 1) as u32
                    } else {
                        0
                    };
                    self.overlay = Overlay::None;
                    self.handle_screen_action(AppAction::Flag(flag_val))
                }
                Overlay::QuickSwitcher => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    let next = match idx {
                        0 => Activity::Home,
                        1 => Activity::DeckSelect,
                        2 => Activity::AnkiReview,
                        3 => {
                            self.slides.refresh_entries();
                            Activity::Slides
                        }
                        4 => Activity::Stats,
                        _ => Activity::Settings,
                    };
                    self.transition_activity(next);
                    Ok(format!("Switched to {}", self.activity.label()))
                }
                Overlay::QuickControls => match self.overlay_idx {
                    2 => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    3 => self.toggle_wifi_checked(),
                    4 => {
                        self.overlay = Overlay::PowerConfirm;
                        self.overlay_idx = 0;
                        Ok("Opened power confirmation".into())
                    }
                    _ => {
                        self.overlay = Overlay::None;
                        Ok("Closed quick controls".into())
                    }
                },
                Overlay::PowerConfirm => match self.overlay_idx {
                    1 => {
                        self.overlay = Overlay::None;
                        self.pending_power = Some(SystemPowerRequest::Reboot);
                        self.toast = Some("Restarting safely...".into());
                        Ok("Restart confirmed".into())
                    }
                    2 => {
                        self.overlay = Overlay::None;
                        self.pending_power = Some(SystemPowerRequest::PowerOff);
                        self.toast = Some("Shutting down safely...".into());
                        Ok("Power off confirmed".into())
                    }
                    _ => {
                        self.overlay = Overlay::None;
                        Ok("Cancelled power action".into())
                    }
                },
                Overlay::ClockRecovery => {
                    let ts = self.clock_recovery_unix;
                    let mono = self.clock.mono_secs();
                    self.backend.recover_clock_manual(ts, mono)?;
                    self.manual_clock_anchor = Some((ts, mono));
                    self.overlay = Overlay::None;
                    self.toast = Some("Offline clock recovered".into());
                    Ok(format!("Clock recovered to unix={ts}"))
                }
                Overlay::None => Ok("".into()),
            },
            AppAction::Grade(_)
            | AppAction::Undo
            | AppAction::Flag(_)
            | AppAction::Suspend
            | AppAction::SuspendNote
            | AppAction::Bury
            | AppAction::ToggleHints
            | AppAction::ToggleZoom => Err("Close overlay before performing card actions".into()),
            _ => {
                self.overlay = Overlay::None;
                self.handle_screen_action(action)
            }
        }
    }

    fn handle_screen_action(&mut self, action: AppAction) -> Result<String, String> {
        match action {
            AppAction::NavUp => match self.activity {
                Activity::Home => {
                    if self.home_focus_idx >= 5 {
                        self.home_focus_idx -= 4;
                    } else if self.home_focus_idx >= 1 {
                        self.home_focus_idx = 0;
                    }
                    Ok("Home focus up".into())
                }
                Activity::DeckSelect => {
                    self.selected_deck_idx = self.selected_deck_idx.saturating_sub(1);
                    Ok("Deck focus up".into())
                }
                Activity::Settings => {
                    self.settings_idx = self.settings_idx.saturating_sub(1);
                    Ok("Settings up".into())
                }
                Activity::Slides => {
                    if let Some(doc) = self.slides.open_doc.as_mut() {
                        if doc.zoom > 1.01 {
                            doc.pan_y = (doc.pan_y - 72).max(-600);
                            Ok("Slide pan up".into())
                        } else {
                            self.slides.step_page(-5)
                        }
                    } else {
                        self.slides.selected_idx = self.slides.selected_idx.saturating_sub(1);
                        self.slides.clamp_scroll(8);
                        Ok("Slides up".into())
                    }
                }
                Activity::AnkiReview => {
                    self.scroll_y = (self.scroll_y - 72).max(0);
                    Ok("Scrolled up".into())
                }
                _ => Ok("Up".into()),
            },
            AppAction::NavDown => match self.activity {
                Activity::Home => {
                    if self.home_focus_idx == 0 {
                        self.home_focus_idx = 1;
                    } else if self.home_focus_idx <= 4 {
                        self.home_focus_idx += 4;
                    }
                    Ok("Home focus down".into())
                }
                Activity::DeckSelect => {
                    let n = self.deck_rows.len().max(self.decks.len());
                    if n > 0 {
                        self.selected_deck_idx = (self.selected_deck_idx + 1).min(n - 1);
                    }
                    Ok("Deck focus down".into())
                }
                Activity::Settings => {
                    self.settings_idx = (self.settings_idx + 1).min(7);
                    Ok("Settings down".into())
                }
                Activity::Slides => {
                    if let Some(doc) = self.slides.open_doc.as_mut() {
                        if doc.zoom > 1.01 {
                            doc.pan_y = (doc.pan_y + 72).min(600);
                            Ok("Slide pan down".into())
                        } else {
                            self.slides.step_page(5)
                        }
                    } else if !self.slides.entries.is_empty() {
                        self.slides.selected_idx = (self.slides.selected_idx + 1).min(self.slides.entries.len() - 1);
                        self.slides.clamp_scroll(8);
                        Ok("Slides down".into())
                    } else {
                        Ok("Slides empty".into())
                    }
                }
                Activity::AnkiReview => {
                    self.scroll_y = self.scroll_y.saturating_add(72);
                    Ok("Scrolled down".into())
                }
                _ => Ok("Down".into()),
            },
            AppAction::NavLeft => match self.activity {
                Activity::Home => {
                    if self.home_focus_idx > 1 && self.home_focus_idx != 5 {
                        self.home_focus_idx -= 1;
                    }
                    Ok("Home left".into())
                }
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        if row.has_children && !row.collapsed {
                            let _ = self.backend.toggle_deck_collapsed(row.deck_id, false);
                            self.deck_rows = self.backend.deck_tree_rows().unwrap_or_default();
                        }
                    }
                    Ok("Collapse deck".into())
                }
                Activity::Slides => {
                    if let Some(doc) = self.slides.open_doc.as_mut() {
                        if doc.zoom > 1.01 {
                            doc.pan_x = (doc.pan_x - 72).max(-600);
                            Ok("Slide pan left".into())
                        } else {
                            self.slides.step_page(-1)
                        }
                    } else {
                        Ok("Slides left".into())
                    }
                }
                Activity::AnkiReview => {
                    self.pan_x = (self.pan_x - 64).max(0);
                    Ok("Pan left".into())
                }
                _ => Ok("Left".into()),
            },
            AppAction::NavRight => match self.activity {
                Activity::Home => {
                    if (1..4).contains(&self.home_focus_idx) || (5..8).contains(&self.home_focus_idx) {
                        self.home_focus_idx += 1;
                    }
                    Ok("Home right".into())
                }
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        if row.has_children && row.collapsed {
                            let _ = self.backend.toggle_deck_collapsed(row.deck_id, true);
                            self.deck_rows = self.backend.deck_tree_rows().unwrap_or_default();
                        }
                    }
                    Ok("Expand deck".into())
                }
                Activity::Slides => {
                    if let Some(doc) = self.slides.open_doc.as_mut() {
                        if doc.zoom > 1.01 {
                            doc.pan_x = (doc.pan_x + 72).min(600);
                            Ok("Slide pan right".into())
                        } else {
                            self.slides.step_page(1)
                        }
                    } else {
                        Ok("Slides right".into())
                    }
                }
                Activity::AnkiReview => {
                    self.pan_x = (self.pan_x + 64).min(512);
                    Ok("Pan right".into())
                }
                _ => Ok("Right".into()),
            },
            AppAction::Confirm => match self.activity {
                Activity::Home => match self.home_focus_idx {
                    0 | 1 => {
                        self.activity = Activity::AnkiReview;
                        Ok("Opened Anki".into())
                    }
                    2 => {
                        self.slides.refresh_entries();
                        self.transition_activity(Activity::Slides);
                        Ok("Opened Slides".into())
                    }
                    8 => {
                        self.activity = Activity::Settings;
                        Ok("Opened Settings".into())
                    }
                    idx => {
                        let name = HOME_APPS.get(idx - 1).map(|(n, _)| *n).unwrap_or("App");
                        self.toast = Some(format!("{name} — planned module"));
                        Ok(format!("{name} planned"))
                    }
                },
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        self.backend.select_deck(row.deck_id)?;
                        self.refresh_current_card()?;
                        self.activity = Activity::AnkiReview;
                        Ok(format!("Selected deck '{}'", row.name))
                    } else if let Some((did, name)) = self.decks.get(self.selected_deck_idx).cloned() {
                        self.backend.select_deck(did)?;
                        self.refresh_current_card()?;
                        self.activity = Activity::AnkiReview;
                        Ok(format!("Selected deck '{name}'"))
                    } else {
                        Err("No deck available".into())
                    }
                }
                Activity::Slides => {
                    if let Some(doc) = self.slides.open_doc.as_mut() {
                        doc.show_hud = !doc.show_hud;
                        Ok(if doc.show_hud { "HUD shown".into() } else { "HUD hidden".into() })
                    } else {
                        self.slides.open_selected()
                    }
                }
                Activity::Settings => match self.settings_idx {
                    0 => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    1 => {
                        self.text_scale = self.text_scale.next();
                        self.save_settings();
                        Ok(format!("Text size: {}", self.text_scale.label()))
                    }
                    2 => {
                        self.motion_policy = self.motion_policy.next();
                        self.save_settings();
                        Ok(format!("Motion: {}", self.motion_policy.label()))
                    }
                    3 => self.toggle_wifi_checked(),
                    4 => {
                        self.toast = Some("On-device sync UI unavailable (use CLI)".into());
                        Err("On-device sync UI not yet implemented".into())
                    }
                    5 => {
                        self.last_telemetry = sample_system_telemetry();
                        self.activity = Activity::PowerHud;
                        Ok("Opened Power & diagnostics".into())
                    }
                    6 => {
                        self.toast = Some("Slot A active (OTA unverified)".into());
                        Err("Executable OTA update not yet implemented".into())
                    }
                    _ => {
                        self.overlay = Overlay::PowerConfirm;
                        self.overlay_idx = 0;
                        Ok("Opened power confirmation".into())
                    }
                },
                Activity::AnkiReview => {
                    if self.current_card.is_none() {
                        self.deck_rows = self.backend.deck_tree_rows().unwrap_or_default();
                        self.activity = Activity::DeckSelect;
                        Ok("Back to decks".into())
                    } else {
                        self.handle_reveal_inner()
                    }
                }
                _ => Ok("Confirmed".into()),
            },
            AppAction::Reveal => self.handle_reveal_inner(),
            AppAction::Grade(g) if self.activity == Activity::Slides => {
                if self.slides.open_doc.is_some() {
                    match g {
                        StudyGrade::Again | StudyGrade::Hard => self.slides.step_page(-1),
                        StudyGrade::Good | StudyGrade::Easy => self.slides.step_page(1),
                    }
                } else {
                    Err("Open a PDF slide deck first".into())
                }
            }
            AppAction::Grade(g) => {
                if self.activity != Activity::AnkiReview || self.overlay != Overlay::None {
                    return Err("Grading is only allowed while actively reviewing a card".into());
                }
                if !self.revealed {
                    return Err("Reveal answer before grading".into());
                }
                let Some(card) = self.current_card.clone() else {
                    return Err("No active card to grade".into());
                };
                if self.presented_card_id != Some(card.card_id) {
                    return Err("Presented card identity mismatch; reveal again".into());
                }
                struct EffectiveClock<'a> {
                    inner: &'a dyn StudyClock,
                    anchor: Option<(i64, u64)>,
                }
                impl<'a> StudyClock for EffectiveClock<'a> {
                    fn wall_unix_secs(&self) -> i64 {
                        match self.anchor {
                            Some((bw, bm)) => bw.saturating_add(self.inner.mono_secs().saturating_sub(bm) as i64),
                            None => self.inner.wall_unix_secs(),
                        }
                    }
                    fn mono_secs(&self) -> u64 {
                        self.inner.mono_secs()
                    }
                }
                let eff_clock = EffectiveClock {
                    inner: self.clock.as_ref(),
                    anchor: self.manual_clock_anchor,
                };
                let ms = self.review_start.elapsed().as_millis().clamp(100, 600_000) as u32;
                match self
                    .backend
                    .grade_presented_card(&card, g, ms, &eff_clock)
                {
                    Ok(outcome) => {
                        self.refresh_current_card()?;
                        if let Some(w) = outcome.checkpoint_warning {
                            self.toast = Some(format!("Review saved (warning: {w})"));
                            Ok(format!(
                                "Graded card #{} ({g:?}) — warning: {w}",
                                outcome.card_id.0
                            ))
                        } else {
                            Ok(format!("Graded card #{} ({g:?})", outcome.card_id.0))
                        }
                    }
                    Err(e) => {
                        if e.contains("untrusted offline clock") {
                            self.overlay = Overlay::ClockRecovery;
                            self.overlay_idx = 0;
                        }
                        Err(e)
                    }
                }
            }
            AppAction::Undo if self.activity == Activity::Slides => {
                if let Some(doc) = self.slides.open_doc.as_mut() {
                    doc.night_invert = !doc.night_invert;
                    Ok(if doc.night_invert { "Slide night invert ON".into() } else { "Slide night invert OFF".into() })
                } else {
                    Ok("No slide open".into())
                }
            }
            AppAction::Undo => {
                if self.activity != Activity::AnkiReview {
                    return Err("Undo is only available during card review".into());
                }
                match self.backend.undo() {
                    Ok(true) => {
                        self.refresh_current_card()?;
                        self.toast = Some("Rating undone".into());
                        Ok("Undo succeeded".into())
                    }
                    Ok(false) => Err("Nothing to undo".into()),
                    Err(e) => Err(e),
                }
            }
            AppAction::Flag(flag) => {
                if self.activity != Activity::AnkiReview {
                    return Err("Flag is only available during card review".into());
                }
                if let Some(card) = &mut self.current_card {
                    let cid = card.card_id;
                    self.backend.set_flag(cid, flag)?;
                    card.flag = flag;
                    self.toast = Some(if flag == 0 {
                        "Flag cleared".into()
                    } else {
                        format!("Flagged {}", FLAG_NAMES.get((flag - 1) as usize).unwrap_or(&""))
                    });
                    Ok(format!("Set flag {flag} on card #{}", cid.0))
                } else {
                    Err("No active card to flag".into())
                }
            }
            AppAction::Suspend => {
                if self.activity != Activity::AnkiReview {
                    return Err("Suspend is only available during card review".into());
                }
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.suspend_card(cid)?;
                    self.refresh_current_card()?;
                    self.toast = Some("Card suspended".into());
                    Ok(format!("Suspended card #{}", cid.0))
                } else {
                    Err("No active card to suspend".into())
                }
            }
            AppAction::SuspendNote => {
                if self.activity != Activity::AnkiReview {
                    return Err("Suspend note is only available during card review".into());
                }
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.suspend_note(cid)?;
                    self.refresh_current_card()?;
                    self.toast = Some("Note suspended".into());
                    Ok(format!("Suspended note for card #{}", cid.0))
                } else {
                    Err("No active card to suspend".into())
                }
            }
            AppAction::Bury => {
                if self.activity != Activity::AnkiReview {
                    return Err("Bury is only available during card review".into());
                }
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.bury_card(cid)?;
                    self.refresh_current_card()?;
                    self.toast = Some("Card buried".into());
                    Ok(format!("Buried card #{}", cid.0))
                } else {
                    Err("No active card to bury".into())
                }
            }
            AppAction::ScrollUp => {
                self.scroll_y = (self.scroll_y - 72).max(0);
                Ok(format!("Scroll y={}", self.scroll_y))
            }
            AppAction::ScrollDown => {
                self.scroll_y = self.scroll_y.saturating_add(72);
                Ok(format!("Scroll y={}", self.scroll_y))
            }
            AppAction::PanLeft => {
                self.pan_x = (self.pan_x - 64).max(0);
                Ok(format!("Pan x={}", self.pan_x))
            }
            AppAction::PanRight => {
                self.pan_x = (self.pan_x + 64).min(512);
                Ok(format!("Pan x={}", self.pan_x))
            }
            AppAction::ToggleZoom => {
                self.zoom = if (self.zoom - 1.0).abs() < 0.05 {
                    1.5
                } else if (self.zoom - 1.5).abs() < 0.05 {
                    2.0
                } else {
                    self.pan_x = 0;
                    1.0
                };
                Ok(format!("Zoom {:.1}x", self.zoom))
            }
            AppAction::ToggleHints => {
                self.hints_expanded = !self.hints_expanded;
                self.rebuild_cached_doc();
                Ok(format!("Hints {}", if self.hints_expanded { "shown" } else { "hidden" }))
            }
            AppAction::NextDeck => {
                self.decks = self.backend.list_decks().unwrap_or_default();
                if self.decks.is_empty() {
                    return Err("No decks in collection".into());
                }
                self.selected_deck_idx = (self.selected_deck_idx + 1) % self.decks.len();
                let (did, name) = self.decks[self.selected_deck_idx].clone();
                self.backend.select_deck(did)?;
                self.refresh_current_card()?;
                Ok(format!("Switched to deck '{name}'"))
            }
            _ => Ok("".into()),
        }
    }

    fn handle_reveal_inner(&mut self) -> Result<String, String> {
        if self.activity != Activity::AnkiReview || self.overlay != Overlay::None {
            return Err("Cannot reveal outside active card review".into());
        }
        let Some(card) = &self.current_card else {
            return Err("No active card to reveal".into());
        };
        self.revealed = true;
        self.presented_card_id = Some(card.card_id);
        self.scroll_y = 0;
        self.rebuild_cached_doc();
        Ok("Answer revealed".into())
    }

    fn draw_top_status_strip(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let secs = self.effective_wall_secs().rem_euclid(86_400);
        let hh = secs / 3600;
        let mm = (secs % 3600) / 60;
        let time_s = format!("{hh:02}:{mm:02}");
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 16, 160.0, meta.px, meta.line_h, 400, false, TextAlign::Left,
            &time_s, pal.text_secondary, 0, 56,
        );
        let batt_s = match self.last_telemetry.battery_capacity_pct {
            Some(batt) => format!("{batt}%"),
            None => "--".to_string(),
        };
        let right_x = w.saturating_sub(48) as i32;
        self.fb.draw_icon(&mut self.icon_cache, "battery", right_x - 24, 16, 24, Some(pal.text_secondary));
        let _ = self.tt.draw_text_styled(
            &mut self.fb, right_x - 104, 16, 72.0, meta.px, meta.line_h, 400, false, TextAlign::Right,
            &batt_s, pal.text_secondary, 0, 56,
        );
        let net_icon = if self.wifi_enabled { "wifi" } else { "plane" };
        self.fb.draw_icon(&mut self.icon_cache, net_icon, right_x - 134, 16, 22, Some(pal.text_secondary));
    }

    fn draw_focus_box(&mut self, rect: DirtyRect, radius: f32, focused: bool, fill: [u8; 4], pal: &ThemePalette) {
        let bg = if focused { pal.focus_fill } else { fill };
        self.fb.fill_rounded_rect(rect, radius, bg);
        if focused {
            self.fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
        }
    }

    pub fn render_frame(&mut self) {
        let pal = ThemePalette::for_mode(self.theme_mode);
        let w = self.fb.width();
        let h = self.fb.height();
        self.fb.fill_rect(DirtyRect::full(w, h), pal.bg_canvas);

        match self.activity {
            Activity::Home => self.render_home(&pal),
            Activity::DeckSelect => self.render_decks(&pal),
            Activity::Slides => self.render_slides(&pal),
            Activity::AnkiReview => self.render_anki_review(&pal),
            Activity::Stats => self.render_stats(&pal),
            Activity::Settings => self.render_settings(&pal),
            Activity::PowerHud => self.render_power_hud(&pal),
        }

        if self.overlay != Overlay::None {
            self.render_overlay(&pal);
        }

        if let Some(msg) = self.toast.clone() {
            let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
            let tw = ((msg.len() as f32 * meta.px * 0.56) as u32 + 48).clamp(180, w.saturating_sub(96));
            let tx = (w - tw) / 2;
            let ty = h.saturating_sub(84);
            let rect = DirtyRect { x: tx, y: ty, w: tw, h: 48 };
            self.fb.fill_rounded_rect(rect, RADIUS_LG, pal.bg_elevated);
            self.fb.stroke_rounded_rect_inset(rect, RADIUS_LG, 1.5, pal.border_subtle);
            let _ = self.tt.draw_text_styled(
                &mut self.fb, tx as i32, ty as i32 + 10, tw as f32, meta.px, meta.line_h, 600, false,
                TextAlign::Center, &msg, pal.text_primary, 0, h as i32,
            );
        }
    }

    fn render_home(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let pr = TypeMetrics::for_role(TypeRole::Prompt, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 60, w.saturating_sub(96) as f32, hd.px, hd.line_h, 600, false, TextAlign::Left,
            "Home", pal.text_primary, 0, h as i32,
        );

        // Continue in Anki hero card (h=152)
        let hero = DirtyRect { x: 48, y: 144, w: w.saturating_sub(96), h: 152 };
        self.draw_focus_box(hero, RADIUS_LG, self.home_focus_idx == 0, pal.bg_surface, pal);
        self.fb.draw_icon(&mut self.icon_cache, "decks", 78, 168, 22, Some(pal.focus_ring));
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 108, 166, 480.0, mt.px, mt.line_h, 600, false, TextAlign::Left,
            "Continue in Anki", pal.focus_ring, 0, h as i32,
        );
        let deck_title = self
            .current_card
            .as_ref()
            .map(|c| c.deck_name.rsplit("::").next().unwrap_or(&c.deck_name).to_string())
            .or_else(|| self.deck_rows.first().map(|d| d.name.clone()))
            .unwrap_or_else(|| "All decks".into());
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 78, 202, 620.0, pr.px, pr.line_h, 600, false, TextAlign::Left,
            &deck_title, pal.text_primary, 0, h as i32,
        );
        let due_str = format!(
            "{} new - {} learning - {} due",
            self.cached_due.new_count, self.cached_due.learning_count, self.cached_due.review_count
        );
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 78, 250, 620.0, mt.px, mt.line_h, 400, false, TextAlign::Left,
            &due_str, pal.text_secondary, 0, h as i32,
        );
        self.fb.draw_icon(&mut self.icon_cache, "mark", (w - 170) as i32, 174, 92, None);

        // Apps 4x2 grid
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 330, 300.0, lb.px, lb.line_h, 600, false, TextAlign::Left,
            "Apps", pal.text_primary, 0, h as i32,
        );
        let gap = 16u32;
        let tile_w = (w.saturating_sub(96 + gap * 3)) / 4;
        let tile_h = 134u32;
        for (i, (label, icon_name)) in HOME_APPS.iter().enumerate() {
            let col = (i % 4) as u32;
            let row = (i / 4) as u32;
            let x = 48 + col * (tile_w + gap);
            let y = 376 + row * (tile_h + gap);
            let focused = self.home_focus_idx == i + 1;
            let rect = DirtyRect { x, y, w: tile_w, h: tile_h };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let ic_tint = if focused { pal.focus_ring } else { pal.text_secondary };
            self.fb.draw_icon(
                &mut self.icon_cache,
                icon_name,
                (x + (tile_w - 36) / 2) as i32,
                (y + 26) as i32,
                36,
                Some(ic_tint),
            );
            let _ = self.tt.draw_text_styled(
                &mut self.fb, x as i32, (y + 78) as i32, tile_w as f32, lb.px, lb.line_h, 600, false,
                TextAlign::Center, label, pal.text_primary, 0, h as i32,
            );
        }
    }

    fn render_decks(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 56, 400.0, hd.px, hd.line_h, 600, false, TextAlign::Left,
            "Decks", pal.text_primary, 0, h as i32,
        );
        self.fb.draw_icon(&mut self.icon_cache, "sync", (w - 224) as i32, 74, 22, Some(pal.text_secondary));
        let _ = self.tt.draw_text_styled(
            &mut self.fb, (w - 196) as i32, 72, 148.0, mt.px, mt.line_h, 400, false, TextAlign::Right,
            "Local ready", pal.text_secondary, 0, h as i32,
        );

        // Column headers
        let col_rev = (w - 48 - 96) as i32;
        let col_lrn = col_rev - 104;
        let col_new = col_lrn - 104;
        let _ = self.tt.draw_text_styled(&mut self.fb, 68, 134, 200.0, lb.px, lb.line_h, 600, false, TextAlign::Left, "Today", pal.text_secondary, 0, h as i32);
        let _ = self.tt.draw_text_styled(&mut self.fb, col_new, 134, 96.0, lb.px, lb.line_h, 600, false, TextAlign::Right, "New", pal.anki_new, 0, h as i32);
        let _ = self.tt.draw_text_styled(&mut self.fb, col_lrn, 134, 96.0, lb.px, lb.line_h, 600, false, TextAlign::Right, "Learn", pal.anki_learn, 0, h as i32);
        let _ = self.tt.draw_text_styled(&mut self.fb, col_rev, 134, 96.0, lb.px, lb.line_h, 600, false, TextAlign::Right, "Review", pal.anki_review, 0, h as i32);

        // Deck rows (up to 7 visible with scroll window)
        let total_rows = self.deck_rows.len();
        let max_vis = 7usize;
        let start = if self.selected_deck_idx >= max_vis {
            self.selected_deck_idx + 1 - max_vis
        } else {
            0
        };
        let mut y = 178u32;
        for i in start..(start + max_vis).min(total_rows) {
            let row = self.deck_rows[i].clone();
            let focused = i == self.selected_deck_idx;
            let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 66 };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let indent = (row.level.min(3) * 28) as i32;
            let ic = if row.has_children {
                if row.collapsed { "right" } else { "down" }
            } else {
                "card"
            };
            self.fb.draw_icon(&mut self.icon_cache, ic, 68 + indent, (y + 21) as i32, 22, Some(pal.text_secondary));
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 102 + indent, (y + 14) as i32, (col_new - 116 - indent).max(160) as f32,
                rw.px, rw.line_h, 400, false, TextAlign::Left, &row.name, pal.text_primary, 0, h as i32,
            );
            let _ = self.tt.draw_text_styled(&mut self.fb, col_new, (y + 14) as i32, 96.0, rw.px, rw.line_h, 400, false, TextAlign::Right, &row.new_count.to_string(), pal.anki_new, 0, h as i32);
            let _ = self.tt.draw_text_styled(&mut self.fb, col_lrn, (y + 14) as i32, 96.0, rw.px, rw.line_h, 400, false, TextAlign::Right, &row.learn_count.to_string(), pal.anki_learn, 0, h as i32);
            let _ = self.tt.draw_text_styled(&mut self.fb, col_rev, (y + 14) as i32, 96.0, rw.px, rw.line_h, 400, false, TextAlign::Right, &row.review_count.to_string(), pal.anki_review, 0, h as i32);
            y += 68;
        }

        // Daily goal footer progress bar
        let goal_y = h.saturating_sub(74);
        let rev_today = self.cached_stats.reviews_today;
        let goal = self.cached_stats.daily_goal.max(1);
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, goal_y as i32, 240.0, mt.px, mt.line_h, 400, false, TextAlign::Left,
            "Daily goal", pal.text_secondary, 0, h as i32,
        );
        let goal_s = format!("{rev_today} of {goal} reviews");
        let _ = self.tt.draw_text_styled(
            &mut self.fb, w.saturating_sub(348) as i32, goal_y as i32, 300.0, mt.px, mt.line_h, 400, false, TextAlign::Right,
            &goal_s, pal.text_secondary, 0, h as i32,
        );
        let bar_w = w.saturating_sub(96);
        let bar_y = h.saturating_sub(32);
        self.fb.fill_rounded_rect(DirtyRect { x: 48, y: bar_y, w: bar_w, h: 8 }, 4.0, pal.border_subtle);
        let fill_w = ((bar_w as f32) * (rev_today as f32 / goal as f32).clamp(0.0, 1.0)).round() as u32;
        if fill_w > 0 {
            self.fb.fill_rounded_rect(DirtyRect { x: 48, y: bar_y, w: fill_w, h: 8 }, 4.0, pal.accent_solid);
        }
    }

    fn render_anki_review(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);

        // Session complete / empty state
        let Some(card) = self.current_card.clone() else {
            self.fb.draw_icon(&mut self.icon_cache, "check", (w / 2 - 24) as i32, 168, 48, Some(pal.status_ok));
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 236, w.saturating_sub(96) as f32, hd.px, hd.line_h, 600, false, TextAlign::Center,
                "Session complete", pal.text_primary, 0, h as i32,
            );
            let st = &self.cached_stats;
            let cols = [
                (st.reviews_today.to_string(), "Reviews"),
                (format!("{} min", st.study_mins_today), "Study time"),
                (st.retention_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "--".into()), "Retention"),
            ];
            for (i, (val, cap)) in cols.iter().enumerate() {
                let cx = 112 + (i as i32) * 268;
                let _ = self.tt.draw_text_styled(&mut self.fb, cx, 360, 240.0, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Center, val, pal.text_primary, 0, h as i32);
                let _ = self.tt.draw_text_styled(&mut self.fb, cx, 420, 240.0, mt.px, mt.line_h, 400, false, TextAlign::Center, cap, pal.text_secondary, 0, h as i32);
            }
            let btn = DirtyRect { x: w.saturating_sub(280) / 2, y: 520, w: 280.min(w), h: 64 };
            self.draw_focus_box(btn, RADIUS_MD, true, pal.focus_fill, pal);
            let _ = self.tt.draw_text_styled(
                &mut self.fb, btn.x as i32, btn.y as i32 + 16, btn.w as f32, lb.px, lb.line_h, 600, false,
                TextAlign::Center, "Back to decks", pal.text_primary, 0, h as i32,
            );
            return;
        };

        // Question state shows whisper-quiet 44px top strip; Answer state hides it for maximum reading area
        let vp_top = if !self.revealed {
            self.fb.draw_icon(&mut self.icon_cache, "decks", 36, 12, 22, Some(pal.text_secondary));
            let short_deck = card.deck_name.rsplit("::").next().unwrap_or(&card.deck_name);
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 68, 10, 520.0, mt.px, mt.line_h, 400, false, TextAlign::Left,
                short_deck, pal.text_secondary, 0, 44,
            );
            // Right-aligned New - Learn - Review counts
            let rx = w.saturating_sub(36) as i32;
            let r_s = self.cached_due.review_count.to_string();
            let l_s = self.cached_due.learning_count.to_string();
            let n_s = self.cached_due.new_count.to_string();
            let _ = self.tt.draw_text_styled(&mut self.fb, rx - 54, 10, 54.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &r_s, pal.anki_review, 0, 44);
            let _ = self.tt.draw_text_styled(&mut self.fb, rx - 76, 10, 22.0, mt.px, mt.line_h, 400, false, TextAlign::Center, "·", pal.text_muted, 0, 44);
            let _ = self.tt.draw_text_styled(&mut self.fb, rx - 122, 10, 46.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &l_s, pal.anki_learn, 0, 44);
            let _ = self.tt.draw_text_styled(&mut self.fb, rx - 144, 10, 22.0, mt.px, mt.line_h, 400, false, TextAlign::Center, "·", pal.text_muted, 0, 44);
            let _ = self.tt.draw_text_styled(&mut self.fb, rx - 196, 10, 52.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &n_s, pal.anki_new, 0, 44);
            44
        } else {
            16
        };

        // Subtle corner flag dot stays visible on both Question and Answer if card is flagged
        if card.flag >= 1 && card.flag <= 7 {
            let fc = pal.flags[(card.flag - 1) as usize];
            self.fb.fill_circle((w - 20) as f32, 22.0, 6.0, fc);
        }

        let vp_bot = if self.revealed {
            (h.saturating_sub(92)) as i32
        } else {
            (h.saturating_sub(54)) as i32
        };

        if let Some(doc) = &self.cached_doc {
            self.fb.render_layout_document_themed(
                doc,
                &self.media_dir,
                &mut self.media_cache,
                self.scroll_y,
                self.pan_x,
                self.zoom,
                &mut self.tt,
                vp_top,
                vp_bot,
                pal,
                self.text_scale,
            );
        }

        // Zoom badge + pan track when zoomed
        if self.zoom > 1.05 {
            let badge = DirtyRect { x: w.saturating_sub(132), y: (vp_top + 14) as u32, w: 96, h: 38 };
            self.fb.fill_rounded_rect(badge, 19.0, pal.bg_scrim);
            let zs = format!("{:.1}×", self.zoom);
            let _ = self.tt.draw_text_styled(
                &mut self.fb, badge.x as i32, badge.y as i32 + 7, badge.w as f32, 18.0, 24.0, 600, false,
                TextAlign::Center, &zs, [244, 240, 230, 255], 0, h as i32,
            );
            let track_y = (vp_bot - 10).max(0) as u32;
            self.fb.fill_rounded_rect(DirtyRect { x: 96, y: track_y, w: w.saturating_sub(192), h: 5 }, 2.5, pal.accent_solid);
        }

        // Bottom cue (Question) or 4-pill rear-ergonomic Rating Dock (Answer)
        if !self.revealed {
            let cy = (h.saturating_sub(42)) as i32;
            let cx = (w / 2 - 58) as i32;
            self.fb.draw_button_cap(&mut self.tt, cx, cy, 30, 30, "A", true, pal.border_strong, pal.text_secondary);
            let _ = self.tt.draw_text_styled(
                &mut self.fb, cx + 40, cy + 2, 120.0, mt.px, mt.line_h, 400, false, TextAlign::Left,
                "Reveal", pal.text_secondary, 0, h as i32,
            );
        } else {
            let dock_y = h.saturating_sub(84);
            let gap = 12u32;
            let pill_w = (w.saturating_sub(48 + gap * 3)) / 4;
            let pill_h = 74u32;
            let grades = [
                ("L2", "Again", &card.interval_labels[0], pal.grade_again, pal.grade_again_bg),
                ("L1", "Hard", &card.interval_labels[1], pal.grade_hard, pal.grade_hard_bg),
                ("R1", "Good", &card.interval_labels[2], pal.grade_good, pal.grade_good_bg),
                ("R2", "Easy", &card.interval_labels[3], pal.grade_easy, pal.grade_easy_bg),
            ];
            for (i, (cap, name, ivl, fg, bg)) in grades.iter().enumerate() {
                let x = 24 + (i as u32) * (pill_w + gap);
                self.fb.fill_rounded_rect(DirtyRect { x, y: dock_y, w: pill_w, h: pill_h }, RADIUS_MD, *bg);
                self.fb.draw_button_cap(&mut self.tt, (x + 28) as i32, (dock_y + 21) as i32, 44, 32, cap, false, *fg, *fg);
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, (x + 84) as i32, (dock_y + 11) as i32, (pill_w.saturating_sub(92)) as f32,
                    lb.px, lb.line_h, 600, false, TextAlign::Left, name, *fg, 0, h as i32,
                );
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, (x + 84) as i32, (dock_y + 40) as i32, (pill_w.saturating_sub(92)) as f32,
                    mt.px * 0.9, mt.line_h, 400, false, TextAlign::Left, ivl, *fg, 0, h as i32,
                );
            }
        }
    }

    fn render_stats(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 56, 480.0, hd.px, hd.line_h, 600, false, TextAlign::Left, "Study stats", pal.text_primary, 0, h as i32);
        let _ = self.tt.draw_text_styled(&mut self.fb, w.saturating_sub(320) as i32, 72, 272.0, mt.px, mt.line_h, 400, false, TextAlign::Right, "All decks - Today", pal.text_secondary, 0, h as i32);

        let st = &self.cached_stats;
        let ret_s = match st.retention_pct {
            Some(p) => format!("{p}%"),
            None => "--".to_string(),
        };
        let metrics = [
            (st.reviews_today.to_string(), "Reviews"),
            (format!("{} min", st.study_mins_today), "Study time"),
            (ret_s, "Retention"),
        ];
        for (i, (val, cap)) in metrics.iter().enumerate() {
            let x = 48 + (i as i32) * 312;
            let _ = self.tt.draw_text_styled(&mut self.fb, x, 142, 280.0, hd.px, hd.line_h, 600, false, TextAlign::Left, val, pal.text_primary, 0, h as i32);
            let _ = self.tt.draw_text_styled(&mut self.fb, x, 200, 280.0, mt.px, mt.line_h, 400, false, TextAlign::Left, cap, pal.text_secondary, 0, h as i32);
        }

        self.fb.draw_hline(48, 256, w.saturating_sub(96), pal.border_subtle);
        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 276, 400.0, lb.px, lb.line_h, 600, false, TextAlign::Left, "Upcoming reviews", pal.text_primary, 0, h as i32);

        // 7-day bar chart
        let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let max_v = st.upcoming_7d.iter().copied().max().unwrap_or(1).max(1);
        let slot_w = w.saturating_sub(96) / 7;
        for (i, &val) in st.upcoming_7d.iter().enumerate() {
            let x = 48 + (i as u32) * slot_w + 18;
            let bw = slot_w.saturating_sub(36);
            let bh = ((val as f32 / max_v as f32) * 90.0).round().max(12.0) as u32;
            let by = 456u32.saturating_sub(bh);
            self.fb.fill_rounded_rect(DirtyRect { x, y: by, w: bw, h: bh }, RADIUS_SM, pal.accent_solid);
            let _ = self.tt.draw_text_styled(&mut self.fb, x as i32, (by - 28) as i32, bw as f32, mt.px * 0.9, mt.line_h, 400, false, TextAlign::Center, &val.to_string(), pal.text_secondary, 0, h as i32);
            let _ = self.tt.draw_text_styled(&mut self.fb, x as i32, 466, bw as f32, mt.px * 0.9, mt.line_h, 400, false, TextAlign::Center, days[i], pal.text_secondary, 0, h as i32);
        }

        self.fb.draw_hline(48, 514, w.saturating_sub(96), pal.border_subtle);
        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 534, 340.0, lb.px, lb.line_h, 600, false, TextAlign::Left, "Last 16 weeks", pal.text_primary, 0, h as i32);
        let streak_s = format!("{}-day streak", st.streak_days);
        let _ = self.tt.draw_text_styled(&mut self.fb, (w - 340) as i32, 534, 292.0, lb.px, lb.line_h, 600, false, TextAlign::Right, &streak_s, pal.text_primary, 0, h as i32);

        // 16x7 heatmap (28 cols x 4 rows for crisp 24px cells at 1024px width)
        let cols = 28u32;
        let cell = 24u32;
        let gap = 8u32;
        for idx in 0..112usize {
            let c = (idx as u32) % cols;
            let r = (idx as u32) / cols;
            let x = 48 + c * (cell + gap);
            let y = 582 + r * (cell + gap);
            let v = st.heatmap_112d[idx];
            let color = if v == 0 {
                pal.bg_surface
            } else if v < 10 {
                pal.plot_wash
            } else {
                pal.accent_solid
            };
            self.fb.fill_rounded_rect(DirtyRect { x, y, w: cell, h: cell }, 4.0, color);
        }
    }


    fn render_slides(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        if let Some(doc) = self.slides.open_doc.clone() {
            let bg = if doc.night_invert { [18, 20, 19, 255] } else { pal.bg_canvas };
            self.fb.fill_rect(DirtyRect::full(w, h), bg);
            match self.slides.current_page_rgba(w, h) {
                Ok((iw, ih, rgba)) => {
                    let ox = (w as i32 - iw as i32) / 2 - doc.pan_x;
                    let oy = (h as i32 - ih as i32) / 2 - doc.pan_y;
                    let dst_w = w as i32;
                    let dst_h = h as i32;
                    let fb_w_usize = w as usize;
                    let dst_buf = self.fb.pixels_mut();
                    for sy in 0..ih as i32 {
                        let dy = oy + sy;
                        if dy < 0 || dy >= dst_h {
                            continue;
                        }
                        for sx in 0..iw as i32 {
                            let dx = ox + sx;
                            if dx < 0 || dx >= dst_w {
                                continue;
                            }
                            let si = ((sy as u32 * iw + sx as u32) * 4) as usize;
                            let di = (dy as usize * fb_w_usize + dx as usize) * 4;
                            if doc.night_invert {
                                dst_buf[di] = 255 - rgba[si];
                                dst_buf[di + 1] = 255 - rgba[si + 1];
                                dst_buf[di + 2] = 255 - rgba[si + 2];
                                dst_buf[di + 3] = 255;
                            } else {
                                dst_buf[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
                            }
                        }
                    }
                    self.fb.mark_dirty(DirtyRect::full(w, h));
                }
                Err(e) => {
                    let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
                    let _ = self.tt.draw_text_styled(
                        &mut self.fb, 48, (h / 2) as i32 - 20, (w - 96) as f32,
                        lb.px, lb.line_h, 600, false, TextAlign::Center,
                        &format!("Slide render error: {e}"), pal.status_error, 0, h as i32,
                    );
                }
            }
            if doc.show_hud {
                let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
                let top_bar = DirtyRect { x: 24, y: 16, w: w.saturating_sub(48), h: 48 };
                self.fb.fill_rounded_rect(top_bar, RADIUS_MD, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(top_bar, RADIUS_MD, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, 42, 26, (w.saturating_sub(360)) as f32,
                    mt.px, mt.line_h, 600, false, TextAlign::Left,
                    &doc.title, pal.text_primary, 16, 64,
                );
                let mut badge = format!("Slide {} / {}", doc.current_page, doc.page_count);
                if doc.zoom > 1.01 {
                    badge.push_str(&format!(" · {:.1}x", doc.zoom));
                }
                if doc.night_invert {
                    badge.push_str(" · Night");
                }
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, (w - 320) as i32, 26, 280.0,
                    mt.px, mt.line_h, 600, false, TextAlign::Right,
                    &badge, pal.accent_solid, 16, 64,
                );
                let track = DirtyRect { x: 48, y: h.saturating_sub(24), w: w.saturating_sub(96), h: 6 };
                self.fb.fill_rounded_rect(track, 3.0, pal.border_subtle);
                let frac = (doc.current_page as f32 / doc.page_count.max(1) as f32).clamp(0.0, 1.0);
                let fw = ((track.w as f32) * frac).round().max(8.0) as u32;
                self.fb.fill_rounded_rect(DirtyRect { x: track.x, y: track.y, w: fw.min(track.w), h: 6 }, 3.0, pal.accent_solid);
            }
            return;
        }

        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let crumb = self.slides.breadcrumb();
        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 52, (w - 96) as f32, hd.px, hd.line_h, 600, false, TextAlign::Left, &crumb, pal.text_primary, 0, 118);

        if self.slides.entries.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 220, (w - 96) as f32,
                rw.px, rw.line_h, 400, false, TextAlign::Center,
                "No PDF slides found in /data/study/Slides", pal.text_secondary, 120, h as i32,
            );
            return;
        }

        let row_h = 68u32;
        let visible = 8usize;
        let start = self.slides.scroll_offset;
        let end = (start + visible).min(self.slides.entries.len());
        let mut y = 124u32;
        for idx in start..end {
            let ent = self.slides.entries[idx].clone();
            let focused = idx == self.slides.selected_idx;
            let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: row_h };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let ic = if ent.is_dir { "decks" } else { "file" };
            self.fb.draw_icon(&mut self.icon_cache, ic, 68, (y + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
            let clip_y0 = y as i32;
            let clip_y1 = (y + row_h) as i32;
            let name_y = (y + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
            let val_y = (y + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
            let disp = ent.name.strip_suffix(".pdf").or_else(|| ent.name.strip_suffix(".PDF")).unwrap_or(&ent.name);
            let _ = self.tt.draw_text_styled(&mut self.fb, 108, name_y, (w - 280) as f32, rw.px * 0.92, rw.line_h, 400, false, TextAlign::Left, disp, pal.text_primary, clip_y0, clip_y1);
            let right_lbl = if ent.is_dir {
                "Open >".to_string()
            } else if let Some(lp) = ent.last_page {
                format!("p. {lp}")
            } else {
                "PDF".to_string()
            };
            let _ = self.tt.draw_text_styled(&mut self.fb, (w - 184) as i32, val_y, 120.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &right_lbl, pal.text_secondary, clip_y0, clip_y1);
            y += 72;
        }
    }

    fn render_settings(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 52, 480.0, hd.px, hd.line_h, 600, false, TextAlign::Left, "Settings", pal.text_primary, 0, 118);

        let rows: [(&str, &str, String); 8] = [
            ("sun", "Theme", self.theme_mode.label().into()),
            ("type", "Text size", self.text_scale.label().into()),
            ("motion", "Motion", self.motion_policy.label().into()),
            ("wifi", "Network", if self.wifi_enabled { "Wi-Fi".into() } else { "Offline".into() }),
            ("sync", "Anki sync", "Local ready".into()),
            ("pulse", "Power & diagnostics", "View >".into()),
            ("download", "Software updates", "Slot A (OTA dev)".into()),
            ("power", "Power & restart", "Reboot / Off >".into()),
        ];
        let row_h = 68u32;
        let mut y = 124u32;
        for (i, (ic, name, val)) in rows.iter().enumerate() {
            let focused = i == self.settings_idx;
            let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: row_h };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            self.fb.draw_icon(&mut self.icon_cache, ic, 68, (y + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
            let name_y = (y + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
            let val_y = (y + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
            let clip_y0 = y as i32;
            let clip_y1 = (y + row_h) as i32;
            let _ = self.tt.draw_text_styled(&mut self.fb, 108, name_y, 380.0, rw.px, rw.line_h, 400, false, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
            let _ = self.tt.draw_text_styled(&mut self.fb, (w - 504) as i32, val_y, 440.0, mt.px, mt.line_h, 400, false, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
            y += 72;
        }
    }

    fn render_power_hud(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 56, 680.0, hd.px, hd.line_h, 600, false, TextAlign::Left, "Power & diagnostics", pal.text_primary, 0, h as i32);
        let t = &self.last_telemetry;
        let rows = [
            ("Process memory", format!("PSS {:.1} MiB - Peak {:.1} MiB", t.proc.pss_kib as f64 / 1024.0, t.proc.vm_hwm_kib as f64 / 1024.0)),
            ("System memory", format!("{:.0} MiB free / {:.0} MiB total", t.mem_available_kib as f64 / 1024.0, t.mem_total_kib as f64 / 1024.0)),
            ("Threads & wakes", format!("{} threads - {} vol ctxt", t.proc.threads, t.proc.voluntary_ctxt_switches)),
            ("CPU governor", t.cpu_governor.clone().unwrap_or_else(|| "n/a".into())),
            ("Battery & power", {
                let pct_s = t.battery_capacity_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "--".into());
                let pwr_s = t.battery_power_mw.map(|mw| format!("{:.2} W ({mw} mW)", mw as f64 / 1000.0)).unwrap_or_else(|| "-- mW".into());
                format!("{pct_s} · {pwr_s}")
            }),
            ("Board & display", format!("{} · {}×{}", self.platform.profile().model_id, w, h)),
            ("Media & icon cache", format!("{} KiB media · {} KiB icons", self.media_cache.used_bytes() / 1024, self.icon_cache.used_bytes() / 1024)),
        ];
        let mut y = 148u32;
        for (name, val) in rows {
            self.fb.draw_hline(48, y + 66, w.saturating_sub(96), pal.border_subtle);
            let clip_y0 = y as i32;
            let clip_y1 = (y + 66) as i32;
            let _ = self.tt.draw_text_styled(&mut self.fb, 56, (y + 16) as i32, 300.0, rw.px * 0.9, rw.line_h, 400, false, TextAlign::Left, name, pal.text_secondary, clip_y0, clip_y1);
            let _ = self.tt.draw_text_styled(&mut self.fb, 364, (y + 18) as i32, w.saturating_sub(420) as f32, mt.px, mt.line_h, 600, false, TextAlign::Right, &val, pal.text_primary, clip_y0, clip_y1);
            y += 72;
        }
    }

    fn render_overlay(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        // Single-pass translucent scrim (zero per-frame blur!)
        self.fb.fill_rect_alpha(DirtyRect::full(w, h), pal.bg_scrim);

        let pw = 760u32.min(w.saturating_sub(48));
        let px = (w - pw) / 2;
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        match self.overlay {
            Overlay::CardActions => {
                let ph = 556u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 32) as i32, (py + 26) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Card actions", pal.text_primary, 0, h as i32);
                let items = [
                    ("undo", "Undo last rating"),
                    ("flag", "Flag >"),
                    ("pause", "Suspend card"),
                    ("pause", "Suspend note"),
                    ("bury", "Bury card"),
                    ("hint", if self.hints_expanded { "Hide hint" } else { "Show hint" }),
                    ("audio", "Replay audio"),
                ];
                let mut ry = py + 96;
                for (i, (ic, lbl)) in items.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 60 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (px + 42) as i32, (ry + 18) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 80) as i32, (ry + 12) as i32, (pw - 120) as f32, rw.px * 0.92, rw.line_h, 400, false, TextAlign::Left, lbl, pal.text_primary, 0, h as i32);
                    ry += 62;
                }
            }
            Overlay::FlagPicker => {
                let ph = 590u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Flag card", pal.text_primary, 0, h as i32);
                let mut ry = py + 90;
                for i in 0..8usize {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 56 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    if i < 7 {
                        self.fb.fill_circle((px + 54) as f32, (ry + 28) as f32, 9.0, pal.flags[i]);
                    }
                    let name = if i < 7 { FLAG_NAMES[i] } else { "Clear flag" };
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 80) as i32, (ry + 12) as i32, (pw - 120) as f32, rw.px * 0.9, rw.line_h, 400, false, TextAlign::Left, name, pal.text_primary, 0, h as i32);
                    ry += 58;
                }
            }
            Overlay::QuickSwitcher => {
                let ph = 596u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Quick switcher", pal.text_primary, 0, h as i32);
                let items = [
                    ("menu", "Home"),
                    ("decks", "Decks"),
                    ("card", "Resume review"),
                    ("file", "Slides"),
                    ("stats", "Study stats"),
                    ("settings", "Settings"),
                ];
                let mut ry = py + 92;
                for (i, (ic, lbl)) in items.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 64 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (px + 42) as i32, (ry + 20) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 80) as i32, (ry + 14) as i32, (pw - 120) as f32, rw.px * 0.92, rw.line_h, 400, false, TextAlign::Left, lbl, pal.text_primary, 0, h as i32);
                    ry += 66;
                }
                // Background audio mini-player footer
                self.fb.draw_hline(px + 32, ry + 12, pw - 64, pal.border_subtle);
                self.fb.draw_icon(&mut self.icon_cache, "audio", (px + 36) as i32, (ry + 30) as i32, 22, Some(pal.text_secondary));
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 70) as i32, (ry + 28) as i32, 460.0, mt.px, mt.line_h, 600, false, TextAlign::Left, "Background audio - Idle", pal.text_primary, 0, h as i32);
                let vol_s = format!("Volume {}%", self.volume_pct);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + pw - 220) as i32, (ry + 28) as i32, 184.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &vol_s, pal.text_secondary, 0, h as i32);
            }
            Overlay::QuickControls => {
                let ph = 616u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 32) as i32, (py + 20) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Quick controls", pal.text_primary, py as i32, (py + 80) as i32);
                let items: [(&str, &str, Option<u8>, String); 5] = [
                    ("sun", "Brightness", Some(self.brightness_pct), format!("{}%", self.brightness_pct)),
                    ("volume", "Volume", Some(self.volume_pct), format!("{}%", self.volume_pct)),
                    ("moon", "Theme", None, self.theme_mode.label().into()),
                    ("wifi", "Network", None, if self.wifi_enabled { "Wi-Fi".into() } else { "Offline".into() }),
                    ("power", "Power & restart", None, "Open >".into()),
                ];
                let row_h = 60u32;
                let mut ry = py + 84;
                for (i, (ic, lbl, slider, val)) in items.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (px + 42) as i32, (ry + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + row_h) as i32;
                    let lbl_y = (ry + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
                    let val_y = (ry + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 80) as i32, lbl_y, 240.0, rw.px * 0.9, rw.line_h, 400, false, TextAlign::Left, lbl, pal.text_primary, clip_y0, clip_y1);
                    if let Some(pct) = slider {
                        let tx = px + 330;
                        let tw = 210u32;
                        self.fb.fill_rounded_rect(DirtyRect { x: tx, y: ry + 26, w: tw, h: 8 }, 4.0, pal.border_subtle);
                        let fw = ((tw as f32) * (*pct as f32 / 100.0)).round() as u32;
                        if fw > 0 {
                            self.fb.fill_rounded_rect(DirtyRect { x: tx, y: ry + 26, w: fw, h: 8 }, 4.0, pal.accent_solid);
                        }
                        let _ = self.tt.draw_text_styled(&mut self.fb, (px + pw - 140) as i32, val_y, 104.0, mt.px, mt.line_h, 400, false, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
                    } else {
                        let _ = self.tt.draw_text_styled(&mut self.fb, (px + pw - 336) as i32, val_y, 300.0, mt.px, mt.line_h, 400, false, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
                    }
                    ry += 64;
                }
                // Tucked-away controller reference (never clutters the study screen!)
                self.fb.draw_hline(px + 32, ry + 10, pw - 64, pal.border_subtle);
                let left_ref = ["A - Reveal / select", "B - Back", "X - Undo", "Y - Actions"];
                let right_ref = ["L2 - Again / L1 - Hard", "R1 - Good / R2 - Easy", "START - Switcher", "POWER - Restart / Off"];
                for i in 0..4 {
                    let ly = (ry + 22 + (i as u32) * 32) as i32;
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 36) as i32, ly, 310.0, mt.px * 0.88, mt.line_h, 400, false, TextAlign::Left, left_ref[i], pal.text_secondary, ly, ly + 30);
                    let _ = self.tt.draw_text_styled(&mut self.fb, (px + 390) as i32, ly, 330.0, mt.px * 0.88, mt.line_h, 400, false, TextAlign::Left, right_ref[i], pal.text_secondary, ly, ly + 30);
                }
            }
            Overlay::PowerConfirm => {
                let mpw = 620u32.min(w.saturating_sub(48));
                let mph = 368u32;
                let mpx = (w - mpw) / 2;
                let mpy = (h.saturating_sub(mph)) / 2;
                let panel = DirtyRect { x: mpx, y: mpy, w: mpw, h: mph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 32) as i32, (mpy + 24) as i32, (mpw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Power & restart", pal.text_primary, mpy as i32, (mpy + 76) as i32);
                let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 32) as i32, (mpy + 78) as i32, (mpw - 64) as f32, mt.px * 0.92, mt.line_h, 400, false, TextAlign::Left, "Study progress and database will be saved safely.", pal.text_secondary, (mpy + 72) as i32, (mpy + 116) as i32);
                let opts = [
                    ("close", "Cancel", "Return to StudyOS"),
                    ("sync", "Restart device", "Save & reboot"),
                    ("power", "Power off", "Save & shut down"),
                ];
                let row_h = 68u32;
                let mut ry = mpy + 128;
                for (i, (ic, lbl, sub)) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: mpx + 24, y: ry, w: mpw - 48, h: row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (mpx + 42) as i32, (ry + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + row_h) as i32;
                    let lbl_y = (ry + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
                    let sub_y = (ry + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 80) as i32, lbl_y, 240.0, rw.px * 0.92, rw.line_h, 500, false, TextAlign::Left, lbl, pal.text_primary, clip_y0, clip_y1);
                    let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + mpw - 280) as i32, sub_y, 240.0, mt.px, mt.line_h, 400, false, TextAlign::Right, sub, pal.text_secondary, clip_y0, clip_y1);
                    ry += 72;
                }
            }
            Overlay::ClockRecovery => {
                let bx = w.saturating_sub(520) / 2;
                let by = h.saturating_sub(240) / 2;
                let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
                self.fb.fill_rounded_rect(DirtyRect { x: bx, y: by, w: 520.min(w), h: 240.min(h) }, RADIUS_LG, pal.bg_elevated);
                let _ = self.tt.draw_text_styled(&mut self.fb, bx as i32 + 28, by as i32 + 24, 464.0, lb.px, lb.line_h, 600, false, TextAlign::Left, "Offline clock recovery required", pal.text_primary, 0, h as i32);
                let msg = format!("Target UNIX time: {} (Left/Right: +-1h, Confirm: Apply)", self.clock_recovery_unix);
                let _ = self.tt.draw_text_styled(&mut self.fb, bx as i32 + 28, by as i32 + 96, 464.0, mt.px, mt.line_h, 400, false, TextAlign::Left, &msg, pal.text_secondary, 0, h as i32);
            }
            Overlay::None => {}
        }
    }

    pub fn latency_percentiles_us(&self) -> (u64, u64, u64) {
        if self.latencies_us.is_empty() {
            return (0, 0, 0);
        }
        let mut s = self.latencies_us.clone();
        s.sort_unstable();
        (s[s.len() / 2], s[(s.len() * 95) / 100], s[(s.len() * 99) / 100])
    }

    pub fn close(self) -> Result<(), String> {
        let mono = self.clock.mono_secs();
        self.backend.close(mono)
    }
}

pub fn sample_all_threads_ctxt_switches() -> (usize, u64, u64) {
    let m = ultrax_telemetry::sample_proc_metrics();
    (m.threads as usize, m.voluntary_ctxt_switches, m.nonvoluntary_ctxt_switches)
}
