//! Unified backend-driven StudyOS multi-activity shell implementing the Warm Paper /
//! Low-Glare Charcoal design system (`assets/design/tokens.json`), 42 embedded SVG icons,
//! Atkinson Hyperlegible Next + DejaVu fallback typography, real Anki 26.11 FSRS intervals,
//! hierarchical deck tree, student stats, and handheld-ergonomic overlays.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use ultrax_anki_adapter::{
    CardId, DeckId, DeckRow, DueCounts, PresentedCard, StudentStats, StudyBackend, StudyClock,
    StudyGrade,
};
use ultrax_platform::{LinuxPlatform, Platform};
use ultrax_shared_study::BoundedByteCache;
use ultrax_telemetry::{sample_system_telemetry, SystemTelemetrySnapshot};
use ultrax_ui::icons::IconCache;
use ultrax_ui::theme::{
    AccentColor, MotionPolicy, TextScale, ThemeMode, ThemePalette, TypeMetrics, TypeRole, FOCUS_STROKE_PX,
    RADIUS_LG, RADIUS_MD, RADIUS_SM,
};
use ultrax_ui::{DirtyRect, Framebuffer, TextAlign, TrueTypeRenderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Home,
    AnkiReview,
    DeckSelect,
    DeckOptions,
    Slides,
    Media,
    Notebooks,
    Reader,
    Inbox,
    Files,
    YouTube,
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
            Activity::DeckOptions => "Deck Options",
            Activity::Slides => "Slides",
            Activity::Media => "Media",
            Activity::Notebooks => "Notebooks",
            Activity::Reader => "Reader",
            Activity::Inbox => "Inbox",
            Activity::Files => "Files",
            Activity::YouTube => "YouTube",
            Activity::Stats => "Study stats",
            Activity::PowerHud => "Power & diagnostics",
            Activity::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Root,
    Display,
    Network,
    WifiScan,
    Audio,
    Study,
    Storage,
    Battery,
    Clock,
    Apps,
    System,
}

impl SettingsPage {
    pub fn title(self) -> &'static str {
        match self {
            SettingsPage::Root => "Settings",
            SettingsPage::Display => "Appearance & Display",
            SettingsPage::Network => "Wi-Fi & Network",
            SettingsPage::WifiScan => "Available Networks",
            SettingsPage::Audio => "Audio",
            SettingsPage::Study => "Anki & Study",
            SettingsPage::Storage => "Storage",
            SettingsPage::Battery => "Battery & Power",
            SettingsPage::Clock => "Date, Time & Timezone",
            SettingsPage::Apps => "Apps & Modules",
            SettingsPage::System => "System & Updates",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPowerRequest {
    Reboot,
    PowerOff,
}


const TIMEZONES: &[(&str, &str, i32)] = &[
    ("America/Phoenix", "MST (UTC-7)", -7 * 3600),
    ("America/Los_Angeles", "PT (UTC-8)", -8 * 3600),
    ("America/Denver", "MT (UTC-7)", -7 * 3600),
    ("America/Chicago", "CT (UTC-6)", -6 * 3600),
    ("America/New_York", "ET (UTC-5)", -5 * 3600),
    ("UTC", "UTC (UTC+0)", 0),
    ("Europe/London", "GMT (UTC+0)", 0),
];

fn format_local_clock(unix_secs: i64, tz_offset_secs: i32) -> (String, String) {
    let local = unix_secs.saturating_add(tz_offset_secs as i64);
    let day_secs = local.rem_euclid(86_400);
    let hh = day_secs / 3600;
    let mm = (day_secs % 3600) / 60;
    let time_24 = format!("{hh:02}:{mm:02}");
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm)
    let z = local.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if m <= 2 { y + 1 } else { y };
    let months = ["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"];
    let mon = months.get((m.saturating_sub(1)) as usize).copied().unwrap_or("Jan");
    let full = format!("{mon} {d:02}, {yr} · {hh:02}:{mm:02}");
    (time_24, full)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct PersistedSettings {
    schema_version: u32,
    theme_mode: String,
    text_scale: String,
    motion_policy: String,
    brightness_pct: u8,
    volume_pct: u8,
    wifi_enabled: bool,
    nerds_mode: bool,
    audio_output: String,
    timezone_idx: usize,
    accent_color: String,
    anki_sync_user: String,
    display_timeout_mins: u16,
    keep_screen_on_video: bool,
    registry_cfg: crate::registry::AppRegistryConfig,
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            schema_version: 2,
            theme_mode: "light".into(),
            text_scale: "default".into(),
            motion_policy: "standard".into(),
            brightness_pct: 65,
            volume_pct: 65,
            wifi_enabled: false,
            nerds_mode: false,
            audio_output: "speaker".into(),
            timezone_idx: 0,
            accent_color: "sage".into(),
            anki_sync_user: String::new(),
            display_timeout_mins: 5,
            keep_screen_on_video: false,
            registry_cfg: crate::registry::AppRegistryConfig::default(),
        }
    }
}

impl PersistedSettings {
    fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize settings: {e}"))?;
        ultrax_storage::write_atomic_durable(path, json.as_bytes())
            .map_err(|e| format!("save settings: {e}"))
    }

    fn to_theme_mode(&self) -> ThemeMode {
        match self.theme_mode.as_str() {
            "dark" => ThemeMode::Dark,
            "pure_light" => ThemeMode::PureLight,
            "true_black" => ThemeMode::TrueBlack,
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
pub enum DisplayPowerState {
    Active,
    Dim,
    ScreenOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    CardActions,
    FlagPicker,
    QuickSwitcher,
    QuickControls,
    Help,
    DeckActions,
    YouTubeActions,
    ClockRecovery,
    PowerConfirm,
    Osk,
    FileActions,
    DeleteConfirm,
    CardInfo,
    SyncConflict,
    SyncProgress,
    ResetDeckConfirm,
}

pub struct ActiveSyncJob {
    pub status: Arc<Mutex<String>>,
    pub cancel: Arc<AtomicBool>,
    pub rx: mpsc::Receiver<Result<ultrax_sync::SyncOutcome, String>>,
    pub dummy_ckpt: PathBuf,
    pub started: Instant,
    pub last_tick: Instant,
    pub spinner_idx: u8,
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
    ResetZoom,
    VolumeMuteToggle,
    ToggleAudioOutput,
    ToggleHints,
    NextDeck,
    ToggleActions,
    ToggleSwitcher,
    ToggleQuickControls,
    ToggleHelp,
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

// Home tiles are driven dynamically by `AppRegistry` (crates/launcher/src/registry.rs).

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
    pub wifi_state: std::sync::Arc<std::sync::Mutex<crate::sys_tools::WifiConnectionState>>,
    pub current_card: Option<PresentedCard>,
    pub presented_card_id: Option<CardId>,
    pub frame_gen: u64,
    pub col_gen: u64,
    pub grade_armed_frame: Option<u64>,
    pub pending_grade_arm: bool,
    pub collection_available: bool,
    pub collection_error: Option<String>,
    pub registry: crate::registry::AppRegistry,
    pub media_lib: crate::study_modules_ui::MediaLibraryState,
    pub notebooks_lib: crate::study_modules_ui::NotebooksLibraryState,
    pub reader_lib: crate::study_modules_ui::ReaderLibraryState,
    pub inbox_ui: crate::study_modules_ui::InboxUiState,
    #[allow(dead_code)]
    pub source_links: crate::source_links::SourceLinkIndex,
    pub jump_stack: crate::source_links::JumpReturnStack,
    pub recent_activities: Vec<Activity>,
    pub display_state: DisplayPowerState,
    pub last_input_at: Instant,
    last_wifi_probe: Instant,
    pub display_timeout_mins: u16,
    pub keep_screen_on_video: bool,
    pub clock_recovery_unix: i64,
    pub manual_clock_anchor: Option<(i64, u64)>,
    pub cached_due: DueCounts,
    pub cached_stats: StudentStats,
    pub cached_doc: Option<ultrax_render::LayoutDocument>,
    pub media_cache: BoundedByteCache<(u32, u32, Vec<u8>)>,
    pub icon_cache: IconCache,
    pub slides: crate::slides::SlidesState,
    pub files: crate::files::FilesState,
    pub osk: Option<crate::osk::OskState>,
    pub settings_page: SettingsPage,
    pub settings_sub_idx: usize,
    pub nerds_mode: bool,
    pub wifi_networks: Vec<crate::sys_tools::WifiNetwork>,
    pub storage_cache: Option<crate::sys_tools::StorageBreakdown>,
    pub battery_history: crate::sys_tools::BatteryHistory,
    pub audio_output: crate::sys_tools::AudioOutput,
    pub accent_color: AccentColor,
    pub anki_sync_user: String,
    pub col_dir: PathBuf,
    pub sync_cfg: ultrax_sync::SyncAccountConfig,
    pub sync_cfg_path: PathBuf,
    pub pending_sync_conflict: Option<(String, Option<String>, Option<i32>)>,
    pub active_sync: Option<ActiveSyncJob>,
    pub pending_reset_deck: Option<(DeckId, String)>,
    pub deck_options_ui: Option<crate::deck_options::DeckOptionsUiState>,
    pub deck_options_return: Activity,
    pub active_deck_options: Option<ultrax_anki_adapter::DeckOptionsSnapshot>,
    pub card_info_cache: Option<ultrax_anki_adapter::CardInfoSummary>,
    pub audio_player: crate::anki_audio::AnkiAudioPlayer,
    pub reveal_elapsed_ms: Option<u32>,
    pub answer_shown_at: Option<Instant>,
    pub auto_advance_fired: bool,
    pub typed_answer: Option<String>,
    pub last_timer_sec: u32,
    pub timezone_idx: usize,
    pub volume_hud_until: Option<Instant>,
    pub slides_return_activity: Activity,
    pub youtube: crate::youtube::YouTubeState,
    pub last_battery_tick: Instant,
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
        crate::sys_tools::set_alsa_volume_pct(init_volume);
        let platform = LinuxPlatform::detect();
        let mut backend = StudyBackend::open_with_wall_hint(
            &col_path,
            &ckpt_path,
            clock.mono_secs(),
            Some(clock.wall_unix_secs()),
        )?;
        let decks = backend.list_decks().unwrap_or_default();
        let deck_rows = backend.deck_tree_rows_at(clock.wall_unix_secs()).unwrap_or_default();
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
            wifi_state: std::sync::Arc::new(std::sync::Mutex::new(if saved.wifi_enabled { crate::sys_tools::WifiConnectionState::Scanning } else { crate::sys_tools::WifiConnectionState::Off })),
            current_card,
            presented_card_id: None,
            frame_gen: 0,
            col_gen: 1,
            grade_armed_frame: None,
            pending_grade_arm: false,
            collection_available: true,
            collection_error: None,
            registry: crate::registry::AppRegistry::from_config(saved.registry_cfg.clone()),
            media_lib: crate::study_modules_ui::MediaLibraryState::new(col_dir.to_path_buf()),
            notebooks_lib: crate::study_modules_ui::NotebooksLibraryState::new(col_dir.join("Notebooks")),
            reader_lib: crate::study_modules_ui::ReaderLibraryState::new(col_dir.to_path_buf()),
            inbox_ui: crate::study_modules_ui::InboxUiState::new(col_dir.to_path_buf()),
            source_links: crate::source_links::SourceLinkIndex::load(&col_dir.join("source_links.json")),
            jump_stack: crate::source_links::JumpReturnStack::default(),
            recent_activities: vec![Activity::Home],
            display_state: DisplayPowerState::Active,
            last_input_at: Instant::now(),
            last_wifi_probe: Instant::now(),
            display_timeout_mins: saved.display_timeout_mins,
            keep_screen_on_video: saved.keep_screen_on_video,
            clock_recovery_unix: 1_770_000_000,
            manual_clock_anchor: None,
            cached_due,
            cached_stats,
            cached_doc: None,
            media_cache: BoundedByteCache::new(16 * 1024 * 1024),
            icon_cache: IconCache::new(),
            slides: crate::slides::SlidesState::new(col_dir.join("Slides"), col_dir.join("slides_state.json")),
            files: crate::files::FilesState::new(col_dir.to_path_buf()),
            osk: None,
            settings_page: SettingsPage::Root,
            settings_sub_idx: 0,
            nerds_mode: saved.nerds_mode,
            wifi_networks: Vec::new(),
            storage_cache: None,
            battery_history: crate::sys_tools::BatteryHistory::load(col_dir.join("battery_history.jsonl")),
            audio_output: crate::sys_tools::AudioOutput::from_str(&saved.audio_output),
            accent_color: AccentColor::from_str(&saved.accent_color),
            anki_sync_user: saved.anki_sync_user.clone(),
            col_dir: col_dir.to_path_buf(),
            sync_cfg: ultrax_sync::SyncAccountConfig::load(&col_dir.parent().unwrap_or(col_dir).join("anki_sync.json")),
            sync_cfg_path: col_dir.parent().unwrap_or(col_dir).join("anki_sync.json"),
            pending_sync_conflict: None,
            active_sync: None,
            pending_reset_deck: None,
            deck_options_ui: None,
            deck_options_return: Activity::DeckSelect,
            active_deck_options: None,
            card_info_cache: None,
            audio_player: crate::anki_audio::AnkiAudioPlayer::new(),
            reveal_elapsed_ms: None,
            answer_shown_at: None,
            auto_advance_fired: false,
            typed_answer: None,
            last_timer_sec: 0,
            timezone_idx: saved.timezone_idx.min(TIMEZONES.len() - 1),
            volume_hud_until: None,
            slides_return_activity: Activity::Slides,
            youtube: crate::youtube::YouTubeState::new(col_dir.join("Videos")),
            last_battery_tick: Instant::now(),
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
        app.audio_player.set_output(app.audio_output);
        crate::sys_tools::set_audio_idle();
        if app.current_card.is_none() {
            if let Some(first_due) = app
                .deck_rows
                .iter()
                .find(|d| d.new_count + d.learn_count + d.review_count > 0)
                .map(|d| d.deck_id)
            {
                if app.backend.select_deck(first_due).is_ok() {
                    let _ = app.refresh_current_card();
                }
            }
        }
        app.refresh_active_deck_options();
        if app.wifi_enabled {
            let ws = std::sync::Arc::clone(&app.wifi_state);
            std::thread::spawn(move || {
                if let Ok(mut g) = ws.lock() {
                    *g = crate::sys_tools::WifiConnectionState::Joining { ssid: "saved network".into() };
                }
                let next = match crate::sys_tools::reconnect_saved_wifi() {
                    Ok(_) => crate::sys_tools::probe_live_wifi_state(true),
                    Err(e) => crate::sys_tools::WifiConnectionState::Failed(e),
                };
                if let Ok(mut g) = ws.lock() {
                    *g = next;
                }
            });
        }
        app.record_battery_snapshot();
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



    fn record_battery_snapshot(&mut self) {
        self.last_telemetry = sample_system_telemetry();
        if let Some(pct) = self.last_telemetry.battery_capacity_pct {
            let temp_mc = self
                .last_telemetry
                .thermal_zones_mc
                .iter()
                .find(|(n, _)| n.contains("soc") || n.contains("bat"))
                .map(|(_, t)| *t as i32)
                .unwrap_or(0);
            self.battery_history.record_if_due(crate::sys_tools::BatterySample {
                ts_s: self.effective_wall_secs(),
                pct: pct.clamp(0, 100) as u8,
                uv: self.last_telemetry.battery_voltage_uv.unwrap_or(0),
                mw: self.last_telemetry.battery_power_mw.unwrap_or(0),
                temp_mc,
                charging: self
                    .last_telemetry
                    .battery_status
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case("charging"))
                    .unwrap_or(false),
            });
        }
    }

    pub fn save_settings(&mut self) {
        let ps = PersistedSettings {
            theme_mode: match self.theme_mode {
                ThemeMode::Light => "light".into(),
                ThemeMode::Dark => "dark".into(),
                ThemeMode::PureLight => "pure_light".into(),
                ThemeMode::TrueBlack => "true_black".into(),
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
            nerds_mode: self.nerds_mode,
            audio_output: self.audio_output.as_str().into(),
            timezone_idx: self.timezone_idx,
            accent_color: self.accent_color.as_str().into(),
            anki_sync_user: self.anki_sync_user.clone(),
            schema_version: 2,
            display_timeout_mins: self.display_timeout_mins,
            keep_screen_on_video: self.keep_screen_on_video,
            registry_cfg: self.registry.config.clone(),
        };
        if let Err(e) = ps.save_atomic(&self.settings_path) {
            self.toast = Some(e);
        }
    }

    fn toggle_wifi_checked(&mut self) -> Result<String, String> {
        let target = !self.wifi_enabled;
        match ultrax_platform::power::SysfsPowerControl::system_default()
            .set_wifi_soft_block(!target)
        {
            Ok(n) if n > 0 => {
                self.wifi_enabled = target;
                self.save_settings();
                if target {
                    if !crate::sys_tools::list_saved_wifi_ssids().is_empty() {
                        std::thread::spawn(|| {
                            let _ = crate::sys_tools::reconnect_saved_wifi();
                        });
                    }
                    Ok("Wi-Fi on".into())
                } else {
                    crate::sys_tools::stop_wpa_supplicant_wlan0();
                    Ok("Offline".into())
                }
            }
            Ok(_) => {
                self.wifi_enabled = false;
                Err("No Wi-Fi rfkill device detected".into())
            }
            Err(e) => Err(format!("Wi-Fi toggle failed: {e}")),
        }
    }

    fn transition_activity(&mut self, next: Activity) {
        let prev = self.activity;
        if prev != next {
            if prev == Activity::Media && self.media_lib.player.is_active() {
                let _ = self.media_lib.player.enter_audio_only_mode();
            } else if prev == Activity::YouTube && self.youtube.player.is_active() {
                let _ = self.youtube.player.enter_audio_only_mode();
            }
            if next == Activity::Media && self.media_lib.player.is_active() {
                let _ = self.media_lib.player.restore_video_at_audio_time();
            } else if next == Activity::YouTube && self.youtube.player.is_active() {
                let _ = self.youtube.player.restore_video_at_audio_time();
            }
            self.recent_activities.retain(|&a| a != prev);
            self.recent_activities.insert(0, prev);
            self.recent_activities.truncate(8);
        }
        if self.activity == Activity::AnkiReview && next != Activity::AnkiReview {
            self.audio_player.stop();
            self.revealed = false;
            self.presented_card_id = None;
            self.rebuild_cached_doc();
        }
        self.activity = next;
        match next {
            Activity::PowerHud => self.last_telemetry = sample_system_telemetry(),
            Activity::Stats => self.cached_stats = self.backend.student_stats(self.effective_wall_secs()),
            Activity::DeckSelect => self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default(),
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
        self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
        self.cached_stats = self.backend.student_stats(self.effective_wall_secs());
        self.revealed = false;
        self.presented_card_id = None;
        self.scroll_y = 0;
        self.pan_x = 0;
        self.zoom = 1.0;
        self.hints_expanded = false;
        self.review_start = Instant::now();
        self.reveal_elapsed_ms = None;
        self.answer_shown_at = None;
        self.auto_advance_fired = false;
        self.typed_answer = None;
        self.last_timer_sec = 0;
        self.audio_player.stop();
        if self.activity == Activity::AnkiReview {
            if let Some(c) = &self.current_card {
                let autoplay = self.active_deck_options.as_ref().map(|o| !o.disable_autoplay).unwrap_or(true);
                if autoplay {
                    let q_sounds = crate::anki_audio::extract_sound_files(&c.question_html);
                    if !q_sounds.is_empty() {
                        self.audio_player.play_files(&self.media_dir, q_sounds);
                    }
                }
            }
        }
        self.rebuild_cached_doc();
        Ok(())
    }


    pub fn total_collection_due(&self) -> DueCounts {
        let mut n = 0usize;
        let mut l = 0usize;
        let mut r = 0usize;
        for row in &self.deck_rows {
            if row.level == 0 {
                n += row.new_count as usize;
                l += row.learn_count as usize;
                r += row.review_count as usize;
            }
        }
        if n + l + r == 0 {
            self.cached_due.clone()
        } else {
            DueCounts {
                new_count: n,
                learning_count: l,
                review_count: r,
            }
        }
    }

    pub fn apply_audio_output_setting(&self) {
        self.audio_player.set_output(self.audio_output);
        if self.audio_player.is_playing()
            || self.youtube.player.snapshot.running
            || self.media_lib.player.snapshot.running
        {
            crate::sys_tools::set_audio_output(self.audio_output);
        } else {
            crate::sys_tools::set_audio_idle();
        }
    }


    /// Called immediately AFTER `presenter.present(&mut app.fb)` succeeds (P0 03, §05).
    /// Arms grading for a revealed card only once its answer pixels have actually been presented.

    pub fn is_fullscreen_video_active(&mut self) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff || self.overlay != Overlay::None {
            return false;
        }
        let media_vid = self.activity == Activity::Media
            && self.media_lib.active.is_some()
            && self.media_lib.player.is_active()
            && self.media_lib.player.snapshot.vid_enabled;
        let yt_vid = self.activity == Activity::YouTube
            && self.youtube.player.is_active()
            && self.youtube.player.snapshot.vid_enabled;
        media_vid || yt_vid
    }

    /// Reads the ACTUAL active OTA slot from `/opt/ultrax/current` symlink (never hardcodes Slot A!).
    pub fn read_live_ota_slot_label() -> String {
        if let Ok(target) = std::fs::read_link("/opt/ultrax/current") {
            let t = target.to_string_lossy();
            let slot = t.rsplit('/').next().unwrap_or(&t);
            let ver = std::fs::read_to_string("/opt/ultrax/current/version.txt")
                .map(|v| v.trim().to_string())
                .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
            format!("{slot} · v{ver}")
        } else {
            format!("dev · v{}", env!("CARGO_PKG_VERSION"))
        }
    }

    /// Returns dynamic, enabled recent tasks for Quick Switcher (START), highlighting previous task first.
    pub fn switcher_items(&self) -> Vec<(Activity, String)> {
        let mut out: Vec<(Activity, String)> = Vec::new();
        let is_act_enabled = |a: Activity| -> bool {
            match a {
                Activity::AnkiReview | Activity::DeckSelect | Activity::DeckOptions | Activity::Stats => {
                    self.registry.is_enabled(crate::registry::AppId::Anki)
                }
                Activity::Slides => self.registry.is_enabled(crate::registry::AppId::Slides),
                Activity::Media => self.registry.is_enabled(crate::registry::AppId::Media),
                Activity::Notebooks => self.registry.is_enabled(crate::registry::AppId::Notebooks),
                Activity::Reader => self.registry.is_enabled(crate::registry::AppId::Reader),
                Activity::Inbox => self.registry.is_enabled(crate::registry::AppId::Inbox),
                Activity::YouTube => self.registry.is_enabled(crate::registry::AppId::YouTube),
                Activity::Home | Activity::Files | Activity::Settings | Activity::PowerHud => true,
            }
        };
        let status_for = |a: Activity| -> String {
            match a {
                Activity::Media if self.media_lib.player.snapshot.running => {
                    if self.media_lib.player.snapshot.paused { "Paused".into() } else { "Playing".into() }
                }
                Activity::YouTube if self.youtube.player.snapshot.running => {
                    if self.youtube.player.snapshot.paused { "Paused".into() } else { "Playing".into() }
                }
                _ => "Saved".into(),
            }
        };
        for &act in &self.recent_activities {
            if act != self.activity && is_act_enabled(act) && !out.iter().any(|(x, _)| *x == act) {
                out.push((act, status_for(act)));
            }
        }
        if self.activity != Activity::Home && !out.iter().any(|(x, _)| *x == Activity::Home) {
            out.push((Activity::Home, "Home".into()));
        }
        if out.is_empty() {
            out.push((Activity::Home, "Home".into()));
        }
        out.truncate(6);
        out
    }

    pub fn enter_screen_off(&mut self) {
        self.display_state = DisplayPowerState::ScreenOff;
        self.disarm_grading();
        let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(0);
        let _ = self.media_lib.player.enter_audio_only_mode();
        let _ = self.youtube.player.enter_audio_only_mode();
    }

    pub fn wake_from_screen_off(&mut self) {
        self.display_state = DisplayPowerState::Active;
        self.last_input_at = Instant::now();
        let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(self.brightness_pct);
        if self.activity == Activity::Media {
            let _ = self.media_lib.player.restore_video_at_audio_time();
        } else if self.activity == Activity::YouTube {
            let _ = self.youtube.player.restore_video_at_audio_time();
        }
        if self.activity == Activity::AnkiReview && self.revealed && self.overlay == Overlay::None {
            self.pending_grade_arm = true;
            self.grade_armed_frame = None;
        }
    }

    pub fn link_current_card_to_slide(&mut self, rel_path: &str, page: u32) -> Result<String, String> {
        let Some(card) = &self.current_card else {
            return Err("No active card to link".into());
        };
        let label = format!("{} · p.{}", rel_path.rsplit('/').next().unwrap_or(rel_path), page);
        self.source_links.set_link(
            "default",
            card.card_id.0,
            0,
            crate::source_links::SourceLink {
                provider: crate::source_links::SourceProvider::Slides,
                item_id: rel_path.to_string(),
                anchor: page.to_string(),
                content_fingerprint: String::new(),
                label: label.clone(),
            },
        );
        self.source_links.save(&self.col_dir.join("source_links.json"))?;
        self.toast = Some(format!("Linked card to {label}"));
        Ok(format!("Linked to {label}"))
    }

    pub fn open_linked_source_for_current_card(&mut self) -> Result<String, String> {
        let Some(card) = &self.current_card else {
            return Err("No active card".into());
        };
        let Some(link) = self.source_links.get_link("default", card.card_id.0, 0).cloned() else {
            return Err("No source linked to this card yet".into());
        };
        self.jump_stack.push(crate::source_links::JumpReturnFrame {
            col_gen: self.col_gen,
            card_id: card.card_id.0,
            was_revealed: self.revealed,
            scroll_y: self.scroll_y,
        });
        self.disarm_grading();
        let full_path = self.col_dir.join("Slides").join(&link.item_id);
        let target_page: u32 = link.anchor.parse().unwrap_or(1).max(1);
        self.slides.open_path(&full_path)?;
        let _ = self.slides.jump_to_page(target_page);
        self.transition_activity(Activity::Slides);
        Ok(format!("Opened linked source {}", link.label))
    }

    pub fn mark_frame_presented(&mut self) {
        self.frame_gen = self.frame_gen.wrapping_add(1);
        if self.revealed && self.activity == Activity::AnkiReview && self.overlay == Overlay::None {
            self.grade_armed_frame = Some(self.frame_gen);
            self.pending_grade_arm = false;
        }
    }

    /// Invalidates any armed grade token (called on overlay open, activity switch, sync, or wake).
    pub fn disarm_grading(&mut self) {
        self.grade_armed_frame = None;
        self.pending_grade_arm = false;
    }

    /// Dynamic event-driven poll timeout in milliseconds (§06, P1 08).
    #[allow(dead_code)]
    pub fn next_wake_timeout_ms(&self, sticks_active: bool) -> i32 {
        if sticks_active {
            33
        } else if self.has_active_hud_timer() {
            250
        } else {
            5000
        }
    }

    pub fn has_active_hud_timer(&self) -> bool {
        if self.active_sync.is_some() {
            return true;
        }
        let anki_timer_active = self.activity == Activity::AnkiReview
            && self.overlay == Overlay::None
            && self.current_card.is_some()
            && self.active_deck_options.as_ref().map(|o| {
                o.show_timer || o.seconds_to_show_question > 0.0 || o.seconds_to_show_answer > 0.0
            }).unwrap_or(false);
        self.volume_hud_until.is_some()
            || anki_timer_active
            || self.youtube.active_job.is_some()
            || self.youtube.active_download_rx.is_some()
            || self.inbox_ui.receive_session.is_some()
            || self
                .slides
                .open_doc
                .as_ref()
                .map(|d| d.show_hud && d.hud_deadline.is_some())
                .unwrap_or(false)
    }

    pub fn tick_periodic(&mut self) -> bool {
        let mut dirty = false;
        if self.media_lib.poll_player() {
            dirty = true;
        }
        if let Some(msg) = self.youtube.poll_bg_jobs() {
            self.toast = Some(msg);
            dirty = true;
        }
        if self.youtube.player.is_active() {
            if self.youtube.player.poll_clock_throttled(Duration::from_secs(1)) {
                dirty = true;
            }
        } else if let Some(err) = self.youtube.player.snapshot.last_error.take() {
            self.toast = Some(err);
            dirty = true;
        }
        // Auto-import uploaded cookies.txt when Wi-Fi Receive is active from YouTube Account tab
        if self.inbox_ui.receive_session.is_some() {
            let prev_len = self.inbox_ui.staged.len();
            self.inbox_ui.refresh();
            if self.inbox_ui.staged.len() != prev_len {
                dirty = true;
                if self.activity == Activity::YouTube
                    && self.youtube.tab == crate::youtube::YouTubeTab::Account
                {
                    if let Some(cookie_item) = self
                        .inbox_ui
                        .staged
                        .iter()
                        .find(|i| i.route == crate::inbox::InboxRoute::YouTubeCookies)
                        .cloned()
                    {
                        match self.youtube.import_cookies_from_file(&cookie_item.staged_path) {
                            Ok(cnt) => {
                                self.inbox_ui.stop_receive();
                                self.inbox_ui.refresh();
                                self.toast = Some(format!("Signed in to YouTube ({cnt} cookies saved privately)"));
                            }
                            Err(e) => {
                                self.toast = Some(e);
                            }
                        }
                    }
                }
            }
        }
        if self.wifi_enabled && self.last_wifi_probe.elapsed() >= Duration::from_secs(10) {
            self.last_wifi_probe = Instant::now();
            let ws = std::sync::Arc::clone(&self.wifi_state);
            std::thread::spawn(move || {
                let st = crate::sys_tools::probe_live_wifi_state(true);
                if let Ok(mut g) = ws.lock() {
                    *g = st;
                }
            });
        }
        if self.display_timeout_mins > 0 && self.display_state != DisplayPowerState::ScreenOff {
            let keep_awake = (self.activity == Activity::Media && self.media_lib.keep_screen_on_video && self.media_lib.player.snapshot.running && self.media_lib.player.snapshot.vid_enabled && !self.media_lib.player.snapshot.paused)
                || (self.activity == Activity::YouTube && self.youtube.keep_screen_on_video && self.youtube.player.snapshot.running && self.youtube.player.snapshot.vid_enabled && !self.youtube.player.snapshot.paused);
            if !keep_awake {
                let timeout = Duration::from_secs((self.display_timeout_mins as u64) * 60);
                if self.last_input_at.elapsed() >= timeout {
                    self.enter_screen_off();
                    dirty = true;
                }
            }
        }
        if self.poll_background_sync() {
            dirty = true;
        }
        if let Some(until) = self.volume_hud_until {
            if Instant::now() >= until {
                self.volume_hud_until = None;
                dirty = true;
            }
        }
        if self.slides.tick_hud_timeout() {
            dirty = true;
        }
        if self.tick_anki_timers() {
            dirty = true;
        }
        if self.last_battery_tick.elapsed() >= Duration::from_secs(60) {
            self.last_battery_tick = Instant::now();
            self.record_battery_snapshot();
            if self.activity == Activity::Settings && self.settings_page == SettingsPage::Battery {
                dirty = true;
            }
        }
        dirty
    }

    pub fn refresh_active_deck_options(&mut self) {
        let did = self
            .current_card
            .as_ref()
            .map(|c| c.deck_id)
            .or_else(|| self.deck_rows.get(self.selected_deck_idx).map(|r| r.deck_id))
            .or_else(|| self.decks.first().map(|(id, _)| *id))
            .unwrap_or(DeckId(1));
        self.active_deck_options = self.backend.get_deck_options(did).ok();
    }

    pub fn open_deck_options_for(&mut self, deck_id: DeckId, return_act: Activity) -> Result<String, String> {
        let snap = self.backend.get_deck_options(deck_id)?;
        let buried = self.backend.buried_count_for_deck(deck_id);
        self.deck_options_ui = Some(crate::deck_options::DeckOptionsUiState::new(snap, buried));
        self.deck_options_return = return_act;
        self.overlay = Overlay::None;
        self.transition_activity(Activity::DeckOptions);
        Ok("Opened Deck Options".into())
    }

    fn save_and_close_deck_options(&mut self) -> Result<String, String> {
        if let Some(ui) = self.deck_options_ui.take() {
            if ui.dirty {
                self.backend.save_deck_options(&ui.snap, false)?;
                self.toast = Some("Saved deck options".into());
            }
        }
        self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
        self.refresh_active_deck_options();
        let _ = self.refresh_current_card();
        let ret = self.deck_options_return;
        self.transition_activity(ret);
        Ok("Closed Deck Options".into())
    }

    fn handle_deck_options_effect(&mut self, eff: crate::deck_options::DeckOptionsEffect) -> Result<String, String> {
        use crate::deck_options::DeckOptionsEffect;
        match eff {
            DeckOptionsEffect::None => Ok("".into()),
            DeckOptionsEffect::Changed(msg) => Ok(msg),
            DeckOptionsEffect::OpenStepsOsk { is_relearn, initial } => {
                let title = if is_relearn { "Relearning steps (e.g. 10m)" } else { "Learning steps (e.g. 1m 10m)" };
                self.osk = Some(crate::osk::OskState::new(
                    title,
                    crate::osk::OskPurpose::DeckSteps { is_relearn },
                    &initial,
                    false,
                ));
                self.overlay = Overlay::Osk;
                Ok(title.into())
            }
            DeckOptionsEffect::OptimizeFsrs => {
                let Some(ui) = self.deck_options_ui.as_mut() else {
                    return Ok("".into());
                };
                match self.backend.optimize_fsrs_for_preset(&mut ui.snap) {
                    Ok(items) => {
                        ui.dirty = true;
                        let msg = format!("Optimized FSRS ({items} review items)");
                        self.toast = Some(msg.clone());
                        Ok(msg)
                    }
                    Err(e) => {
                        self.toast = Some(e.clone());
                        Err(e)
                    }
                }
            }
            DeckOptionsEffect::SwitchPreset(new_id) => {
                let Some(ui) = self.deck_options_ui.as_mut() else {
                    return Ok("".into());
                };
                let did = ui.snap.deck_id;
                let snap = self.backend.switch_deck_preset(did, new_id)?;
                ui.snap = snap;
                ui.dirty = false;
                self.toast = Some(format!("Switched preset: {}", ui.snap.preset_name));
                Ok(format!("Preset: {}", ui.snap.preset_name))
            }
            DeckOptionsEffect::SavePreset { apply_to_children } => {
                let Some(ui) = self.deck_options_ui.as_mut() else {
                    return Ok("".into());
                };
                self.backend.save_deck_options(&ui.snap, apply_to_children)?;
                ui.dirty = false;
                self.refresh_active_deck_options();
                self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                let msg = if apply_to_children {
                    "Saved & applied to all subdecks".to_string()
                } else {
                    "Saved deck options".to_string()
                };
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            DeckOptionsEffect::UnburyDeck => {
                let Some(ui) = self.deck_options_ui.as_mut() else {
                    return Ok("".into());
                };
                let did = ui.snap.deck_id;
                self.backend.unbury_deck(did)?;
                ui.buried_count = self.backend.buried_count_for_deck(did);
                self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                self.toast = Some("Unburied cards in deck".into());
                Ok("Unburied deck".into())
            }
            DeckOptionsEffect::RequestResetDeck => {
                if let Some(ui) = self.deck_options_ui.as_ref() {
                    self.pending_reset_deck = Some((ui.snap.deck_id, ui.snap.deck_name.clone()));
                    self.overlay = Overlay::ResetDeckConfirm;
                    self.overlay_idx = 0;
                }
                Ok("Confirm reset deck progress".into())
            }
        }
    }

    fn with_closed_backend<F, R>(&mut self, f: F) -> Result<R, String>
    where
        F: FnOnce(&Path) -> Result<R, String>,
    {
        self.audio_player.stop();
        let col_path = self.col_dir.join("collection.anki2");
        let ckpt_path = self.col_dir.join("clock.ckpt");
        let mono = self.clock.mono_secs();
        let wall = self.effective_wall_secs();
        let dummy_ckpt = std::env::temp_dir().join(format!("gnosis_sync_dummy_{}.ckpt", std::process::id()));
        let placeholder = StudyBackend::open(Path::new(":memory:"), &dummy_ckpt, mono)?;
        let old = std::mem::replace(&mut self.backend, placeholder);
        let _ = old.close(mono);
        let res = f(&self.col_dir);
        let reopened = StudyBackend::open_with_wall_hint(
            &col_path,
            &ckpt_path,
            self.clock.mono_secs(),
            if wall > 0 { Some(wall) } else { None },
        )?;
        self.backend = reopened;
        let _ = std::fs::remove_file(&dummy_ckpt);
        self.col_gen = self.col_gen.wrapping_add(1);
        self.decks = self.backend.list_decks().unwrap_or_default();
        self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
        self.cached_stats = self.backend.student_stats(self.effective_wall_secs());
        self.refresh_active_deck_options();
        let _ = self.refresh_current_card();
        res
    }

    fn start_background_sync(
        &mut self,
        initial_msg: &str,
        full_dir: Option<(ultrax_sync::FullSyncDirection, Option<i32>)>,
        override_endpoint: Option<String>,
    ) -> Result<String, String> {
        if self.active_sync.is_some() {
            return Ok("Sync already in progress".into());
        }
        // Silence speaker amp BEFORE Wi-Fi TX bursts to prevent RF EMI noise
        self.audio_player.stop();
        crate::sys_tools::set_audio_idle();

        let mono = self.clock.mono_secs();
        let dummy_ckpt = std::env::temp_dir().join(format!("gnosis_sync_dummy_{}.ckpt", std::process::id()));
        let placeholder = StudyBackend::open(Path::new(":memory:"), &dummy_ckpt, mono)?;
        let old = std::mem::replace(&mut self.backend, placeholder);
        let _ = old.close(mono);

        let col_dir = self.col_dir.clone();
        let hkey = self.sync_cfg.hkey.clone();
        let ep = override_endpoint.or_else(|| self.sync_cfg.endpoint.clone());
        let status = Arc::new(Mutex::new(initial_msg.to_string()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let status_bg = status.clone();
        let cancel_bg = cancel.clone();

        let _ = std::thread::Builder::new()
            .name("anki-sync".into())
            .spawn(move || {
                let on_prog = |msg: &str| {
                    if let Ok(mut s) = status_bg.lock() {
                        *s = msg.to_string();
                    }
                };
                let res = match full_dir {
                    None => ultrax_sync::sync_with_saved_auth_progress(
                        &col_dir,
                        &hkey,
                        ep.as_deref(),
                        true,
                        &cancel_bg,
                        on_prog,
                    ),
                    Some((dir_choice, server_usn)) => ultrax_sync::resolve_full_sync_progress(
                        &col_dir,
                        &hkey,
                        ep.as_deref(),
                        dir_choice,
                        server_usn,
                        true,
                        &cancel_bg,
                        on_prog,
                    ),
                };
                let _ = tx.send(res);
            });

        self.active_sync = Some(ActiveSyncJob {
            status,
            cancel,
            rx,
            dummy_ckpt,
            started: Instant::now(),
            last_tick: Instant::now(),
            spinner_idx: 0,
        });
        self.overlay = Overlay::SyncProgress;
        Ok(initial_msg.to_string())
    }

    fn poll_background_sync(&mut self) -> bool {
        let Some(job) = self.active_sync.as_mut() else {
            return false;
        };
        match job.rx.try_recv() {
            Ok(res) => {
                let job = self.active_sync.take().unwrap();
                let col_path = self.col_dir.join("collection.anki2");
                let ckpt_path = self.col_dir.join("clock.ckpt");
                let wall = self.effective_wall_secs();
                if let Ok(reopened) = StudyBackend::open_with_wall_hint(
                    &col_path,
                    &ckpt_path,
                    self.clock.mono_secs(),
                    if wall > 0 { Some(wall) } else { None },
                ) {
                    self.backend = reopened;
                }
                let _ = std::fs::remove_file(&job.dummy_ckpt);
                self.decks = self.backend.list_decks().unwrap_or_default();
                self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                if !self.deck_rows.is_empty() {
                    self.selected_deck_idx = self.selected_deck_idx.min(self.deck_rows.len() - 1);
                } else {
                    self.selected_deck_idx = 0;
                }
                self.cached_stats = self.backend.student_stats(self.effective_wall_secs());
                self.refresh_active_deck_options();
                let _ = self.refresh_current_card();
                if self.overlay == Overlay::SyncProgress {
                    self.overlay = Overlay::None;
                }
                match res {
                    Ok(outcome) => {
                        let _ = self.apply_sync_outcome(outcome);
                    }
                    Err(e) => {
                        self.sync_cfg.last_sync_summary = "Sync failed".into();
                        let _ = self.sync_cfg.save(&self.sync_cfg_path);
                        self.toast = Some(format!("Sync failed: {e}"));
                    }
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => {
                if job.last_tick.elapsed() >= Duration::from_millis(200) {
                    job.last_tick = Instant::now();
                    job.spinner_idx = job.spinner_idx.wrapping_add(1);
                    true
                } else {
                    false
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                let job = self.active_sync.take().unwrap();
                let _ = std::fs::remove_file(&job.dummy_ckpt);
                if self.overlay == Overlay::SyncProgress {
                    self.overlay = Overlay::None;
                }
                self.collection_available = false;
                self.collection_error = Some("Sync worker stopped unexpectedly — reopen required".into());
                self.toast = Some("Sync worker stopped — review paused until collection reopens".into());
                true
            }
        }
    }

    pub fn trigger_anki_sync(&mut self) -> Result<String, String> {
        if !self.sync_cfg.is_signed_in() {
            self.osk = Some(crate::osk::OskState::new(
                "AnkiWeb / Sync Username",
                crate::osk::OskPurpose::AnkiSyncUser,
                &self.sync_cfg.username,
                false,
            ));
            self.overlay = Overlay::Osk;
            return Ok("Enter sync username".into());
        }
        self.start_background_sync("Connecting to server...", None, None)
    }

    fn resolve_anki_sync_conflict(&mut self, dir_choice: ultrax_sync::FullSyncDirection) -> Result<String, String> {
        let Some((_, new_ep, server_usn)) = self.pending_sync_conflict.take() else {
            return Ok("No pending conflict".into());
        };
        let msg = match dir_choice {
            ultrax_sync::FullSyncDirection::Download => "Downloading full collection...",
            ultrax_sync::FullSyncDirection::Upload => "Uploading full collection...",
        };
        self.start_background_sync(msg, Some((dir_choice, server_usn)), new_ep)
    }

    fn apply_sync_outcome(&mut self, outcome: ultrax_sync::SyncOutcome) -> Result<String, String> {
        use ultrax_sync::{FullSyncDirection, SyncOutcome};
        let now = self.effective_wall_secs();
        match outcome {
            SyncOutcome::UpToDate { media_status, .. } => {
                self.sync_cfg.last_sync_unix = Some(now);
                let msg = if media_status.is_ok() {
                    "Up to date".to_string()
                } else {
                    format!("Collection up to date · {}", media_status.summary())
                };
                self.sync_cfg.last_sync_summary = msg.clone();
                let _ = self.sync_cfg.save(&self.sync_cfg_path);
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            SyncOutcome::NormalSynced { new_endpoint, media_status, .. } => {
                if let Some(ep) = new_endpoint {
                    self.sync_cfg.endpoint = Some(ep);
                }
                self.sync_cfg.last_sync_unix = Some(now);
                let msg = match media_status {
                    ultrax_sync::MediaSyncStatus::Synced => "Synced collection & media".to_string(),
                    ultrax_sync::MediaSyncStatus::Skipped => "Synced collection (media skipped)".to_string(),
                    other => format!("Reviews synced · {}", other.summary()),
                };
                self.sync_cfg.last_sync_summary = msg.clone();
                let _ = self.sync_cfg.save(&self.sync_cfg_path);
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            SyncOutcome::FullSynced { direction, media_status, .. } => {
                self.sync_cfg.last_sync_unix = Some(now);
                let verb = match direction {
                    FullSyncDirection::Download => "Downloaded collection",
                    FullSyncDirection::Upload => "Uploaded collection",
                };
                let msg = match media_status {
                    ultrax_sync::MediaSyncStatus::Synced => format!("{verb} & media"),
                    ultrax_sync::MediaSyncStatus::Skipped => format!("{verb} (media skipped)"),
                    other => format!("{verb} · {}", other.summary()),
                };
                self.sync_cfg.last_sync_summary = msg.clone();
                let _ = self.sync_cfg.save(&self.sync_cfg_path);
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            SyncOutcome::ConflictNeedsChoice { server_message, new_endpoint, server_media_usn } => {
                self.pending_sync_conflict = Some((server_message, new_endpoint, Some(server_media_usn)));
                self.overlay = Overlay::SyncConflict;
                self.overlay_idx = 0;
                Ok("Sync conflict: choose Download or Upload".into())
            }
        }
    }

    fn tick_anki_timers(&mut self) -> bool {
        if self.activity != Activity::AnkiReview || self.overlay != Overlay::None || self.current_card.is_none() {
            return false;
        }
        let Some(opts) = self.active_deck_options.clone() else {
            return false;
        };
        let mut dirty = false;
        if opts.show_timer {
            let secs = if self.revealed && opts.stop_timer_on_answer {
                self.reveal_elapsed_ms.unwrap_or(0) / 1000
            } else {
                self.review_start.elapsed().as_secs() as u32
            };
            if secs != self.last_timer_sec {
                self.last_timer_sec = secs;
                dirty = true;
            }
        }
        if opts.wait_for_audio && self.audio_player.is_playing() {
            return dirty;
        }
        if !self.revealed && opts.seconds_to_show_question > 0.0 && !self.auto_advance_fired {
            if self.review_start.elapsed().as_secs_f32() >= opts.seconds_to_show_question {
                self.auto_advance_fired = true;
                if opts.question_action == 0 {
                    let _ = self.handle_action_deferred(AppAction::Reveal);
                } else {
                    self.toast = Some("Time to reveal answer".into());
                }
                dirty = true;
            }
        } else if self.revealed && opts.seconds_to_show_answer > 0.0 && !self.auto_advance_fired {
            if let Some(shown) = self.answer_shown_at {
                if shown.elapsed().as_secs_f32() >= opts.seconds_to_show_answer {
                    self.auto_advance_fired = true;
                    match opts.answer_action {
                        0 => { let _ = self.handle_action_deferred(AppAction::Bury); }
                        1 => { let _ = self.handle_action_deferred(AppAction::Grade(StudyGrade::Again)); }
                        2 => { let _ = self.handle_action_deferred(AppAction::Grade(StudyGrade::Good)); }
                        3 => { let _ = self.handle_action_deferred(AppAction::Grade(StudyGrade::Hard)); }
                        _ => { self.toast = Some("Time to rate card".into()); }
                    }
                    dirty = true;
                }
            }
        }
        dirty
    }

    /// Handles smooth dual analog sticks: Right Stick Y = zoom in/out, Left Stick X/Y = pan FOV.
    pub fn handle_sticks(&mut self, lx: i8, ly: i8, _rx: i8, ry: i8) -> bool {
        if self.overlay != Overlay::None {
            return false;
        }
        let mut changed = false;
        if self.activity == Activity::Slides && self.slides.open_doc.is_some() {
            if ry != 0 {
                let dz = -(ry as f32) / 100.0 * 0.16;
                if self.slides.adjust_zoom_delta(dz) {
                    changed = true;
                }
            }
            if lx != 0 || ly != 0 {
                let dx = (lx as f32 / 100.0 * 36.0).round() as i32;
                let dy = (ly as f32 / 100.0 * 36.0).round() as i32;
                let w = self.fb.width();
                let h = self.fb.height();
                if self.slides.pan_by(dx, dy, w, h) {
                    changed = true;
                }
            }
        } else if self.activity == Activity::AnkiReview {
            if ry != 0 {
                let next = (self.zoom - (ry as f32) / 100.0 * 0.08).clamp(1.0, 3.0);
                if (next - self.zoom).abs() >= 0.005 {
                    self.zoom = next;
                    if self.zoom <= 1.01 {
                        self.zoom = 1.0;
                        self.pan_x = 0;
                    }
                    changed = true;
                }
            }
            if lx != 0 || ly != 0 {
                let dx = (lx as f32 / 100.0 * 24.0).round() as i32;
                let dy = (ly as f32 / 100.0 * 28.0).round() as i32;
                if dx != 0 && self.zoom > 1.01 {
                    self.pan_x = (self.pan_x + dx).clamp(-640, 640);
                    changed = true;
                }
                if dy != 0 {
                    self.scroll_y = (self.scroll_y + dy).max(0);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Executes an action WITHOUT immediately calling `render_frame()` (for batched evdev coalescing).
    pub fn handle_action_deferred(&mut self, action: AppAction) -> ActionOutcome {
        let t0 = Instant::now();
        self.toast = None;
        let prev_overlay = self.overlay;
        let res = self.handle_action_core(action);
        // Central DRM/fbdev overlay invariant: whenever ANY modal opens over fullscreen mpv DRM
        // video, immediately release DRM master so the modal renders visibly on /dev/fb0;
        // when closing back to None on the video screen, restore video at the live audio clock.
        if prev_overlay == Overlay::None && self.overlay != Overlay::None {
            let _ = self.youtube.player.release_display_for_overlay();
            let _ = self.media_lib.player.release_display_for_overlay();
        } else if prev_overlay != Overlay::None && self.overlay == Overlay::None {
            if self.activity == Activity::YouTube
                && self.youtube.player.is_active()
                && !self.youtube.player.audio_only
            {
                let _ = self.youtube.player.restore_video_at_audio_time();
            }
            if self.activity == Activity::Media
                && self.media_lib.player.is_active()
                && !self.media_lib.player.audio_only
            {
                let _ = self.media_lib.player.restore_video_at_audio_time();
            }
        }
        let elapsed_us = t0.elapsed().as_micros() as u64;
        self.last_action_us = elapsed_us;
        self.latencies_us.push(elapsed_us);
        if self.latencies_us.len() > 2048 {
            self.latencies_us.remove(0);
        }
        match res {
            Ok(msg) => {
                self.status_msg = msg.clone();
                ActionOutcome {
                    ok: true,
                    message: msg,
                    revealed: self.revealed,
                    active_card_id: self.current_card.as_ref().map(|c| c.card_id.0),
                    latency_us: elapsed_us,
                }
            }
            Err(msg) => {
                self.status_msg = msg.clone();
                ActionOutcome {
                    ok: false,
                    message: msg,
                    revealed: self.revealed,
                    active_card_id: self.current_card.as_ref().map(|c| c.card_id.0),
                    latency_us: elapsed_us,
                }
            }
        }
    }

    pub fn handle_action(&mut self, action: AppAction) -> ActionOutcome {
        let out = self.handle_action_deferred(action);
        self.render_frame();
        self.mark_frame_presented();
        out
    }

    fn handle_action_core(&mut self, action: AppAction) -> Result<String, String> {
        if self.display_state == DisplayPowerState::ScreenOff {
            self.wake_from_screen_off();
            return Ok("Woke display".into());
        }
        self.last_input_at = Instant::now();
        if self.display_state == DisplayPowerState::Dim {
            self.display_state = DisplayPowerState::Active;
            let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(self.brightness_pct);
        }
        match action {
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
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Slides && self.slides.open_doc.is_some() => {
                self.slides.cycle_zoom()
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::DeckSelect => {
                self.overlay = Overlay::DeckActions;
                self.overlay_idx = 0;
                Ok("Deck actions".into())
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::YouTube => {
                self.overlay = Overlay::YouTubeActions;
                self.overlay_idx = 0;
                Ok("YouTube actions".into())
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Media => {
                self.media_lib.keep_screen_on_video = !self.media_lib.keep_screen_on_video;
                let msg = format!(
                    "Keep screen on while video plays: {}",
                    if self.media_lib.keep_screen_on_video { "ON" } else { "OFF" }
                );
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Notebooks => {
                if let Some(crate::study_modules_ui::ActiveNotebook::Quiz { quiz, item_idx, selected_ids, submitted, last_correct, state, .. }) = self.notebooks_lib.active.as_mut() {
                    if !*submitted {
                        if let Some(item) = quiz.items.get(*item_idx) {
                            let ok = state.submit_answer(item, selected_ids);
                            *submitted = true;
                            *last_correct = Some(ok);
                            return Ok(if ok { "Correct!".into() } else { "Incorrect".into() });
                        }
                    }
                }
                Ok("Notebook action".into())
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Files => {
                self.overlay = Overlay::FileActions;
                self.overlay_idx = 0;
                Ok("Opened file actions".into())
            }
            AppAction::ToggleActions if self.overlay == Overlay::None || self.overlay == Overlay::CardActions => {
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
            AppAction::ToggleSwitcher if self.overlay == Overlay::None || self.overlay == Overlay::QuickSwitcher => {
                self.overlay = if self.overlay == Overlay::QuickSwitcher {
                    Overlay::None
                } else {
                    self.overlay_idx = 0;
                    Overlay::QuickSwitcher
                };
                Ok("Quick switcher".into())
            }
            AppAction::ToggleQuickControls if self.overlay == Overlay::None || self.overlay == Overlay::QuickControls => {
                self.disarm_grading();
                self.overlay = if self.overlay == Overlay::QuickControls {
                    Overlay::None
                } else {
                    self.overlay_idx = 0;
                    Overlay::QuickControls
                };
                Ok("Quick controls".into())
            }
            AppAction::ToggleHelp if self.overlay == Overlay::None || self.overlay == Overlay::Help => {
                self.disarm_grading();
                self.overlay = if self.overlay == Overlay::Help {
                    Overlay::None
                } else {
                    self.overlay_idx = 0;
                    Overlay::Help
                };
                Ok("Controls help".into())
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
                crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                self.save_settings();
                self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                Ok(format!("Volume {}%", self.volume_pct))
            }
            AppAction::VolumeMuteToggle => {
                self.volume_pct = if self.volume_pct > 0 { 0 } else { 50 };
                crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                self.save_settings();
                self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                Ok(if self.volume_pct == 0 { "Muted".into() } else { format!("Volume {}%", self.volume_pct) })
            }
            AppAction::ToggleAudioOutput => {
                self.audio_output = self.audio_output.toggle();
                self.apply_audio_output_setting();
                self.save_settings();
                self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                Ok(format!("Audio output: {}", self.audio_output.label()))
            }
            AppAction::ResetZoom => {
                if self.activity == Activity::Slides && self.slides.open_doc.is_some() {
                    self.slides.reset_zoom();
                    Ok("Zoom reset to 1.0x".into())
                } else if self.activity == Activity::AnkiReview {
                    self.zoom = 1.0;
                    self.pan_x = 0;
                    Ok("Zoom reset to 1.0x".into())
                } else {
                    Ok("Zoom reset".into())
                }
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
                    if self.overlay == Overlay::SyncProgress {
                        if let Some(job) = self.active_sync.as_ref() {
                            job.cancel.store(true, Ordering::SeqCst);
                            if let Ok(mut s) = job.status.lock() {
                                *s = "Cancelling sync...".into();
                            }
                        }
                        return Ok("Cancelling sync...".into());
                    }
                    if self.overlay == Overlay::Osk {
                        if let Some(mut osk) = self.osk.take() {
                            if osk.secret {
                                osk.clear_secret();
                            }
                        }
                    }
                    self.overlay = if self.overlay == Overlay::FlagPicker {
                        Overlay::CardActions
                    } else {
                        Overlay::None
                    };
                    Ok("Closed overlay".into())
                } else {
                    if self.activity == Activity::Slides && self.slides.open_doc.is_some() && !self.jump_stack.is_empty() {
                        if let Some(frame) = self.jump_stack.pop() {
                            self.slides.open_doc = None;
                            self.transition_activity(Activity::AnkiReview);
                            if frame.col_gen == self.col_gen && self.current_card.as_ref().map(|c| c.card_id.0) == Some(frame.card_id) {
                                self.revealed = frame.was_revealed;
                                self.presented_card_id = if frame.was_revealed { Some(ultrax_anki_adapter::CardId(frame.card_id)) } else { None };
                                self.scroll_y = frame.scroll_y;
                                self.pending_grade_arm = self.revealed;
                                self.grade_armed_frame = None;
                                self.rebuild_cached_doc();
                            }
                            return Ok("Returned to card from linked source".into());
                        }
                    }
                    if self.activity == Activity::Media && self.media_lib.active.is_some() {
                        self.media_lib.active = None;
                        self.media_lib.player.stop();
                        return Ok("Closed media player".into());
                    }
                    if self.activity == Activity::YouTube {
                        if self.youtube.cancel_active_job() {
                            self.toast = Some("Cancelled YouTube request".into());
                            return Ok("Cancelled YouTube request".into());
                        }
                        if self.youtube.player.is_active() {
                            self.youtube.player.stop();
                            self.toast = Some("Stopped YouTube playback".into());
                            return Ok("Stopped YouTube playback".into());
                        }
                        if self.youtube.tab == crate::youtube::YouTubeTab::Search
                            && !self.youtube.search_results.is_empty()
                        {
                            self.youtube.search_results.clear();
                            self.youtube.selected_idx = 0;
                            return Ok("Returned to YouTube search history".into());
                        }
                    }
                    if self.activity == Activity::Notebooks && self.notebooks_lib.active.is_some() {
                        self.notebooks_lib.active = None;
                        return Ok("Closed notebook".into());
                    }
                    if self.activity == Activity::Reader && self.reader_lib.active.is_some() {
                        self.reader_lib.active = None;
                        return Ok("Closed document".into());
                    }
                    if self.activity == Activity::Slides && self.slides.go_back_browser() {
                        Ok("Slides back".into())
                    } else if self.activity == Activity::Files && self.files.go_up() {
                        Ok("Files up".into())
                    } else if self.activity == Activity::DeckOptions {
                        self.save_and_close_deck_options()
                    } else if self.activity == Activity::Settings && self.settings_page != SettingsPage::Root {
                        self.settings_page = if self.settings_page == SettingsPage::WifiScan {
                            SettingsPage::Network
                        } else {
                            SettingsPage::Root
                        };
                        self.settings_sub_idx = 0;
                        Ok(format!("Settings: {}", self.settings_page.title()))
                    } else {
                        let next = match self.activity {
                            Activity::PowerHud => {
                                self.settings_page = SettingsPage::System;
                                Activity::Settings
                            }
                            Activity::AnkiReview => Activity::DeckSelect,
                            Activity::DeckOptions => self.deck_options_return,
                            Activity::DeckSelect | Activity::Slides | Activity::Files | Activity::Stats | Activity::Settings => Activity::Home,
                            Activity::Home | Activity::YouTube | Activity::Media | Activity::Notebooks | Activity::Reader | Activity::Inbox => Activity::Home,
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
        }
    }

    fn handle_overlay_action(&mut self, action: AppAction) -> Result<String, String> {
        let count = match self.overlay {
            Overlay::CardActions => 12,
            Overlay::FlagPicker => 8,
            Overlay::QuickSwitcher => self.switcher_items().len().max(1),
            Overlay::QuickControls => 7,
            Overlay::ClockRecovery => 2,
            Overlay::PowerConfirm => 3,
            Overlay::Osk => 5,
            Overlay::FileActions => 6,
            Overlay::DeleteConfirm => 2,
            Overlay::CardInfo => 1,
            Overlay::SyncConflict => 3,
            Overlay::ResetDeckConfirm => 2,
            Overlay::Help => 1,
            Overlay::DeckActions => 3,
            Overlay::YouTubeActions => 8,
            Overlay::SyncProgress | Overlay::None => 0,
        };
        if self.overlay == Overlay::Osk {
            let Some(osk) = self.osk.as_mut() else {
                self.overlay = Overlay::None;
                return Ok("Closed keyboard".into());
            };
            match action {
                AppAction::NavUp => { osk.nav_up(); return Ok("OSK up".into()); }
                AppAction::NavDown => { osk.nav_down(); return Ok("OSK down".into()); }
                AppAction::NavLeft => { osk.nav_left(); return Ok("OSK left".into()); }
                AppAction::NavRight => { osk.nav_right(); return Ok("OSK right".into()); }
                AppAction::Undo => { osk.backspace(); return Ok("Backspace".into()); }
                AppAction::ToggleActions => { osk.toggle_shift(); return Ok("Toggle shift".into()); }
                AppAction::Confirm | AppAction::Reveal => {
                    if let Some(crate::osk::OskResult::Submitted { purpose, value }) = osk.press_confirm() {
                        self.osk = None;
                        self.overlay = Overlay::None;
                        return match purpose {
                            crate::osk::OskPurpose::WifiPassphrase { ssid } => {
                                let res = crate::sys_tools::connect_wifi_network(&ssid, Some(&value));
                                match &res {
                                    Ok(msg) => {
                                        self.wifi_enabled = true;
                                        self.save_settings();
                                        self.toast = Some(msg.clone());
                                        self.settings_page = SettingsPage::Network;
                                        self.settings_sub_idx = 1;
                                    }
                                    Err(e) => {
                                        self.toast = Some(e.clone());
                                    }
                                }
                                res
                            }
                            crate::osk::OskPurpose::RenameFile { path } => self.files.rename_path(&path, &value),
                            crate::osk::OskPurpose::NewFolder { parent } => self.files.create_folder(&parent, &value),
                            crate::osk::OskPurpose::AnkiSyncUser => {
                                let user = value.trim().to_string();
                                if user.is_empty() {
                                    Err("Username cannot be empty".into())
                                } else {
                                    self.osk = Some(crate::osk::OskState::new(
                                        "AnkiWeb / Sync Password",
                                        crate::osk::OskPurpose::AnkiSyncPass { username: user },
                                        "",
                                        true,
                                    ));
                                    self.overlay = Overlay::Osk;
                                    Ok("Enter password".into())
                                }
                            }
                            crate::osk::OskPurpose::AnkiSyncPass { username } => {
                                let ep = self.sync_cfg.endpoint.clone();
                                let res = self.with_closed_backend(|dir| {
                                    ultrax_sync::login_sync_account(dir, &username, &value, ep.as_deref())
                                });
                                match res {
                                    Ok(tokens) => {
                                        self.sync_cfg.username = tokens.username.clone();
                                        self.sync_cfg.hkey = tokens.hkey;
                                        if tokens.endpoint.is_some() {
                                            self.sync_cfg.endpoint = tokens.endpoint;
                                        }
                                        self.anki_sync_user = tokens.username;
                                        let _ = self.sync_cfg.save(&self.sync_cfg_path);
                                        self.save_settings();
                                        self.trigger_anki_sync()
                                    }
                                    Err(e) => {
                                        self.toast = Some(e.clone());
                                        Err(e)
                                    }
                                }
                            }
                            crate::osk::OskPurpose::AnkiSyncEndpoint => {
                                let ep = value.trim().to_string();
                                self.sync_cfg.endpoint = if ep.is_empty() { None } else { Some(ep) };
                                let _ = self.sync_cfg.save(&self.sync_cfg_path);
                                let lbl = self.sync_cfg.endpoint_label();
                                self.toast = Some(format!("Sync server: {lbl}"));
                                Ok(format!("Sync server: {lbl}"))
                            }
                            crate::osk::OskPurpose::DeckSteps { is_relearn } => {
                                match ultrax_anki_adapter::parse_steps(&value) {
                                    Ok(steps) => {
                                        if let Some(ui) = self.deck_options_ui.as_mut() {
                                            if is_relearn {
                                                ui.snap.relearn_steps = steps;
                                            } else {
                                                ui.snap.learn_steps = steps;
                                            }
                                            ui.dirty = true;
                                        }
                                        Ok("Updated steps".into())
                                    }
                                    Err(e) => {
                                        self.toast = Some(e.clone());
                                        Err(e)
                                    }
                                }
                            }
                            crate::osk::OskPurpose::YouTubeSearch => {
                                match self.youtube.start_search_async(&value) {
                                    Ok(msg) => {
                                        self.toast = Some(msg.clone());
                                        Ok(msg)
                                    }
                                    Err(e) => {
                                        self.toast = Some(e.clone());
                                        Err(e)
                                    }
                                }
                            }
                            crate::osk::OskPurpose::TypeAnswer => {
                                self.typed_answer = Some(value);
                                Ok("Typed answer saved".into())
                            }
                        };
                    }
                    return Ok("OSK key".into());
                }
                _ => return Err("Close keyboard before other actions".into()),
            }
        }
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
                    crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                    self.save_settings();
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                2 => {
                    self.audio_output = self.audio_output.toggle();
                    self.apply_audio_output_setting();
                    self.save_settings();
                    Ok(format!("Audio: {}", self.audio_output.label()))
                }
                3 => {
                    self.theme_mode = self.theme_mode.toggle();
                    self.save_settings();
                    Ok(format!("Theme: {}", self.theme_mode.label()))
                }
                4 => self.toggle_wifi_checked(),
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
                    crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                    self.save_settings();
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                2 => {
                    self.audio_output = self.audio_output.toggle();
                    self.apply_audio_output_setting();
                    self.save_settings();
                    Ok(format!("Audio: {}", self.audio_output.label()))
                }
                3 => {
                    self.theme_mode = self.theme_mode.toggle();
                    self.save_settings();
                    Ok(format!("Theme: {}", self.theme_mode.label()))
                }
                4 => self.toggle_wifi_checked(),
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
                        2 => self.handle_screen_action(AppAction::Bury),
                        3 => {
                            if let Some(card) = &self.current_card {
                                let cid = card.card_id;
                                self.backend.bury_note(cid)?;
                                self.refresh_current_card()?;
                                self.toast = Some("Buried note".into());
                                Ok("Buried note".into())
                            } else {
                                Err("No active card".into())
                            }
                        }
                        4 => self.handle_screen_action(AppAction::Suspend),
                        5 => self.handle_screen_action(AppAction::SuspendNote),
                        6 => {
                            if let Some(card) = &self.current_card {
                                let skip_q = self.active_deck_options.as_ref().map(|o| o.skip_question_when_replaying_answer).unwrap_or(false);
                                let files = crate::anki_audio::select_replay_files(&card.question_html, &card.answer_html, self.revealed, skip_q);
                                if files.is_empty() {
                                    self.toast = Some("No audio on this card".into());
                                    Ok("No audio".into())
                                } else {
                                    self.audio_player.play_files(&self.media_dir, files);
                                    self.toast = Some("Playing audio...".into());
                                    Ok("Playing audio".into())
                                }
                            } else {
                                Ok("No active card".into())
                            }
                        }
                        7 => self.handle_screen_action(AppAction::ToggleHints),
                        8 => self.handle_screen_action(AppAction::ToggleZoom),
                        9 => {
                            if let Some(card) = &self.current_card {
                                self.card_info_cache = self.backend.card_info(card.card_id).ok();
                                self.overlay = Overlay::CardInfo;
                                self.overlay_idx = 0;
                                Ok("Card info".into())
                            } else {
                                Err("No active card".into())
                            }
                        }
                        10 => {
                            if let Some(card) = &self.current_card {
                                let did = card.deck_id;
                                self.open_deck_options_for(did, Activity::AnkiReview)
                            } else {
                                Err("No active card".into())
                            }
                        }
                        11 => {
                            let has_link = self.current_card.as_ref().and_then(|c| self.source_links.get_link("default", c.card_id.0, 0)).is_some();
                            if has_link {
                                self.open_linked_source_for_current_card()
                            } else if let Some(doc) = self.slides.open_doc.clone() {
                                self.link_current_card_to_slide(&doc.rel_key, doc.current_page)
                            } else {
                                self.toast = Some("Open a PDF in Slides first, then Link".into());
                                Ok("Open a PDF first".into())
                            }
                        }
                        _ => Ok("".into()),
                    }
                }
                Overlay::DeckActions => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    match idx {
                        0 => self.trigger_anki_sync(),
                        1 => {
                            if let Some(row) = self.deck_rows.get(self.selected_deck_idx) {
                                let did = row.deck_id;
                                self.open_deck_options_for(did, Activity::DeckSelect)
                            } else {
                                Ok("No deck selected".into())
                            }
                        }
                        2 => {
                            if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                                self.backend.select_deck(row.deck_id)?;
                                self.refresh_current_card()?;
                                self.transition_activity(Activity::AnkiReview);
                                Ok(format!("Studying '{}'", row.name))
                            } else {
                                Ok("No deck selected".into())
                            }
                        }
                        _ => Ok("".into()),
                    }
                }
                Overlay::YouTubeActions => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    match idx {
                        0 => {
                            let res = self.youtube.start_play_selected_async(false, self.audio_output);
                            match &res {
                                Ok(m) | Err(m) => self.toast = Some(m.clone()),
                            }
                            res
                        }
                        1 => {
                            let res = self.youtube.start_play_selected_async(true, self.audio_output);
                            match &res {
                                Ok(m) | Err(m) => self.toast = Some(m.clone()),
                            }
                            res
                        }
                        2 => {
                            if self.youtube.player.is_active() {
                                let _ = self.youtube.player.enter_audio_only_mode();
                                self.transition_activity(Activity::Home);
                                self.toast = Some("YouTube audio continuing in background".into());
                                Ok("Background audio".into())
                            } else {
                                self.toast = Some("No active YouTube playback".into());
                                Ok("No active playback".into())
                            }
                        }
                        3 | 4 => {
                            let res = self.youtube.start_download_selected_async(idx == 4);
                            match &res {
                                Ok(m) | Err(m) => self.toast = Some(m.clone()),
                            }
                            res
                        }
                        5 => {
                            self.youtube.keep_screen_on_video = !self.youtube.keep_screen_on_video;
                            let msg = format!("Keep screen on while video plays: {}", if self.youtube.keep_screen_on_video { "ON" } else { "OFF" });
                            self.toast = Some(msg.clone());
                            Ok(msg)
                        }
                        6 => {
                            self.youtube.clear_search_history();
                            self.youtube.clamp_selection();
                            self.toast = Some("Cleared offline YouTube search history".into());
                            Ok("Cleared search history".into())
                        }
                        _ => {
                            self.youtube.cancel_active_job();
                            self.youtube.player.stop();
                            self.toast = Some("Stopped YouTube playback".into());
                            Ok("Stopped playback".into())
                        }
                    }
                }
                Overlay::CardInfo => {
                    self.overlay = Overlay::None;
                    Ok("Closed card info".into())
                }
                Overlay::SyncConflict => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    match idx {
                        1 => self.resolve_anki_sync_conflict(ultrax_sync::FullSyncDirection::Download),
                        2 => self.resolve_anki_sync_conflict(ultrax_sync::FullSyncDirection::Upload),
                        _ => {
                            self.pending_sync_conflict = None;
                            Ok("Cancelled sync".into())
                        }
                    }
                }
                Overlay::ResetDeckConfirm => {
                    let choice = self.overlay_idx;
                    self.overlay = Overlay::None;
                    if choice == 1 {
                        if let Some((did, name)) = self.pending_reset_deck.take() {
                            let n = self.backend.reset_deck_progress(did)?;
                            self.decks = self.backend.list_decks().unwrap_or_default();
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                            self.cached_stats = self.backend.student_stats(self.effective_wall_secs());
                            let _ = self.refresh_current_card();
                            self.toast = Some(format!("Reset {n} cards in '{name}' to New"));
                            Ok(format!("Reset {n} cards to New"))
                        } else {
                            Ok("No deck selected".into())
                        }
                    } else {
                        self.pending_reset_deck = None;
                        Ok("Reset cancelled".into())
                    }
                }
                Overlay::SyncProgress => Ok("Syncing...".into()),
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
                    let items = self.switcher_items();
                    let next = items.get(self.overlay_idx).map(|(a, _)| *a).unwrap_or(Activity::Home);
                    self.overlay = Overlay::None;
                    if next == Activity::Slides { self.slides.refresh_entries(); }
                    if next == Activity::Files { self.files.refresh(); }
                    if next == Activity::Media { self.media_lib.refresh(); }
                    if next == Activity::Notebooks { self.notebooks_lib.refresh(); }
                    if next == Activity::Reader { self.reader_lib.refresh(); }
                    if next == Activity::Inbox { self.inbox_ui.refresh(); }
                    if next == Activity::YouTube { self.youtube.refresh_downloads(); }
                    if next == Activity::Settings { self.settings_page = SettingsPage::Root; }
                    self.transition_activity(next);
                    Ok(format!("Switched to {}", self.activity.label()))
                }
                Overlay::QuickControls => match self.overlay_idx {
                    2 => {
                        self.audio_output = self.audio_output.toggle();
                        self.apply_audio_output_setting();
                        self.save_settings();
                        Ok(format!("Audio: {}", self.audio_output.label()))
                    }
                    3 => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    4 => self.toggle_wifi_checked(),
                    5 => {
                        self.overlay = Overlay::None;
                        self.transition_activity(Activity::Home);
                        Ok("Returned to Home".into())
                    }
                    6 => {
                        self.overlay = Overlay::PowerConfirm;
                        self.overlay_idx = 0;
                        Ok("Opened power confirmation".into())
                    }
                    _ => {
                        self.overlay = Overlay::None;
                        Ok("Closed quick controls".into())
                    }
                },
                Overlay::FileActions => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    match idx {
                        0 => self.files.set_clipboard(crate::files::ClipboardOp::Copy),
                        1 => self.files.set_clipboard(crate::files::ClipboardOp::Cut),
                        2 => self.files.paste_here(),
                        3 => {
                            if let Some(ent) = self.files.selected().cloned() {
                                self.osk = Some(crate::osk::OskState::new(
                                    "Rename item",
                                    crate::osk::OskPurpose::RenameFile { path: ent.path },
                                    &ent.name,
                                    false,
                                ));
                                self.overlay = Overlay::Osk;
                                Ok("Rename keyboard".into())
                            } else {
                                Err("Nothing selected".into())
                            }
                        }
                        4 => {
                            let parent = self.files.current_dir.clone();
                            self.osk = Some(crate::osk::OskState::new(
                                "New folder",
                                crate::osk::OskPurpose::NewFolder { parent },
                                "",
                                false,
                            ));
                            self.overlay = Overlay::Osk;
                            Ok("New folder keyboard".into())
                        }
                        _ => {
                            self.overlay = Overlay::DeleteConfirm;
                            self.overlay_idx = 0; // Cancel by default!
                            Ok("Confirm delete".into())
                        }
                    }
                }
                Overlay::DeleteConfirm => {
                    let idx = self.overlay_idx;
                    self.overlay = Overlay::None;
                    if idx == 1 {
                        self.files.delete_selected()
                    } else {
                        Ok("Cancelled delete".into())
                    }
                }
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
                    if self.activity == Activity::AnkiReview && self.revealed {
                        self.pending_grade_arm = true;
                        self.grade_armed_frame = None;
                    }
                    self.toast = Some("Offline clock recovered".into());
                    Ok(format!("Clock recovered to unix={ts}"))
                }
                Overlay::Help => { self.overlay = Overlay::None; Ok("Closed help".into()) }
                Overlay::Osk | Overlay::None => Ok("".into()),
            },
            AppAction::ToggleSwitcher
            | AppAction::ToggleQuickControls
            | AppAction::ToggleActions
            | AppAction::ToggleHelp => Ok("Modal active".into()),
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
                    let tiles = self.registry.home_tiles();
                    let cols = crate::registry::compute_home_layout(self.fb.width(), self.fb.height(), tiles.len()).cols;
                    if self.home_focus_idx > cols {
                        self.home_focus_idx -= cols;
                    } else if self.home_focus_idx >= 1 {
                        self.home_focus_idx = 0;
                    }
                    Ok("Home focus up".into())
                }
                Activity::Media => {
                    if let Some(a) = self.media_lib.active.as_mut() {
                        a.cue_idx = a.cue_idx.saturating_sub(1);
                    } else {
                        self.media_lib.selected_idx = self.media_lib.selected_idx.saturating_sub(1);
                    }
                    Ok("Media up".into())
                }
                Activity::Notebooks => {
                    match self.notebooks_lib.active.as_mut() {
                        Some(crate::study_modules_ui::ActiveNotebook::Quiz { choice_idx, .. }) => {
                            *choice_idx = choice_idx.saturating_sub(1);
                        }
                        None => {
                            self.notebooks_lib.selected_idx = self.notebooks_lib.selected_idx.saturating_sub(1);
                        }
                        _ => {}
                    }
                    Ok("Notebooks up".into())
                }
                Activity::Reader => {
                    match self.reader_lib.active.as_mut() {
                        Some(crate::study_modules_ui::ActiveReaderDoc::Text { scroll_line, .. }) => {
                            *scroll_line = scroll_line.saturating_sub(3);
                        }
                        Some(crate::study_modules_ui::ActiveReaderDoc::Table { row_idx, .. }) => {
                            *row_idx = row_idx.saturating_sub(1);
                        }
                        None => {
                            self.reader_lib.selected_idx = self.reader_lib.selected_idx.saturating_sub(1);
                        }
                    }
                    Ok("Reader up".into())
                }
                Activity::Inbox => {
                    self.inbox_ui.selected_idx = self.inbox_ui.selected_idx.saturating_sub(1);
                    Ok("Inbox up".into())
                }
                Activity::YouTube => {
                    self.youtube.nav_up();
                    Ok("YouTube up".into())
                }
                Activity::DeckSelect => {
                    self.selected_deck_idx = self.selected_deck_idx.saturating_sub(1);
                    Ok("Deck focus up".into())
                }
                Activity::DeckOptions => {
                    if let Some(ui) = self.deck_options_ui.as_mut() {
                        ui.nav_up();
                    }
                    Ok("Option up".into())
                }
                Activity::Files => {
                    self.files.selected_idx = self.files.selected_idx.saturating_sub(1);
                    self.files.clamp_scroll(7);
                    Ok("Files up".into())
                }
                Activity::Settings => {
                    if self.settings_page == SettingsPage::Root {
                        self.settings_idx = self.settings_idx.saturating_sub(1);
                    } else {
                        self.settings_sub_idx = self.settings_sub_idx.saturating_sub(1);
                    }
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
                    let tiles = self.registry.home_tiles();
                    let cols = crate::registry::compute_home_layout(self.fb.width(), self.fb.height(), tiles.len()).cols;
                    if self.home_focus_idx == 0 && !tiles.is_empty() {
                        self.home_focus_idx = 1;
                    } else if self.home_focus_idx >= 1 && self.home_focus_idx + cols <= tiles.len() {
                        self.home_focus_idx += cols;
                    } else if self.home_focus_idx >= 1 && self.home_focus_idx < tiles.len() {
                        self.home_focus_idx = tiles.len();
                    }
                    Ok("Home focus down".into())
                }
                Activity::Media => {
                    if let Some(a) = self.media_lib.active.as_mut() {
                        if !a.transcript.cues.is_empty() {
                            a.cue_idx = (a.cue_idx + 1).min(a.transcript.cues.len() - 1);
                        }
                    } else if !self.media_lib.entries.is_empty() {
                        self.media_lib.selected_idx = (self.media_lib.selected_idx + 1).min(self.media_lib.entries.len() - 1);
                    }
                    Ok("Media down".into())
                }
                Activity::Notebooks => {
                    match self.notebooks_lib.active.as_mut() {
                        Some(crate::study_modules_ui::ActiveNotebook::Quiz { quiz, item_idx, choice_idx, .. }) => {
                            if let Some(item) = quiz.items.get(*item_idx) {
                                if !item.choices.is_empty() {
                                    *choice_idx = (*choice_idx + 1).min(item.choices.len() - 1);
                                }
                            }
                        }
                        None => {
                            if !self.notebooks_lib.entries.is_empty() {
                                self.notebooks_lib.selected_idx = (self.notebooks_lib.selected_idx + 1).min(self.notebooks_lib.entries.len() - 1);
                            }
                        }
                        _ => {}
                    }
                    Ok("Notebooks down".into())
                }
                Activity::Reader => {
                    match self.reader_lib.active.as_mut() {
                        Some(crate::study_modules_ui::ActiveReaderDoc::Text { lines, scroll_line, .. }) => {
                            let max_l = lines.len().saturating_sub(1);
                            *scroll_line = (*scroll_line + 3).min(max_l);
                        }
                        Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, .. }) => {
                            if !doc.rows.is_empty() {
                                *row_idx = (*row_idx + 1).min(doc.rows.len() - 1);
                            }
                        }
                        None => {
                            if !self.reader_lib.entries.is_empty() {
                                self.reader_lib.selected_idx = (self.reader_lib.selected_idx + 1).min(self.reader_lib.entries.len() - 1);
                            }
                        }
                    }
                    Ok("Reader down".into())
                }
                Activity::Inbox => {
                    let max_idx = self.inbox_ui.staged.len(); // row 0 = Start/Stop Receive, rows 1..=len = staged items
                    self.inbox_ui.selected_idx = (self.inbox_ui.selected_idx + 1).min(max_idx);
                    Ok("Inbox down".into())
                }
                Activity::YouTube => {
                    self.youtube.nav_down();
                    Ok("YouTube down".into())
                }
                Activity::DeckSelect => {
                    let n = self.deck_rows.len().max(self.decks.len());
                    if n > 0 {
                        self.selected_deck_idx = (self.selected_deck_idx + 1).min(n - 1);
                    }
                    Ok("Deck focus down".into())
                }
                Activity::DeckOptions => {
                    if let Some(ui) = self.deck_options_ui.as_mut() {
                        ui.nav_down();
                    }
                    Ok("Option down".into())
                }
                Activity::Files => {
                    if !self.files.entries.is_empty() {
                        self.files.selected_idx = (self.files.selected_idx + 1).min(self.files.entries.len() - 1);
                        self.files.clamp_scroll(7);
                    }
                    Ok("Files down".into())
                }
                Activity::Settings => {
                    if self.settings_page == SettingsPage::Root {
                        self.settings_idx = (self.settings_idx + 1).min(7);
                    } else {
                        let max_idx = match self.settings_page {
                            SettingsPage::Display => 4,
                            SettingsPage::Network => 4,
                            SettingsPage::WifiScan => self.wifi_networks.len().saturating_sub(1),
                            SettingsPage::Audio => 1,
                            SettingsPage::Study => 6,
                            SettingsPage::Storage => 1,
                            SettingsPage::Battery => 1,
                            SettingsPage::System => if self.nerds_mode { 4 } else { 3 },
                            SettingsPage::Root => 7,
                            SettingsPage::Apps => crate::registry::AppId::ALL.len().saturating_sub(1),
                            SettingsPage::Clock => 2,
                        };
                        self.settings_sub_idx = (self.settings_sub_idx + 1).min(max_idx);
                    }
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
                    let tiles = self.registry.home_tiles();
                    let cols = crate::registry::compute_home_layout(self.fb.width(), self.fb.height(), tiles.len()).cols;
                    if self.home_focus_idx >= 1 && ((self.home_focus_idx - 1) % cols) > 0 {
                        self.home_focus_idx -= 1;
                    }
                    Ok("Home left".into())
                }
                Activity::Media => {
                    if self.media_lib.active.is_some() {
                        let msg = if self.media_lib.player.is_active() {
                            match self.media_lib.player.step_playback_speed(-1) {
                                Ok(sp) => format!("Speed {:.2}x", sp),
                                Err(e) => e,
                            }
                        } else {
                            "No active mpv playback".into()
                        };
                        self.toast = Some(msg.clone());
                        Ok(msg)
                    } else {
                        self.media_lib.tab = self.media_lib.tab.prev();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        let _ = self.youtube.player.seek_relative(-10.0);
                        self.toast = Some("Seek -10s".into());
                        Ok("Seek -10s".into())
                    } else {
                        self.youtube.tab = self.youtube.tab.prev();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                }
                Activity::Reader => {
                    if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { col_idx, .. }) = self.reader_lib.active.as_mut() {
                        *col_idx = col_idx.saturating_sub(1);
                    }
                    Ok("Reader left".into())
                }
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        if row.has_children && !row.collapsed {
                            let _ = self.backend.toggle_deck_collapsed(row.deck_id, false);
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                        } else if row.level > 0 {
                            for j in (0..self.selected_deck_idx).rev() {
                                if self.deck_rows[j].level < row.level {
                                    self.selected_deck_idx = j;
                                    break;
                                }
                            }
                        }
                    }
                    Ok("Collapse deck".into())
                }
                Activity::DeckOptions => {
                    let eff = self.deck_options_ui.as_mut().map(|u| u.adjust(-1)).unwrap_or(crate::deck_options::DeckOptionsEffect::None);
                    self.handle_deck_options_effect(eff)
                }
                Activity::Settings if self.settings_page == SettingsPage::Study && self.settings_sub_idx == 3 => {
                    self.cycle_sync_server(-1)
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
                Activity::Settings if self.settings_page == SettingsPage::Display && self.settings_sub_idx == 1 => {
                    self.accent_color = self.accent_color.prev();
                    self.save_settings();
                    Ok(format!("Accent: {}", self.accent_color.label()))
                }
                Activity::Settings if self.settings_page == SettingsPage::Display && self.settings_sub_idx == 3 => {
                    self.brightness_pct = self.brightness_pct.saturating_sub(5).max(5);
                    let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(self.brightness_pct);
                    self.save_settings();
                    Ok(format!("Brightness {}%", self.brightness_pct))
                }
                Activity::Settings if self.settings_page == SettingsPage::Audio && self.settings_sub_idx == 0 => {
                    self.volume_pct = self.volume_pct.saturating_sub(5);
                    crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                    self.save_settings();
                    self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                Activity::Settings if self.settings_page == SettingsPage::Audio && self.settings_sub_idx == 1 => {
                    self.audio_output = self.audio_output.toggle();
                    self.apply_audio_output_setting();
                    self.save_settings();
                    Ok(format!("Audio: {}", self.audio_output.label()))
                }
                Activity::Settings if self.settings_page == SettingsPage::Clock && self.settings_sub_idx == 1 => {
                    self.timezone_idx = (self.timezone_idx + TIMEZONES.len() - 1) % TIMEZONES.len();
                    self.save_settings();
                    Ok(format!("Timezone: {}", TIMEZONES[self.timezone_idx].0))
                }
                Activity::Settings if self.settings_page == SettingsPage::Clock && self.settings_sub_idx == 3 => {
                    self.clock_recovery_unix = (self.clock_recovery_unix - 3600).max(1_735_689_600);
                    Ok("Adjusted manual time -1h".into())
                }
                Activity::AnkiReview => {
                    self.pan_x = (self.pan_x - 64).max(0);
                    Ok("Pan left".into())
                }
                _ => Ok("Left".into()),
            },
            AppAction::NavRight => match self.activity {
                Activity::Home => {
                    let tiles = self.registry.home_tiles();
                    let cols = crate::registry::compute_home_layout(self.fb.width(), self.fb.height(), tiles.len()).cols;
                    if self.home_focus_idx >= 1
                        && ((self.home_focus_idx - 1) % cols) + 1 < cols
                        && self.home_focus_idx < tiles.len()
                    {
                        self.home_focus_idx += 1;
                    }
                    Ok("Home right".into())
                }
                Activity::Media => {
                    if self.media_lib.active.is_some() {
                        let msg = if self.media_lib.player.is_active() {
                            match self.media_lib.player.step_playback_speed(1) {
                                Ok(sp) => format!("Speed {:.2}x", sp),
                                Err(e) => e,
                            }
                        } else {
                            "No active mpv playback".into()
                        };
                        self.toast = Some(msg.clone());
                        Ok(msg)
                    } else {
                        self.media_lib.tab = self.media_lib.tab.next();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        let _ = self.youtube.player.seek_relative(10.0);
                        self.toast = Some("Seek +10s".into());
                        Ok("Seek +10s".into())
                    } else {
                        self.youtube.tab = self.youtube.tab.next();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                }
                Activity::Reader => {
                    if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, col_idx, .. }) = self.reader_lib.active.as_mut() {
                        if !doc.headers.is_empty() {
                            *col_idx = (*col_idx + 1).min(doc.headers.len() - 1);
                        }
                    }
                    Ok("Reader right".into())
                }
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        if row.has_children && row.collapsed {
                            let _ = self.backend.toggle_deck_collapsed(row.deck_id, true);
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                        }
                    }
                    Ok("Expand deck".into())
                }
                Activity::DeckOptions => {
                    let eff = self.deck_options_ui.as_mut().map(|u| u.adjust(1)).unwrap_or(crate::deck_options::DeckOptionsEffect::None);
                    self.handle_deck_options_effect(eff)
                }
                Activity::Settings if self.settings_page == SettingsPage::Study && self.settings_sub_idx == 3 => {
                    self.cycle_sync_server(1)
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
                Activity::Settings if self.settings_page == SettingsPage::Display && self.settings_sub_idx == 1 => {
                    self.accent_color = self.accent_color.next();
                    self.save_settings();
                    Ok(format!("Accent: {}", self.accent_color.label()))
                }
                Activity::Settings if self.settings_page == SettingsPage::Display && self.settings_sub_idx == 3 => {
                    self.brightness_pct = (self.brightness_pct + 5).min(100);
                    let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(self.brightness_pct);
                    self.save_settings();
                    Ok(format!("Brightness {}%", self.brightness_pct))
                }
                Activity::Settings if self.settings_page == SettingsPage::Audio && self.settings_sub_idx == 0 => {
                    self.volume_pct = (self.volume_pct + 5).min(100);
                    crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                    self.save_settings();
                    self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                    Ok(format!("Volume {}%", self.volume_pct))
                }
                Activity::Settings if self.settings_page == SettingsPage::Audio && self.settings_sub_idx == 1 => {
                    self.audio_output = self.audio_output.toggle();
                    self.apply_audio_output_setting();
                    self.save_settings();
                    Ok(format!("Audio: {}", self.audio_output.label()))
                }
                Activity::Settings if self.settings_page == SettingsPage::Clock && self.settings_sub_idx == 1 => {
                    self.timezone_idx = (self.timezone_idx + 1) % TIMEZONES.len();
                    self.save_settings();
                    Ok(format!("Timezone: {}", TIMEZONES[self.timezone_idx].0))
                }
                Activity::Settings if self.settings_page == SettingsPage::Clock && self.settings_sub_idx == 3 => {
                    self.clock_recovery_unix += 3600;
                    Ok("Adjusted manual time +1h".into())
                }
                Activity::AnkiReview => {
                    self.pan_x = (self.pan_x + 64).min(512);
                    Ok("Pan right".into())
                }
                _ => Ok("Right".into()),
            },
            AppAction::Confirm => match self.activity {
                Activity::Home => {
                    if self.home_focus_idx == 0 {
                        if self.current_card.is_some() {
                            self.transition_activity(Activity::AnkiReview);
                            Ok("Continued in Anki".into())
                        } else {
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                            self.transition_activity(Activity::DeckSelect);
                            Ok("Opened Decks".into())
                        }
                    } else {
                        let tiles = self.registry.home_tiles();
                        match tiles.get(self.home_focus_idx - 1).copied() {
                            Some(crate::registry::AppId::Anki) => {
                                self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                                self.transition_activity(Activity::DeckSelect);
                                Ok("Opened Anki Decks".into())
                            }
                            Some(crate::registry::AppId::Slides) => {
                                self.slides_return_activity = Activity::Slides;
                                self.slides.refresh_entries();
                                self.transition_activity(Activity::Slides);
                                Ok("Opened Slides".into())
                            }
                            Some(crate::registry::AppId::Media) => {
                                self.media_lib.refresh();
                                self.transition_activity(Activity::Media);
                                Ok("Opened Media".into())
                            }
                            Some(crate::registry::AppId::Notebooks) => {
                                self.notebooks_lib.refresh();
                                self.transition_activity(Activity::Notebooks);
                                Ok("Opened Notebooks".into())
                            }
                            Some(crate::registry::AppId::Reader) => {
                                self.reader_lib.refresh();
                                self.transition_activity(Activity::Reader);
                                Ok("Opened Reader".into())
                            }
                            Some(crate::registry::AppId::Inbox) => {
                                self.inbox_ui.refresh();
                                self.transition_activity(Activity::Inbox);
                                Ok("Opened Inbox".into())
                            }
                            Some(crate::registry::AppId::Files) => {
                                self.files.refresh();
                                self.transition_activity(Activity::Files);
                                Ok("Opened Files".into())
                            }
                            Some(crate::registry::AppId::YouTube) => {
                                self.youtube.refresh_downloads();
                                self.transition_activity(Activity::YouTube);
                                Ok("Opened YouTube".into())
                            }
                            Some(crate::registry::AppId::Settings) => {
                                self.settings_page = SettingsPage::Root;
                                self.transition_activity(Activity::Settings);
                                Ok("Opened Settings".into())
                            }
                            None => Ok("No app selected".into()),
                        }
                    }
                }
                Activity::Media => {
                    if self.media_lib.active.is_some() {
                        match self.media_lib.player.toggle_pause() {
                            Ok(paused) => Ok(if paused { "Paused".into() } else { "Playing".into() }),
                            Err(e) => {
                                self.toast = Some(e.clone());
                                Err(e)
                            }
                        }
                    } else {
                        let res = self.media_lib.open_selected(self.audio_output);
                        match &res {
                            Ok(msg) => self.toast = Some(msg.clone()),
                            Err(e) => self.toast = Some(e.clone()),
                        }
                        res
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        match self.youtube.player.toggle_pause() {
                            Ok(p) => Ok(if p { "YouTube paused".into() } else { "YouTube playing".into() }),
                            Err(e) => Err(e),
                        }
                    } else {
                        match self.youtube.tab {
                            crate::youtube::YouTubeTab::Search => {
                                if self.youtube.selected_idx == 0 {
                                    self.osk = Some(crate::osk::OskState::new(
                                        "Search YouTube",
                                        crate::osk::OskPurpose::YouTubeSearch,
                                        &self.youtube.search_query,
                                        false,
                                    ));
                                    self.overlay = Overlay::Osk;
                                    Ok("Search YouTube".into())
                                } else if !self.youtube.search_results.is_empty() {
                                    let res = self.youtube.start_play_selected_async(false, self.audio_output);
                                    match &res {
                                        Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                    }
                                    res
                                } else if let Some(q) = self.youtube.search_history.get(self.youtube.selected_idx - 1).cloned() {
                                    let online = self.wifi_state.lock().map(|g| matches!(&*g, crate::sys_tools::WifiConnectionState::Online)).unwrap_or(false);
                                    if online {
                                        let res = self.youtube.start_search_async(&q);
                                        match &res {
                                            Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                        }
                                        res
                                    } else {
                                        let matches = self.youtube.filter_downloads_for_query(&q);
                                        if let Some(first) = matches.first() {
                                            if let Some(pos) = self.youtube.downloads.iter().position(|d| d.path == first.path) {
                                                self.youtube.tab = crate::youtube::YouTubeTab::Downloads;
                                                self.youtube.selected_idx = pos;
                                            }
                                            let msg = format!("Offline: {} saved clip(s) match {q}", matches.len());
                                            self.toast = Some(msg.clone());
                                            Ok(msg)
                                        } else {
                                            let msg = format!("Offline — connect Wi-Fi to search {q}");
                                            self.toast = Some(msg.clone());
                                            Ok(msg)
                                        }
                                    }
                                } else {
                                    Ok("Select New Search".into())
                                }
                            }
                            crate::youtube::YouTubeTab::Account => {
                                match self.youtube.selected_idx {
                                    0 => {
                                        if self.inbox_ui.receive_session.is_some() {
                                            self.inbox_ui.stop_receive();
                                            self.toast = Some("Stopped cookie Wi-Fi receiver".into());
                                            Ok("Stopped receive".into())
                                        } else {
                                            let seed = self.effective_wall_secs().unsigned_abs() ^ (self.frame_gen.wrapping_mul(31));
                                            match self.inbox_ui.start_receive(seed) {
                                                Ok(msg) => {
                                                    self.toast = Some(msg.clone());
                                                    Ok(msg)
                                                }
                                                Err(e) => {
                                                    self.toast = Some(e.clone());
                                                    Err(e)
                                                }
                                            }
                                        }
                                    }
                                    1 => {
                                        self.inbox_ui.refresh();
                                        if let Some(cookie_item) = self
                                            .inbox_ui
                                            .staged
                                            .iter()
                                            .find(|i| i.route == crate::inbox::InboxRoute::YouTubeCookies)
                                            .cloned()
                                        {
                                            match self.youtube.import_cookies_from_file(&cookie_item.staged_path) {
                                                Ok(cnt) => {
                                                    self.inbox_ui.stop_receive();
                                                    self.inbox_ui.refresh();
                                                    let msg = format!("Signed in ({cnt} cookies saved privately)");
                                                    self.toast = Some(msg.clone());
                                                    Ok(msg)
                                                }
                                                Err(e) => {
                                                    self.toast = Some(e.clone());
                                                    Err(e)
                                                }
                                            }
                                        } else if self.youtube.is_signed_in() {
                                            self.youtube.tab = crate::youtube::YouTubeTab::Home;
                                            self.youtube.selected_idx = 0;
                                            let res = self.youtube.start_fetch_feed_async(crate::youtube::YouTubeTab::Home);
                                            match &res {
                                                Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                            }
                                            res
                                        } else {
                                            let msg = "No cookies.txt staged yet — start Wi-Fi Receive above".into();
                                            self.toast = Some(msg);
                                            Ok("No cookies staged".into())
                                        }
                                    }
                                    _ => {
                                        if self.youtube.is_signed_in() {
                                            match self.youtube.sign_out() {
                                                Ok(()) => {
                                                    self.toast = Some("Signed out — local YouTube cookies deleted".into());
                                                    Ok("Signed out".into())
                                                }
                                                Err(e) => {
                                                    self.toast = Some(e.clone());
                                                    Err(e)
                                                }
                                            }
                                        } else {
                                            Ok("Already signed out".into())
                                        }
                                    }
                                }
                            }
                            crate::youtube::YouTubeTab::Home | crate::youtube::YouTubeTab::Subscriptions => {
                                let empty = if self.youtube.tab == crate::youtube::YouTubeTab::Home {
                                    self.youtube.home_results.is_empty()
                                } else {
                                    self.youtube.subs_results.is_empty()
                                };
                                if empty {
                                    let res = self.youtube.start_fetch_feed_async(self.youtube.tab);
                                    match &res {
                                        Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                    }
                                    res
                                } else {
                                    let res = self.youtube.start_play_selected_async(false, self.audio_output);
                                    match &res {
                                        Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                    }
                                    res
                                }
                            }
                            crate::youtube::YouTubeTab::Downloads => {
                                let res = self.youtube.start_play_selected_async(false, self.audio_output);
                                match &res {
                                    Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                }
                                res
                            }
                        }
                    }
                }
                Activity::Notebooks => {
                    match self.notebooks_lib.active.as_mut() {
                        Some(crate::study_modules_ui::ActiveNotebook::Flashcards { revealed, idx, cards, .. }) => {
                            if !*revealed {
                                *revealed = true;
                                Ok("Revealed flashcard".into())
                            } else {
                                *idx = (*idx + 1) % cards.len().max(1);
                                *revealed = false;
                                Ok("Next flashcard".into())
                            }
                        }
                        Some(crate::study_modules_ui::ActiveNotebook::Quiz { quiz, item_idx, choice_idx, selected_ids, submitted, last_correct, state }) => {
                            if !*submitted {
                                if let Some(item) = quiz.items.get(*item_idx) {
                                    if let Some(ch) = item.choices.get(*choice_idx) {
                                        if item.correct_ids.len() > 1 {
                                            if let Some(pos) = selected_ids.iter().position(|x| x == &ch.id) {
                                                selected_ids.remove(pos);
                                            } else {
                                                selected_ids.push(ch.id.clone());
                                            }
                                            return Ok("Toggled choice (press Y to submit)".into());
                                        } else {
                                            let ok = state.submit_answer(item, &[ch.id.clone()]);
                                            *submitted = true;
                                            *last_correct = Some(ok);
                                            return Ok(if ok { "Correct!".into() } else { "Incorrect".into() });
                                        }
                                    }
                                }
                                Ok("No choice".into())
                            } else {
                                *item_idx = (*item_idx + 1) % quiz.items.len().max(1);
                                *choice_idx = 0;
                                selected_ids.clear();
                                *submitted = false;
                                *last_correct = None;
                                Ok("Next quiz item".into())
                            }
                        }
                        None => {
                            let res = self.notebooks_lib.open_selected();
                            if let Err(e) = &res {
                                self.toast = Some(e.clone());
                            }
                            res
                        }
                    }
                }
                Activity::Reader => {
                    if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, col_idx, .. }) = &self.reader_lib.active {
                        let val = doc.rows.get(*row_idx).and_then(|r| r.get(*col_idx)).cloned().unwrap_or_default();
                        self.toast = Some(val.clone());
                        Ok(val)
                    } else if self.reader_lib.active.is_some() {
                        Ok("Reading".into())
                    } else {
                        let res = self.reader_lib.open_selected();
                        if let Err(e) = &res {
                            self.toast = Some(e.clone());
                        }
                        res
                    }
                }
                Activity::Inbox => {
                    if self.inbox_ui.selected_idx == 0 {
                        if self.inbox_ui.receive_session.is_some() {
                            self.inbox_ui.stop_receive();
                            self.toast = Some("Receive listener stopped".into());
                            Ok("Stopped receive".into())
                        } else {
                            let seed = self.effective_wall_secs().unsigned_abs() ^ (self.frame_gen.wrapping_mul(31));
                            match self.inbox_ui.start_receive(seed) {
                                Ok(msg) => { self.toast = Some(msg.clone()); Ok(msg) }
                                Err(e) => { self.toast = Some(e.clone()); Err(e) }
                            }
                        }
                    } else if let Some(item) = self.inbox_ui.staged.get(self.inbox_ui.selected_idx - 1).cloned() {
                        if item.route == crate::inbox::InboxRoute::YouTubeCookies {
                            return match self.youtube.import_cookies_from_file(&item.staged_path) {
                                Ok(cnt) => {
                                    self.inbox_ui.refresh();
                                    let msg = format!("YouTube signed in ({cnt} cookies stored privately 0600)");
                                    self.toast = Some(msg.clone());
                                    Ok(msg)
                                }
                                Err(e) => {
                                    self.toast = Some(e.clone());
                                    Err(e)
                                }
                            };
                        }
                        let res = crate::inbox::accept_staged_item(&self.col_dir, &item);
                        match res {
                            Ok(dest) => {
                                self.inbox_ui.refresh();
                                let msg = format!("Imported to {}", dest.file_name().and_then(|s| s.to_str()).unwrap_or("library"));
                                self.toast = Some(msg.clone());
                                Ok(msg)
                            }
                            Err(e) => {
                                self.toast = Some(e.clone());
                                Err(e)
                            }
                        }
                    } else {
                        Ok("Inbox empty".into())
                    }
                }
                Activity::DeckSelect => {
                    if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                        if row.has_children {
                            let _ = self.backend.toggle_deck_collapsed(row.deck_id, row.collapsed);
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                            if !self.deck_rows.is_empty() {
                                self.selected_deck_idx = self.selected_deck_idx.min(self.deck_rows.len() - 1);
                            }
                            Ok(if row.collapsed {
                                format!("Expanded '{}'", row.name)
                            } else {
                                format!("Collapsed '{}'", row.name)
                            })
                        } else {
                            self.backend.select_deck(row.deck_id)?;
                            self.activity = Activity::AnkiReview;
                            self.refresh_active_deck_options();
                            self.refresh_current_card()?;
                            Ok(format!("Selected deck '{}'", row.name))
                        }
                    } else if let Some((did, name)) = self.decks.get(self.selected_deck_idx).cloned() {
                        self.backend.select_deck(did)?;
                        self.activity = Activity::AnkiReview;
                        self.refresh_active_deck_options();
                        self.refresh_current_card()?;
                        Ok(format!("Selected deck '{name}'"))
                    } else {
                        Err("No deck available".into())
                    }
                }
                Activity::DeckOptions => {
                    let eff = self.deck_options_ui.as_mut().map(|u| u.confirm()).unwrap_or(crate::deck_options::DeckOptionsEffect::None);
                    self.handle_deck_options_effect(eff)
                }
                Activity::Slides => {
                    if self.slides.open_doc.is_some() {
                        self.slides.toggle_hud();
                        Ok("Toggled slide HUD".into())
                    } else {
                        self.slides.open_selected()
                    }
                }
                Activity::Files => {
                    if let Some(ent) = self.files.selected().cloned() {
                        if ent.is_dir {
                            self.files.enter_selected_dir()
                        } else if ent.name.to_ascii_lowercase().ends_with(".pdf") {
                            if let Some(parent) = ent.path.parent() {
                                self.slides.current_dir = parent.to_path_buf();
                                self.slides.refresh_entries();
                                if let Some(pos) = self.slides.entries.iter().position(|e| e.path == ent.path) {
                                    self.slides.selected_idx = pos;
                                    let res = self.slides.open_selected();
                                    self.transition_activity(Activity::Slides);
                                    res
                                } else {
                                    Err("Could not locate PDF in Slides".into())
                                }
                            } else {
                                Err("Invalid PDF path".into())
                            }
                        } else if ent.name.to_ascii_lowercase().ends_with(".apkg") {
                            let (decks, notes) = self.backend.import_apkg(&ent.path)?;
                            self.decks = self.backend.list_decks().unwrap_or_default();
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                            self.toast = Some(format!("Imported {notes} notes ({decks} decks)"));
                            Ok(format!("Imported {notes} notes"))
                        } else {
                            self.overlay = Overlay::FileActions;
                            self.overlay_idx = 0;
                            Ok("Opened file actions".into())
                        }
                    } else {
                        Err("Folder is empty".into())
                    }
                }
                Activity::Settings => match self.settings_page {
                    SettingsPage::Root => {
                        self.settings_sub_idx = 0;
                        self.settings_page = match self.settings_idx {
                            0 => SettingsPage::Display,
                            1 => SettingsPage::Network,
                            2 => SettingsPage::Audio,
                            3 => SettingsPage::Study,
                            4 => {
                                self.storage_cache = Some(crate::sys_tools::StorageBreakdown::scan(&self.files.root_dir));
                                SettingsPage::Storage
                            }
                            5 => {
                                self.record_battery_snapshot();
                                SettingsPage::Battery
                            }
                            6 => SettingsPage::Apps,
                            _ => SettingsPage::System,
                        };
                        Ok(format!("Opened {}", self.settings_page.title()))
                    }
                    SettingsPage::Display => match self.settings_sub_idx {
                        0 => {
                            self.theme_mode = self.theme_mode.toggle();
                            self.save_settings();
                            Ok(format!("Theme: {}", self.theme_mode.label()))
                        }
                        1 => {
                            self.accent_color = self.accent_color.next();
                            self.save_settings();
                            Ok(format!("Accent: {}", self.accent_color.label()))
                        }
                        2 => {
                            self.text_scale = self.text_scale.next();
                            self.save_settings();
                            Ok(format!("Text size: {}", self.text_scale.label()))
                        }
                        3 => {
                            self.brightness_pct = if self.brightness_pct >= 95 { 25 } else { (self.brightness_pct + 15).min(100) };
                            let _ = ultrax_platform::power::SysfsPowerControl::system_default().set_backlight_pct(self.brightness_pct);
                            self.save_settings();
                            Ok(format!("Brightness {}%", self.brightness_pct))
                        }
                        _ => {
                            self.motion_policy = self.motion_policy.next();
                            self.save_settings();
                            Ok(format!("Motion: {}", self.motion_policy.label()))
                        }
                    },
                    SettingsPage::Network => match self.settings_sub_idx {
                        0 => self.toggle_wifi_checked(),
                        1 => {
                            match crate::sys_tools::scan_wifi_networks() {
                                Ok(nets) => {
                                    self.wifi_networks = nets;
                                    self.settings_page = SettingsPage::WifiScan;
                                    self.settings_sub_idx = 0;
                                    Ok(format!("Found {} Wi-Fi networks", self.wifi_networks.len()))
                                }
                                Err(e) => Err(e),
                            }
                        }
                        2 => {
                            let msg = crate::sys_tools::forget_saved_wifi_networks()?;
                            self.toast = Some(msg.clone());
                            Ok(msg)
                        }
                        3 => Ok("USB-C Gadget active at 10.66.0.1".into()),
                        _ => Ok("Tailscale: offline / on-demand".into()),
                    },
                    SettingsPage::WifiScan => {
                        if let Some(net) = self.wifi_networks.get(self.settings_sub_idx).cloned() {
                            if net.connected {
                                self.toast = Some(format!("Already connected to {}", net.ssid));
                                Ok(format!("Connected to {}", net.ssid))
                            } else if !net.secured || crate::sys_tools::has_saved_wifi_network(&net.ssid) {
                                match crate::sys_tools::connect_wifi_network(&net.ssid, None) {
                                    Ok(msg) => {
                                        self.wifi_enabled = true;
                                        self.save_settings();
                                        self.toast = Some(msg.clone());
                                        self.settings_page = SettingsPage::Network;
                                        self.settings_sub_idx = 1;
                                        Ok(msg)
                                    }
                                    Err(e) if net.secured => {
                                        // Saved password failed -> prompt via OSK to re-enter
                                        self.toast = Some(e);
                                        self.osk = Some(crate::osk::OskState::new(
                                            format!("Wi-Fi password: {}", net.ssid),
                                            crate::osk::OskPurpose::WifiPassphrase { ssid: net.ssid },
                                            "",
                                            true,
                                        ));
                                        self.overlay = Overlay::Osk;
                                        Ok("Re-enter Wi-Fi passphrase".into())
                                    }
                                    Err(e) => {
                                        self.toast = Some(e.clone());
                                        Err(e)
                                    }
                                }
                            } else {
                                self.osk = Some(crate::osk::OskState::new(
                                    format!("Wi-Fi password: {}", net.ssid),
                                    crate::osk::OskPurpose::WifiPassphrase { ssid: net.ssid },
                                    "",
                                    true,
                                ));
                                self.overlay = Overlay::Osk;
                                Ok("Enter Wi-Fi passphrase".into())
                            }
                        } else {
                            Err("No Wi-Fi network selected".into())
                        }
                    }
                    SettingsPage::Audio => match self.settings_sub_idx {
                        0 => {
                            self.volume_pct = if self.volume_pct >= 95 { 20 } else { (self.volume_pct + 15).min(100) };
                            crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                            self.save_settings();
                            self.volume_hud_until = Some(Instant::now() + Duration::from_millis(1800));
                            Ok(format!("Volume {}%", self.volume_pct))
                        }
                        _ => {
                            self.audio_output = self.audio_output.toggle();
                            self.apply_audio_output_setting();
                            self.save_settings();
                            Ok(format!("Audio output: {}", self.audio_output.label()))
                        }
                    },
                    SettingsPage::Study => match self.settings_sub_idx {
                        0 => self.trigger_anki_sync(),
                        1 => {
                            if !self.sync_cfg.is_signed_in() {
                                self.trigger_anki_sync()
                            } else {
                                self.pending_sync_conflict = Some((
                                    "Choose direction to overwrite handheld or server:".into(),
                                    None,
                                    None,
                                ));
                                self.overlay = Overlay::SyncConflict;
                                self.overlay_idx = 0;
                                Ok("Choose one-way sync direction".into())
                            }
                        }
                        2 => {
                            self.osk = Some(crate::osk::OskState::new(
                                "AnkiWeb / Sync Username",
                                crate::osk::OskPurpose::AnkiSyncUser,
                                &self.sync_cfg.username,
                                false,
                            ));
                            self.overlay = Overlay::Osk;
                            Ok("Sign in to Anki sync".into())
                        }
                        3 => {
                            let cur = self.sync_cfg.endpoint.clone().unwrap_or_default();
                            self.osk = Some(crate::osk::OskState::new(
                                "Custom Sync Server URL (blank = AnkiWeb)",
                                crate::osk::OskPurpose::AnkiSyncEndpoint,
                                &cur,
                                false,
                            ));
                            self.overlay = Overlay::Osk;
                            Ok("Edit sync server URL".into())
                        }
                        4 => {
                            let did = self.deck_rows.get(self.selected_deck_idx).map(|r| r.deck_id)
                                .or_else(|| self.decks.first().map(|(id, _)| *id))
                                .unwrap_or(DeckId(1));
                            self.open_deck_options_for(did, Activity::Settings)
                        }
                        5 => {
                            let inbox = self.files.root_dir.join("Inbox");
                            let mut imported = 0usize;
                            if let Ok(rd) = std::fs::read_dir(&inbox) {
                                for ent in rd.flatten() {
                                    let p = ent.path();
                                    if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("apkg")).unwrap_or(false) {
                                        if let Ok((_, n)) = self.backend.import_apkg(&p) {
                                            imported += n;
                                        }
                                    }
                                }
                            }
                            self.decks = self.backend.list_decks().unwrap_or_default();
                            self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                            if imported > 0 {
                                self.toast = Some(format!("Imported {imported} notes from Inbox"));
                                Ok(format!("Imported {imported} notes"))
                            } else {
                                Ok("No .apkg files found in /data/study/Inbox".into())
                            }
                        }
                        6 => {
                            let exports = self.files.root_dir.join("Exports");
                            let out = exports.join(format!("gnosis_backup_{}.apkg", self.effective_wall_secs()));
                            let n = self.backend.export_apkg_with_scheduling(&out, None)?;
                            let msg = format!("Exported {n} notes to /data/study/Exports");
                            self.toast = Some(msg.clone());
                            Ok(msg)
                        }
                        _ => {
                            ultrax_sync::SyncAccountConfig::clear(&self.sync_cfg_path);
                            self.sync_cfg = ultrax_sync::SyncAccountConfig::default();
                            self.anki_sync_user.clear();
                            self.save_settings();
                            self.toast = Some("Signed out of Anki sync".into());
                            Ok("Signed out".into())
                        }
                    },
                    SettingsPage::Storage => match self.settings_sub_idx {
                        0 => {
                            self.storage_cache = Some(crate::sys_tools::StorageBreakdown::scan(&self.files.root_dir));
                            Ok("Refreshed storage usage".into())
                        }
                        _ => {
                            self.media_cache.clear();
                            self.slides.clear_cache();
                            self.toast = Some("Cleared in-memory media & slide caches".into());
                            Ok("Cleared caches".into())
                        }
                    },
                    SettingsPage::Battery => Ok("Battery telemetry records automatically".into()),
                    SettingsPage::Apps => {
                        if let Some(&id) = crate::registry::AppId::ALL.get(self.settings_sub_idx) {
                            match self.registry.toggle_app(id) {
                                Ok(enabled) => {
                                    if !enabled && id == crate::registry::AppId::YouTube {
                                        self.youtube.shutdown_and_reap_all();
                                    } else if !enabled && id == crate::registry::AppId::Media {
                                        self.media_lib.player.stop();
                                    } else if !enabled && id == crate::registry::AppId::Inbox {
                                        self.inbox_ui.stop_receive();
                                    }
                                    let max_tiles = self.registry.home_tiles().len();
                                    self.home_focus_idx = self.home_focus_idx.min(max_tiles);
                                    self.save_settings();
                                    let msg = format!("{}: {}", id.label(), if enabled { "Enabled" } else { "Disabled" });
                                    self.toast = Some(msg.clone());
                                    Ok(msg)
                                }
                                Err(e) => {
                                    self.toast = Some(e.clone());
                                    Err(e)
                                }
                            }
                        } else {
                            Ok("No app selected".into())
                        }
                    }
                    SettingsPage::Clock => match self.settings_sub_idx {
                        1 => {
                            self.timezone_idx = (self.timezone_idx + 1) % TIMEZONES.len();
                            self.save_settings();
                            Ok(format!("Timezone: {}", TIMEZONES[self.timezone_idx].0))
                        }
                        2 => {
                            let _ = std::process::Command::new("timedatectl").args(["set-ntp", "true"]).status();
                            self.manual_clock_anchor = None;
                            self.toast = Some("Auto-syncing time via Wi-Fi".into());
                            Ok("Auto-syncing time via Wi-Fi".into())
                        }
                        _ => Ok("Time updates automatically".into()),
                    },
                    SettingsPage::System => match self.settings_sub_idx {
                        0 => {
                            self.nerds_mode = !self.nerds_mode;
                            self.save_settings();
                            Ok(format!("Stats for Nerds: {}", if self.nerds_mode { "ON" } else { "OFF" }))
                        }
                        1 => {
                            self.settings_page = SettingsPage::Clock;
                            self.settings_sub_idx = 0;
                            Ok("Opened Date, Time & Timezone".into())
                        }
                        2 => {
                            self.overlay = Overlay::PowerConfirm;
                            self.overlay_idx = 0;
                            Ok("Opened power confirmation".into())
                        }
                        3 if self.nerds_mode => {
                            self.record_battery_snapshot();
                            self.transition_activity(Activity::PowerHud);
                            Ok("Opened Diagnostics".into())
                        }
                        _ => {
                            let lbl = Self::read_live_ota_slot_label();
                            self.toast = Some(format!("gnOSis · by oarasaiah · {lbl}"));
                            Ok(lbl)
                        }
                    },
                },
                Activity::AnkiReview => {
                    if self.current_card.is_none() {
                        self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                        self.activity = Activity::DeckSelect;
                        Ok("Back to decks".into())
                    } else {
                        self.handle_reveal_inner()
                    }
                }
                _ => Ok("Confirmed".into()),
            },
            AppAction::Reveal => self.handle_reveal_inner(),
            AppAction::Grade(g) if self.activity == Activity::DeckOptions && self.overlay == Overlay::None => {
                if let Some(ui) = self.deck_options_ui.as_mut() {
                    let next = match g {
                        StudyGrade::Again => ui.tab.prev(),
                        StudyGrade::Easy => ui.tab.next(),
                        _ => return Ok("Use L1 / R1 to switch tabs".into()),
                    };
                    ui.switch_tab(next);
                    Ok(format!("Tab: {}", next.label()))
                } else {
                    Ok("".into())
                }
            }
            AppAction::Grade(g) if self.activity == Activity::Slides && self.overlay == Overlay::None && self.slides.open_doc.is_some() => {
                match g {
                    StudyGrade::Again => self.slides.jump_first(),
                    StudyGrade::Hard => self.slides.jump_one_third(),
                    StudyGrade::Good => self.slides.jump_two_thirds(),
                    StudyGrade::Easy => self.slides.jump_last(),
                }
            }
            AppAction::Grade(g) if self.activity == Activity::Media && self.overlay == Overlay::None => {
                match g {
                    StudyGrade::Again => {
                        self.media_lib.tab = self.media_lib.tab.prev();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                    StudyGrade::Easy => {
                        self.media_lib.tab = self.media_lib.tab.next();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                    _ => Ok("Use L1 / R1 to switch tabs".into()),
                }
            }
            AppAction::Grade(g) if self.activity == Activity::Notebooks && self.overlay == Overlay::None => {
                if let Some(crate::study_modules_ui::ActiveNotebook::Flashcards { cards, idx, revealed, got_it, missed, .. }) = self.notebooks_lib.active.as_mut() {
                    if *revealed {
                        match g {
                            StudyGrade::Again => { *missed += 1; }
                            StudyGrade::Easy | StudyGrade::Good => { *got_it += 1; }
                            _ => return Ok("Use L1 (Missed) or R1 (Got it)".into()),
                        }
                        *idx = (*idx + 1) % cards.len().max(1);
                        *revealed = false;
                        return Ok("Graded notebook card".into());
                    }
                }
                Ok("Reveal card first".into())
            }
            AppAction::Grade(g) if self.activity == Activity::Reader && self.overlay == Overlay::None => {
                if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { lines, scroll_line, .. }) = self.reader_lib.active.as_mut() {
                    match g {
                        StudyGrade::Again => *scroll_line = scroll_line.saturating_sub(14),
                        StudyGrade::Easy => *scroll_line = (*scroll_line + 14).min(lines.len().saturating_sub(1)),
                        _ => {}
                    }
                }
                Ok("Reader page".into())
            }
            AppAction::Grade(g) if self.activity == Activity::YouTube && self.overlay == Overlay::None => {
                match g {
                    StudyGrade::Again => {
                        self.youtube.tab = self.youtube.tab.prev();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                    StudyGrade::Easy => {
                        self.youtube.tab = self.youtube.tab.next();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                    _ => Ok("Use L1 / R1 to switch tabs".into()),
                }
            }
            AppAction::Grade(g) => {
                if self.activity != Activity::AnkiReview || self.overlay != Overlay::None {
                    return Err("Grading is only allowed while actively reviewing a card".into());
                }
                if !self.collection_available {
                    return Err(self.collection_error.clone().unwrap_or_else(|| "Collection unavailable — reopen required".into()));
                }
                if !self.revealed {
                    return Err("Reveal answer before grading".into());
                }
                if self.grade_armed_frame.is_none() {
                    return Err("Answer frame not yet presented — wait for display before grading".into());
                }
                self.grade_armed_frame = None;
                self.pending_grade_arm = false;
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
                let cap_ms = self.active_deck_options.as_ref().map(|o| o.cap_answer_time_to_secs.saturating_mul(1000)).unwrap_or(60_000).max(10_000);
                let ms = self.review_start.elapsed().as_millis().clamp(100, cap_ms as u128) as u32;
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
                if self.activity == Activity::DeckSelect {
                    return Err("Use Y -> Sync now on Decks; X is Undo during review".into());
                }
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

    fn cycle_sync_server(&mut self, dir: i32) -> Result<String, String> {
        let cur = self.sync_cfg.endpoint.as_deref().unwrap_or("");
        let idx = if cur.is_empty() { 0i32 } else if cur.contains("10.66.0.2") { 1 } else { 0 };
        let next = (idx + dir).rem_euclid(2);
        self.sync_cfg.endpoint = if next == 0 { None } else { Some("http://10.66.0.2:8080/".into()) };
        let _ = self.sync_cfg.save(&self.sync_cfg_path);
        let lbl = self.sync_cfg.endpoint_label();
        self.toast = Some(format!("Sync server: {lbl}"));
        Ok(format!("Sync server: {lbl}"))
    }

    fn handle_reveal_inner(&mut self) -> Result<String, String> {
        if self.activity != Activity::AnkiReview || self.overlay != Overlay::None {
            return Err("Cannot reveal outside active card review".into());
        }
        let Some(card) = &self.current_card else {
            return Err("No active card to reveal".into());
        };
        self.revealed = true;
        self.pending_grade_arm = true;
        self.grade_armed_frame = None;
        self.presented_card_id = Some(card.card_id);
        self.scroll_y = 0;
        self.reveal_elapsed_ms = Some(self.review_start.elapsed().as_millis() as u32);
        self.answer_shown_at = Some(Instant::now());
        self.auto_advance_fired = false;
        self.rebuild_cached_doc();
        if let Some(c) = &self.current_card {
            let autoplay = self.active_deck_options.as_ref().map(|o| !o.disable_autoplay).unwrap_or(true);
            if autoplay {
                let a_sounds = crate::anki_audio::select_replay_files(&c.question_html, &c.answer_html, true, true);
                if !a_sounds.is_empty() {
                    self.audio_player.play_files(&self.media_dir, a_sounds);
                }
            }
        }
        Ok("Answer revealed".into())
    }

    fn draw_top_status_strip(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let tz_off = TIMEZONES.get(self.timezone_idx).map(|t| t.2).unwrap_or(0);
        let (time_s, _) = format_local_clock(self.effective_wall_secs(), tz_off);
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
        let live_wifi = self.wifi_state.lock().map(|g| g.clone()).unwrap_or(crate::sys_tools::WifiConnectionState::Off);
        let (net_icon, net_tint) = match live_wifi {
            crate::sys_tools::WifiConnectionState::Off => ("plane", pal.text_muted),
            crate::sys_tools::WifiConnectionState::Online => ("wifi", pal.status_ok),
            crate::sys_tools::WifiConnectionState::LocalOnly | crate::sys_tools::WifiConnectionState::AddressAcquired => ("wifi", pal.status_warn),
            crate::sys_tools::WifiConnectionState::Scanning | crate::sys_tools::WifiConnectionState::Joining { .. } => ("signal_1", pal.text_secondary),
            crate::sys_tools::WifiConnectionState::SignInRequired { .. } | crate::sys_tools::WifiConnectionState::Failed(_) => ("wifi_lock", pal.anki_learn),
        };
        self.fb.draw_icon(&mut self.icon_cache, net_icon, right_x - 134, 16, 22, Some(net_tint));
    }

    fn draw_focus_box(&mut self, rect: DirtyRect, radius: f32, focused: bool, fill: [u8; 4], pal: &ThemePalette) {
        let bg = if focused { pal.focus_fill } else { fill };
        self.fb.fill_rounded_rect(rect, radius, bg);
        if focused {
            self.fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
        }
    }

    pub fn render_frame(&mut self) {
        let pal = ThemePalette::for_mode_and_accent(self.theme_mode, self.accent_color);
        let w = self.fb.width();
        let h = self.fb.height();
        self.fb.fill_rect(DirtyRect::full(w, h), pal.bg_canvas);

        match self.activity {
            Activity::Home => self.render_home(&pal),
            Activity::DeckSelect => self.render_decks(&pal),
            Activity::DeckOptions => {
                self.draw_top_status_strip(&pal);
                if let Some(ui) = &self.deck_options_ui {
                    ui.render(&mut self.fb, &mut self.tt, &pal, self.text_scale);
                }
            }
            Activity::Slides => self.render_slides(&pal),
            Activity::Media => self.render_media(&pal),
            Activity::Notebooks => self.render_notebooks(&pal),
            Activity::Reader => self.render_reader(&pal),
            Activity::Inbox => self.render_inbox(&pal),
            Activity::Files => self.render_files(&pal),
            Activity::YouTube => self.render_youtube(&pal),
            Activity::AnkiReview => self.render_anki_review(&pal),
            Activity::Stats => self.render_stats(&pal),
            Activity::Settings => self.render_settings(&pal),
            Activity::PowerHud => self.render_power_hud(&pal),
        }

        if self.overlay != Overlay::None {
            self.render_overlay(&pal);
        }


        if self.volume_hud_until.is_some() {
            let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
            let vw = 340u32.min(w.saturating_sub(64));
            let vx = (w - vw) / 2;
            let vy = 16u32;
            let rect = DirtyRect { x: vx, y: vy, w: vw, h: 46 };
            self.fb.fill_rounded_rect(rect, RADIUS_LG, pal.bg_elevated);
            self.fb.stroke_rounded_rect_inset(rect, RADIUS_LG, 1.2, pal.border_strong);
            self.fb.draw_icon(&mut self.icon_cache, "volume", (vx + 16) as i32, (vy + 11) as i32, 24, Some(pal.accent_solid));
            let track = DirtyRect { x: vx + 50, y: vy + 19, w: vw.saturating_sub(176), h: 8 };
            self.fb.fill_rounded_rect(track, 4.0, pal.border_subtle);
            let fw = ((track.w as f32) * (self.volume_pct as f32 / 100.0)).round() as u32;
            if fw > 0 {
                self.fb.fill_rounded_rect(DirtyRect { x: track.x, y: track.y, w: fw.min(track.w), h: 8 }, 4.0, pal.accent_solid);
            }
            let lbl = format!("{}% · {}", self.volume_pct, if self.audio_output == crate::sys_tools::AudioOutput::Speaker { "SPK" } else { "AUX" });
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, (vx + vw.saturating_sub(118)) as i32, (vy + 10) as i32, 104.0,
                meta.px * 0.88, meta.line_h, 600, TextAlign::Right, &lbl, pal.text_primary, vy as i32, (vy + 46) as i32,
            );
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
        let hero_text_w = hero.w.saturating_sub(210) as f32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb, 78, 200, hero_text_w, pr.px * 0.92, pr.line_h, 600, TextAlign::Left,
            &deck_title, pal.text_primary, 194, 248,
        );
        let agg_due = self.total_collection_due();
        let due_str = format!(
            "{} new · {} learning · {} due",
            agg_due.new_count, agg_due.learning_count, agg_due.review_count
        );
        let _ = self.tt.draw_text_styled(
            &mut self.fb, 78, 250, 620.0, mt.px, mt.line_h, 400, false, TextAlign::Left,
            &due_str, pal.text_secondary, 0, h as i32,
        );
        self.fb.draw_brand_logo(&mut self.icon_cache, (w - 174) as i32, 170, 100, pal.accent_solid);

        // Responsive Apps grid via AppRegistry + compute_home_layout (P1 07, P1 10)
        let tiles = self.registry.home_tiles();
        let lay = crate::registry::compute_home_layout(w, h, tiles.len());
        if !lay.compact {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 330, 300.0, lb.px, lb.line_h, 600, false, TextAlign::Left,
                "Apps", pal.text_primary, 0, h as i32,
            );
        }
        for (i, app_id) in tiles.iter().enumerate() {
            let Some(&rect) = lay.tile_rects.get(i) else { continue };
            if rect.y >= h { continue; }
            let focused = self.home_focus_idx == i + 1;
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let ic_tint = if focused { pal.focus_ring } else { pal.text_secondary };
            if lay.compact {
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, (rect.x + 12) as i32, (rect.y + 10) as i32,
                    (rect.w.saturating_sub(24)) as f32, mt.px, mt.line_h, 600, TextAlign::Left,
                    app_id.label(), pal.text_primary, rect.y as i32, (rect.y + rect.h) as i32,
                );
            } else {
                self.fb.draw_icon(
                    &mut self.icon_cache,
                    app_id.icon(),
                    (rect.x + (rect.w.saturating_sub(36)) / 2) as i32,
                    (rect.y + 26) as i32,
                    36,
                    Some(ic_tint),
                );
                let tile_lbl_px = (lb.px * 1.12).min(28.0);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, (rect.x + 8) as i32, (rect.y + 76) as i32,
                    (rect.w.saturating_sub(16)) as f32,
                    tile_lbl_px, tile_lbl_px * 1.25, 600, TextAlign::Center,
                    app_id.label(), pal.text_primary, (rect.y + 68) as i32, (rect.y + rect.h.saturating_sub(6)) as i32,
                );
            }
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
        let sync_badge = if self.sync_cfg.is_signed_in() {
            if self.sync_cfg.endpoint.as_deref().map(|e| e.contains("10.66.0.2")).unwrap_or(false) {
                "[X] Laptop sync"
            } else {
                "[X] AnkiWeb"
            }
        } else {
            "[X] Sign in"
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb, (w - 208) as i32, 72, 160.0, mt.px, mt.line_h, 400, TextAlign::Right,
            sync_badge, pal.text_secondary, 64, 102,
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
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, 102 + indent, (y + 14) as i32, (col_new - 116 - indent).max(160) as f32,
                rw.px, rw.line_h, if row.has_children { 600 } else { 400 }, TextAlign::Left, &row.name, pal.text_primary, y as i32, (y + 66) as i32,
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

        // Live answer timer pill when show_timer is enabled in Deck Options
        if self.active_deck_options.as_ref().map(|o| o.show_timer).unwrap_or(false) {
            let secs = if self.revealed && self.active_deck_options.as_ref().map(|o| o.stop_timer_on_answer).unwrap_or(false) {
                self.reveal_elapsed_ms.unwrap_or(0) / 1000
            } else {
                self.review_start.elapsed().as_secs() as u32
            };
            let ts = format!("{:02}:{:02}", secs / 60, secs % 60);
            let pill = DirtyRect { x: w.saturating_sub(116), y: 8, w: 80, h: 28 };
            self.fb.fill_rounded_rect(pill, 14.0, pal.bg_surface);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, pill.x as i32, pill.y as i32 + 3, pill.w as f32,
                16.0, 22.0, 600, TextAlign::Center, &ts, pal.text_secondary, 8, 36,
            );
        }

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
            self.fb.draw_button_cap(&mut self.tt, cx, cy, 30, 30, "A", true, pal.btn_a_red, pal.btn_a_red);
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
                ("L1", "Again", &card.interval_labels[0], pal.grade_again, pal.grade_again_bg),
                ("L2", "Hard", &card.interval_labels[1], pal.grade_hard, pal.grade_hard_bg),
                ("R2", "Good", &card.interval_labels[2], pal.grade_good, pal.grade_good_bg),
                ("R1", "Easy", &card.interval_labels[3], pal.grade_easy, pal.grade_easy_bg),
            ];
            for (i, (cap, name, ivl, fg, bg)) in grades.iter().enumerate() {
                let x = 24 + (i as u32) * (pill_w + gap);
                self.fb.fill_rounded_rect(DirtyRect { x, y: dock_y, w: pill_w, h: pill_h }, RADIUS_MD, *bg);
                let cap_w = 38u32;
                let cap_h = 26u32;
                let cap_x = (x + (pill_w.saturating_sub(cap_w)) / 2) as i32;
                self.fb.draw_button_cap(&mut self.tt, cap_x, (dock_y + 6) as i32, cap_w, cap_h, cap, false, *fg, *fg);
                let sub = format!("{name} · {ivl}");
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, (x + 8) as i32, (dock_y + 38) as i32, (pill_w.saturating_sub(16)) as f32,
                    mt.px * 0.96, mt.line_h, 600, TextAlign::Center, &sub, *fg,
                    (dock_y + 34) as i32, (dock_y + pill_h) as i32,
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
                Ok(page_arc) => {
                    let (iw, ih, rgba) = (page_arc.0, page_arc.1, &page_arc.2);
                    let eff_w = ((w as f32) * doc.zoom).round().max(1.0);
                    let eff_h = ((h as f32) * doc.zoom).round().max(1.0);
                    // Aspect-preserving target display box at current zoom
                    let img_aspect = (iw as f32) / (ih.max(1) as f32);
                    let box_aspect = eff_w / eff_h;
                    let (disp_w, disp_h) = if img_aspect > box_aspect {
                        (eff_w, eff_w / img_aspect)
                    } else {
                        (eff_h * img_aspect, eff_h)
                    };
                    let ox = ((w as f32 - disp_w) * 0.5).round() as i32 - doc.pan_x;
                    let oy = ((h as f32 - disp_h) * 0.5).round() as i32 - doc.pan_y;
                    let scale_x = (iw as f32) / disp_w.max(1.0);
                    let scale_y = (ih as f32) / disp_h.max(1.0);
                    let dst_y0 = oy.max(0) as u32;
                    let dst_y1 = (oy + disp_h.round() as i32).min(h as i32).max(0) as u32;
                    let dst_x0 = ox.max(0) as u32;
                    let dst_x1 = (ox + disp_w.round() as i32).min(w as i32).max(0) as u32;
                    let fb_w_usize = w as usize;
                    let dst_buf = self.fb.pixels_mut();
                    for dy in dst_y0..dst_y1 {
                        let sy = (((dy as i32 - oy) as f32) * scale_y).floor().clamp(0.0, (ih - 1) as f32) as u32;
                        let srow = (sy * iw) as usize;
                        let drow = (dy as usize) * fb_w_usize;
                        for dx in dst_x0..dst_x1 {
                            let sx = (((dx as i32 - ox) as f32) * scale_x).floor().clamp(0.0, (iw - 1) as f32) as u32;
                            let si = (srow + sx as usize) * 4;
                            let di = (drow + dx as usize) * 4;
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
                    self.slides.schedule_prefetch(w, h);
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
            } else {
                crate::sys_tools::format_bytes(ent.size_bytes)
            };
            let _ = self.tt.draw_text_styled(&mut self.fb, (w - 184) as i32, val_y, 120.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &right_lbl, pal.text_secondary, clip_y0, clip_y1);
            y += 72;
        }
    }

    fn render_files(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let crumb = self.files.breadcrumb();
        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 52, (w - 96) as f32, hd.px, hd.line_h, 600, false, TextAlign::Left, &crumb, pal.text_primary, 0, 118);

        let mut y = 124u32;
        if let Some(clip) = self.files.clipboard.clone() {
            let banner = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 42 };
            self.fb.fill_rounded_rect(banner, RADIUS_SM, pal.bg_surface);
            let op_s = if clip.op == crate::files::ClipboardOp::Copy { "Copy" } else { "Cut" };
            let msg = format!("Clipboard ({op_s}): {} — press Y -> Paste here", clip.name);
            let _ = self.tt.draw_text_styled(&mut self.fb, 64, (y + 8) as i32, (w - 128) as f32, mt.px * 0.9, mt.line_h, 600, false, TextAlign::Left, &msg, pal.accent_solid, y as i32, (y + 42) as i32);
            y += 50;
        }

        if self.files.entries.is_empty() {
            let _ = self.tt.draw_text_styled(&mut self.fb, 48, 260, (w - 96) as f32, rw.px, rw.line_h, 400, false, TextAlign::Center, "Empty folder (press Y for New Folder / Paste)", pal.text_secondary, 120, h as i32);
        } else {
            let row_h = 66u32;
            let visible = 7usize;
            let start = self.files.scroll_offset;
            let end = (start + visible).min(self.files.entries.len());
            for idx in start..end {
                let ent = self.files.entries[idx].clone();
                let focused = idx == self.files.selected_idx;
                let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: row_h };
                self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
                let ic = if ent.is_dir { "folder" } else { "file" };
                self.fb.draw_icon(&mut self.icon_cache, ic, 68, (y + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                let clip_y0 = y as i32;
                let clip_y1 = (y + row_h) as i32;
                let name_y = (y + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
                let val_y = (y + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
                let _ = self.tt.draw_text_styled(&mut self.fb, 108, name_y, (w - 300) as f32, rw.px * 0.92, rw.line_h, 400, false, TextAlign::Left, &ent.name, pal.text_primary, clip_y0, clip_y1);
                let right = if ent.is_dir { "Folder >".into() } else { crate::sys_tools::format_bytes(ent.size_bytes) };
                let _ = self.tt.draw_text_styled(&mut self.fb, (w - 204) as i32, val_y, 140.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &right, pal.text_secondary, clip_y0, clip_y1);
                y += 70;
            }
        }
        // Bottom storage footer
        if let Some((used, total, avail)) = crate::sys_tools::fs_usage_bytes(&self.files.root_dir) {
            let foot = format!(
                "Study Storage: {} used / {} total ({} free)  ·  Y: Actions",
                crate::sys_tools::format_bytes(used),
                crate::sys_tools::format_bytes(total),
                crate::sys_tools::format_bytes(avail)
            );
            let _ = self.tt.draw_text_styled(&mut self.fb, 48, (h - 42) as i32, (w - 96) as f32, mt.px * 0.85, mt.line_h, 400, false, TextAlign::Left, &foot, pal.text_muted, (h - 48) as i32, h as i32);
        }
    }



    fn render_media(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 52, (w.saturating_sub(96)) as f32, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Left,
            "Media & Lectures", pal.text_primary, 0, 118,
        );

        // 4 Tabs
        let tabs = crate::study_modules_ui::MediaTab::ALL;
        let tab_w = (w.saturating_sub(96) / 4).max(80);
        for (i, t) in tabs.iter().enumerate() {
            let active = *t == self.media_lib.tab;
            let rect = DirtyRect { x: 48 + (i as u32) * tab_w, y: 112, w: tab_w.saturating_sub(8), h: 42 };
            self.draw_focus_box(rect, RADIUS_MD, active, pal.bg_surface, pal);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, (rect.x + 8) as i32, (rect.y + 10) as i32, (rect.w.saturating_sub(16)) as f32,
                mt.px, mt.line_h, if active { 600 } else { 400 }, TextAlign::Center,
                t.label(), if active { pal.focus_ring } else { pal.text_secondary }, rect.y as i32, (rect.y + rect.h) as i32,
            );
        }

        if let Some(a) = self.media_lib.active.clone() {
            let panel = DirtyRect { x: 48, y: 170, w: w.saturating_sub(96), h: h.saturating_sub(240) };
            self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_surface);
            self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
            let snap = self.media_lib.player.snapshot.clone();
            let state_lbl = if !snap.running { "Stopped" } else if snap.paused { "Paused" } else { "Playing" };
            let hdr = format!("{} · {} · {:02}:{:02}/{:02}:{:02} · {:.2}x", a.entry.title, state_lbl, (snap.time_pos_secs as u64)/60, (snap.time_pos_secs as u64)%60, (snap.duration_secs as u64)/60, (snap.duration_secs as u64)%60, snap.speed);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, 68, 188, (panel.w.saturating_sub(40)) as f32, rw.px, rw.line_h, 600, TextAlign::Left,
                &hdr, pal.text_primary, 180, 232,
            );
            if a.transcript.cues.is_empty() {
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, 68, 250, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 400, false, TextAlign::Left,
                    "No .srt / .vtt / .json transcript alongside this file. Place a matching filename.srt or .json to view synchronized captions.",
                    pal.text_secondary, 240, (h.saturating_sub(80)) as i32,
                );
            } else {
                let start = a.cue_idx.saturating_sub(2);
                let mut y = 242u32;
                for (ci, cue) in a.transcript.cues.iter().enumerate().skip(start).take(7) {
                    if y + 48 > h.saturating_sub(74) { break; }
                    let focused = ci == a.cue_idx;
                    let r = DirtyRect { x: 64, y, w: panel.w.saturating_sub(32), h: 46 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_canvas, pal);
                    let secs = cue.start_ms / 1000;
                    let line = format!("{:02}:{:02}  {}", secs / 60, secs % 60, cue.text);
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb, 78, (y + 11) as i32, (r.w.saturating_sub(28)) as f32,
                        mt.px, mt.line_h, if focused { 600 } else { 400 }, TextAlign::Left,
                        &line, pal.text_primary, y as i32, (y + 46) as i32,
                    );
                    y += 50;
                }
            }
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32,
                mt.px, mt.line_h, 400, TextAlign::Center,
                "A Play/Pause · Left/Right Speed (1.25x step) · Up/Down Cues · B Back",
                pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32,
            );
            return;
        }

        if self.media_lib.entries.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 210, (w.saturating_sub(96)) as f32, rw.px, rw.line_h, 400, false, TextAlign::Left,
                "No media found yet. Place audio, video, or .srt/.json transcripts in /data/study/Lectures or /data/study/Media (or send via Inbox -> Receive).",
                pal.text_secondary, 190, (h.saturating_sub(80)) as i32,
            );
        } else {
            let mut y = 172u32;
            let entries = self.media_lib.entries.clone();
            for (i, ent) in entries.iter().enumerate().take(8) {
                if y + 60 > h.saturating_sub(64) { break; }
                let focused = i == self.media_lib.selected_idx;
                let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 58 };
                self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                let ic = if ent.kind == "Video" { "play" } else if ent.kind == "Transcript" { "captions" } else { "audio" };
                self.fb.draw_icon(&mut self.icon_cache, ic, 66, (y + 17) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                let meta = format!("{}{}", ent.kind, if ent.transcript_path.is_some() { " + CC" } else { "" });
                let _ = self.tt.draw_text_single_line(&mut self.fb, 104, (y + 16) as i32, (rect.w.saturating_sub(210)) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, &ent.title, pal.text_primary, y as i32, (y + 58) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (w.saturating_sub(180)) as i32, (y + 18) as i32, 120.0, mt.px, mt.line_h, 400, TextAlign::Right, &meta, pal.text_secondary, y as i32, (y + 58) as i32);
                y += 64;
            }
        }
        let _ = self.tt.draw_text_single_line(
            &mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32,
            mt.px, mt.line_h, 400, TextAlign::Center,
            "L1/R1 Switch Tab · A Open · B Home · FN Help",
            pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32,
        );
    }

    fn render_notebooks(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 52, (w.saturating_sub(96)) as f32, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Left,
            "Notebooks & Quizzes", pal.text_primary, 0, 118,
        );

        if let Some(active) = self.notebooks_lib.active.clone() {
            let panel = DirtyRect { x: 48, y: 126, w: w.saturating_sub(96), h: h.saturating_sub(196) };
            self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_surface);
            self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
            match active {
                crate::study_modules_ui::ActiveNotebook::Flashcards { title, cards, idx, revealed, got_it, missed } => {
                    let hdr = format!("{title} · Card {}/{} · Got it: {got_it} · Missed: {missed}", idx + 1, cards.len());
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 68, 146, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &hdr, pal.focus_ring, 140, 182);
                    if let Some(c) = cards.get(idx) {
                        let _ = self.tt.draw_text_styled(&mut self.fb, 68, 196, (panel.w.saturating_sub(40)) as f32, rw.px, rw.line_h, 600, false, TextAlign::Left, &c.front, pal.text_primary, 190, 340);
                        if revealed {
                            let ans = match &c.explanation {
                                Some(ex) => format!("{}

Note: {ex}", c.back),
                                None => c.back.clone(),
                            };
                            let _ = self.tt.draw_text_styled(&mut self.fb, 68, 356, (panel.w.saturating_sub(40)) as f32, rw.px * 0.92, rw.line_h, 400, false, TextAlign::Left, &ans, pal.text_secondary, 348, (h.saturating_sub(80)) as i32);
                        }
                    }
                    let hint = if revealed { "L1 Missed · R1 Got it · A Next · B Back" } else { "A Reveal Answer · B Back" };
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, hint, pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
                }
                crate::study_modules_ui::ActiveNotebook::Quiz { quiz, item_idx, choice_idx, selected_ids, submitted, last_correct, state } => {
                    let hdr = format!("{} · Q{}/{} · Missed: {}", quiz.title, item_idx + 1, quiz.items.len(), state.missed_ids.len());
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 68, 146, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &hdr, pal.focus_ring, 140, 182);
                    if let Some(item) = quiz.items.get(item_idx) {
                        let _ = self.tt.draw_text_styled(&mut self.fb, 68, 190, (panel.w.saturating_sub(40)) as f32, rw.px, rw.line_h, 600, false, TextAlign::Left, &item.prompt, pal.text_primary, 186, 290);
                        let mut y = 296u32;
                        for (ci, ch) in item.choices.iter().enumerate() {
                            if y + 50 > h.saturating_sub(110) { break; }
                            let focused = ci == choice_idx;
                            let r = DirtyRect { x: 68, y, w: panel.w.saturating_sub(40), h: 48 };
                            self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_canvas, pal);
                            let ch_lbl = if item.correct_ids.len() > 1 { format!("{} {}", if selected_ids.contains(&ch.id) { "[x]" } else { "[ ]" }, ch.text) } else { ch.text.clone() };
                            let _ = self.tt.draw_text_single_line(&mut self.fb, 84, (y + 12) as i32, (r.w.saturating_sub(32)) as f32, mt.px, mt.line_h, 500, TextAlign::Left, &ch_lbl, pal.text_primary, y as i32, (y + 48) as i32);
                            y += 54;
                        }
                        if submitted {
                            let res_txt = format!(
                                "{}  {}",
                                if last_correct == Some(true) { "Correct!" } else { "Incorrect." },
                                item.explanation.as_deref().unwrap_or("")
                            );
                            let col = if last_correct == Some(true) { pal.status_ok } else { pal.anki_learn };
                            let _ = self.tt.draw_text_single_line(&mut self.fb, 68, (h.saturating_sub(106)) as i32, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &res_txt, col, (h.saturating_sub(112)) as i32, (h.saturating_sub(72)) as i32);
                        }
                    }
                    let hint = if submitted { "A Next Question · B Back" } else { "Up/Down Choose · A Submit · B Back" };
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, hint, pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
                }
            }
            return;
        }

        if self.notebooks_lib.entries.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 160, (w.saturating_sub(96)) as f32, rw.px, rw.line_h, 400, false, TextAlign::Left,
                "No offline notebooks yet. Export NotebookLM or Quizlet flashcards as .csv/.tsv or quizzes as .json into /data/study/Notebooks (or send via Inbox -> Receive).",
                pal.text_secondary, 150, (h.saturating_sub(80)) as i32,
            );
        } else {
            let mut y = 136u32;
            let entries = self.notebooks_lib.entries.clone();
            for (i, ent) in entries.iter().enumerate().take(8) {
                if y + 60 > h.saturating_sub(64) { break; }
                let focused = i == self.notebooks_lib.selected_idx;
                let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 58 };
                self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                let ic = if ent.kind == "Quiz" { "check" } else { "book" };
                self.fb.draw_icon(&mut self.icon_cache, ic, 66, (y + 17) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                let _ = self.tt.draw_text_single_line(&mut self.fb, 104, (y + 16) as i32, (rect.w.saturating_sub(200)) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, &ent.title, pal.text_primary, y as i32, (y + 58) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (w.saturating_sub(180)) as i32, (y + 18) as i32, 120.0, mt.px, mt.line_h, 400, TextAlign::Right, ent.kind, pal.text_secondary, y as i32, (y + 58) as i32);
                y += 64;
            }
        }
        let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "A Open · B Home · FN Help", pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
    }

    fn render_reader(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 52, (w.saturating_sub(96)) as f32, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Left,
            "Reader & Tables", pal.text_primary, 0, 118,
        );

        if let Some(active) = self.reader_lib.active.clone() {
            let panel = DirtyRect { x: 48, y: 126, w: w.saturating_sub(96), h: h.saturating_sub(196) };
            self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_surface);
            self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
            match active {
                crate::study_modules_ui::ActiveReaderDoc::Text { title, lines, scroll_line } => {
                    let hdr = format!("{title} · Line {}/{}", scroll_line + 1, lines.len().max(1));
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 68, 144, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &hdr, pal.focus_ring, 138, 178);
                    let mut y = 186u32;
                    for line in lines.iter().skip(scroll_line).take(16) {
                        if y + 30 > h.saturating_sub(78) { break; }
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 68, y as i32, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 400, TextAlign::Left, line, pal.text_primary, y as i32, (y + 30) as i32);
                        y += 30;
                    }
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "Up/Down Scroll · L1/R1 Page · B Back", pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
                }
                crate::study_modules_ui::ActiveReaderDoc::Table { title, doc, row_idx, col_idx } => {
                    let hdr = format!("{title} · Row {}/{} Col {}/{}", row_idx + 1, doc.rows.len().max(1), col_idx + 1, doc.headers.len().max(1));
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 68, 144, (panel.w.saturating_sub(40)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &hdr, pal.focus_ring, 138, 178);
                    let cols_vis = doc.headers.len().clamp(1, 4);
                    let col_w = (panel.w.saturating_sub(40) / cols_vis as u32).max(80);
                    for (ci, htxt) in doc.headers.iter().take(cols_vis).enumerate() {
                        let _ = self.tt.draw_text_single_line(&mut self.fb, (68 + (ci as u32) * col_w) as i32, 188, (col_w.saturating_sub(8)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, htxt, pal.text_primary, 184, 218);
                    }
                    let start_r = row_idx.saturating_sub(3);
                    let mut y = 226u32;
                    for (ri, row) in doc.rows.iter().enumerate().skip(start_r).take(9) {
                        if y + 36 > h.saturating_sub(80) { break; }
                        for (ci, cell) in row.iter().take(cols_vis).enumerate() {
                            let focused = ri == row_idx && ci == col_idx;
                            let r = DirtyRect { x: 64 + (ci as u32) * col_w, y, w: col_w.saturating_sub(6), h: 34 };
                            if focused {
                                self.draw_focus_box(r, RADIUS_MD, true, pal.bg_canvas, pal);
                            }
                            let _ = self.tt.draw_text_single_line(&mut self.fb, (r.x + 6) as i32, (y + 6) as i32, (r.w.saturating_sub(12)) as f32, mt.px, mt.line_h, 400, TextAlign::Left, cell, pal.text_primary, y as i32, (y + 34) as i32);
                        }
                        y += 38;
                    }
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "D-Pad Move Cell · A Expand Cell · B Back", pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
                }
            }
            return;
        }

        if self.reader_lib.entries.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 160, (w.saturating_sub(96)) as f32, rw.px, rw.line_h, 400, false, TextAlign::Left,
                "No documents yet. Place .md, .txt, .csv, or .tsv files in /data/study/Books or /data/study/Notes (or send via Inbox -> Receive).",
                pal.text_secondary, 150, (h.saturating_sub(80)) as i32,
            );
        } else {
            let mut y = 136u32;
            let entries = self.reader_lib.entries.clone();
            for (i, ent) in entries.iter().enumerate().take(8) {
                if y + 60 > h.saturating_sub(64) { break; }
                let focused = i == self.reader_lib.selected_idx;
                let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 58 };
                self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                let ic = if ent.kind == "Table" { "grid" } else { "bookmark" };
                self.fb.draw_icon(&mut self.icon_cache, ic, 66, (y + 17) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                let _ = self.tt.draw_text_single_line(&mut self.fb, 104, (y + 16) as i32, (rect.w.saturating_sub(200)) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, &ent.title, pal.text_primary, y as i32, (y + 58) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (w.saturating_sub(180)) as i32, (y + 18) as i32, 120.0, mt.px, mt.line_h, 400, TextAlign::Right, ent.kind, pal.text_secondary, y as i32, (y + 58) as i32);
                y += 64;
            }
        }
        let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "A Open · B Home · FN Help", pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
    }

    fn render_inbox(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let _ = self.tt.draw_text_styled(
            &mut self.fb, 48, 52, (w.saturating_sub(96)) as f32, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Left,
            "Inbox & Receive", pal.text_primary, 0, 118,
        );

        // Row 0: Receive Session control
        let rx_rect = DirtyRect { x: 48, y: 128, w: w.saturating_sub(96), h: 74 };
        self.draw_focus_box(rx_rect, RADIUS_MD, self.inbox_ui.selected_idx == 0, pal.bg_surface, pal);
        self.fb.draw_icon(&mut self.icon_cache, "download", 66, 153, 24, Some(pal.focus_ring));
        let (rx_title, rx_sub) = if let Some(sess) = &self.inbox_ui.receive_session {
            (
                format!("Receive Active · Pairing Code: {}", sess.pairing_code),
                format!("Send to {} (A to Stop · auto-closes in 2m)", sess.bind_addr),
            )
        } else {
            (
                "Start Local Receive Session (2 min)".to_string(),
                "Generate a 6-digit pairing code to receive files into Inbox".to_string(),
            )
        };
        let _ = self.tt.draw_text_single_line(&mut self.fb, 104, 138, (rx_rect.w.saturating_sub(70)) as f32, rw.px * 0.9, rw.line_h, 600, TextAlign::Left, &rx_title, pal.text_primary, 132, 168);
        let _ = self.tt.draw_text_single_line(&mut self.fb, 104, 168, (rx_rect.w.saturating_sub(70)) as f32, mt.px, mt.line_h, 400, TextAlign::Left, &rx_sub, pal.text_secondary, 164, 198);

        if self.inbox_ui.staged.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb, 48, 224, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, false, TextAlign::Left,
                "No pending imports in Inbox. Files placed in /data/study/Inbox or received over Wi-Fi/USB appear here for review before importing.",
                pal.text_secondary, 220, (h.saturating_sub(80)) as i32,
            );
        } else {
            let mut y = 216u32;
            let staged = self.inbox_ui.staged.clone();
            for (i, item) in staged.iter().enumerate().take(7) {
                if y + 58 > h.saturating_sub(64) { break; }
                let focused = self.inbox_ui.selected_idx == i + 1;
                let r = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 56 };
                self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_surface, pal);
                let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 14) as i32, (r.w.saturating_sub(260)) as f32, rw.px * 0.88, rw.line_h, 500, TextAlign::Left, &item.file_name, pal.text_primary, y as i32, (y + 56) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (w.saturating_sub(240)) as i32, (y + 16) as i32, 180.0, mt.px, mt.line_h, 400, TextAlign::Right, item.route.label(), pal.focus_ring, y as i32, (y + 56) as i32);
                y += 62;
            }
        }
        let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(44)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "A Accept / Toggle Receive · B Home · FN Help", pal.text_secondary, (h.saturating_sub(50)) as i32, h as i32);
    }

    fn render_youtube(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let signed_in = self.youtube.is_signed_in();
        let hdr = if signed_in { "YouTube · Signed in" } else { "YouTube" };
        let _ = self.tt.draw_text_single_line(&mut self.fb, 48, 52, (w - 96) as f32, hd.px * 0.9, hd.line_h, 600, TextAlign::Left, hdr, pal.text_primary, 0, 118);

        // 5-tab strip matching PHASE2.md
        let tab_w = (w.saturating_sub(96 + 40)) / 5;
        for (i, tab) in crate::youtube::YouTubeTab::ALL.iter().enumerate() {
            let active = *tab == self.youtube.tab;
            let rect = DirtyRect { x: 48 + (i as u32) * (tab_w + 10), y: 120, w: tab_w, h: 42 };
            self.fb.fill_rounded_rect(rect, RADIUS_MD, if active { pal.focus_ring } else { pal.bg_surface });
            let col = if active { pal.bg_canvas } else { pal.text_primary };
            let _ = self.tt.draw_text_single_line(&mut self.fb, rect.x as i32, (rect.y + 8) as i32, rect.w as f32, mt.px, mt.line_h, 600, TextAlign::Center, tab.label(), col, rect.y as i32, (rect.y + rect.h) as i32);
        }

        let mut y = 178u32;

        // Async loading banner (never blocks input — B cancels!)
        if let Some(busy) = self.youtube.busy_status.clone() {
            let banner = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 40 };
            self.fb.fill_rounded_rect(banner, RADIUS_MD, pal.bg_elevated);
            let txt = format!("{busy}   (B Cancel)");
            let _ = self.tt.draw_text_single_line(&mut self.fb, 64, (y + 9) as i32, (banner.w.saturating_sub(32)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &txt, pal.focus_ring, y as i32, (y + 40) as i32);
            y += 48;
        } else if self.youtube.player.snapshot.running {
            let sp = &self.youtube.player.snapshot;
            let banner = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 44 };
            self.fb.fill_rounded_rect(banner, RADIUS_MD, pal.bg_elevated);
            let txt = format!(
                "{}: {}  [{:02}:{:02}/{:02}:{:02}]  A Pause · B Stop · Y Actions",
                if sp.paused { "Paused" } else { "Playing" },
                self.youtube.player.title,
                (sp.time_pos_secs as u64) / 60, (sp.time_pos_secs as u64) % 60,
                (sp.duration_secs as u64) / 60, (sp.duration_secs as u64) % 60,
            );
            let _ = self.tt.draw_text_single_line(&mut self.fb, 64, (y + 11) as i32, (banner.w.saturating_sub(32)) as f32, mt.px * 0.92, mt.line_h, 600, TextAlign::Left, &txt, pal.focus_ring, y as i32, (y + 44) as i32);
            y += 52;
        }

        match self.youtube.tab {
            crate::youtube::YouTubeTab::Downloads => {
                if self.youtube.downloads.is_empty() {
                    let msg = "No offline videos in /data/study/Videos yet.\nSearch on the Search tab and press Y to Download Video or Audio.";
                    let _ = self.tt.draw_text_styled(&mut self.fb, 48, (y + 70) as i32, (w - 96) as f32, rw.px * 0.9, rw.line_h, 400, false, TextAlign::Center, msg, pal.text_secondary, y as i32, h as i32);
                } else {
                    let max_rows = 6usize;
                    let start = self.youtube.selected_idx.saturating_sub(max_rows - 1);
                    let vids: Vec<_> = self.youtube.downloads.iter().skip(start).take(max_rows).cloned().collect();
                    for (off, vid) in vids.iter().enumerate() {
                        let idx = start + off;
                        let focused = idx == self.youtube.selected_idx;
                        let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 66 };
                        self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                        self.fb.draw_icon(&mut self.icon_cache, "play", 68, (y + 21) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 108, (y + 18) as i32, (w - 280) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, &vid.title, pal.text_primary, y as i32, (y + 66) as i32);
                        let sz = crate::sys_tools::format_bytes(vid.size_bytes);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, (w - 180) as i32, (y + 20) as i32, 120.0, mt.px * 0.9, mt.line_h, 400, TextAlign::Right, &sz, pal.text_secondary, y as i32, (y + 66) as i32);
                        y += 72;
                    }
                }
            }
            crate::youtube::YouTubeTab::Search => {
                // Row 0 is ALWAYS "New Search..."
                let focused0 = self.youtube.selected_idx == 0;
                let r0 = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 52 };
                self.draw_focus_box(r0, RADIUS_MD, focused0, pal.bg_elevated, pal);
                let new_lbl = if self.youtube.search_query.is_empty() {
                    "New Search... (press A to type query)".to_string()
                } else {
                    format!("New Search... (last: '{}')", self.youtube.search_query)
                };
                let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 13) as i32, (r0.w.saturating_sub(36)) as f32, rw.px * 0.88, rw.line_h, 600, TextAlign::Left, &new_lbl, pal.focus_ring, y as i32, (y + 52) as i32);
                y += 60;

                if !self.youtube.search_results.is_empty() {
                    let max_rows = 5usize;
                    let list_idx = self.youtube.selected_idx.saturating_sub(1);
                    let start = list_idx.saturating_sub(max_rows - 1);
                    let res: Vec<_> = self.youtube.search_results.iter().skip(start).take(max_rows).cloned().collect();
                    for (off, item) in res.iter().enumerate() {
                        let row_idx = 1 + start + off;
                        let focused = row_idx == self.youtube.selected_idx;
                        let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 64 };
                        self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 10) as i32, (rect.w.saturating_sub(40)) as f32, rw.px * 0.85, rw.line_h, 500, TextAlign::Left, &item.title, pal.text_primary, y as i32, (y + 38) as i32);
                        let sub = format!("{} · {:02}:{:02}", item.channel, item.duration_secs / 60, item.duration_secs % 60);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 36) as i32, (rect.w.saturating_sub(40)) as f32, mt.px * 0.9, mt.line_h, 400, TextAlign::Left, &sub, pal.text_secondary, (y + 32) as i32, (y + 62) as i32);
                        y += 70;
                    }
                } else if !self.youtube.search_history.is_empty() {
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 48, y as i32, (w - 96) as f32, mt.px, mt.line_h, 600, TextAlign::Left, "Offline Search History (A Search / Filter Downloads · Y Clear)", pal.text_secondary, y as i32, (y + 28) as i32);
                    y += 32;
                    let max_rows = 5usize;
                    let list_idx = self.youtube.selected_idx.saturating_sub(1);
                    let start = list_idx.saturating_sub(max_rows - 1);
                    let hist: Vec<_> = self.youtube.search_history.iter().skip(start).take(max_rows).cloned().collect();
                    for (off, q) in hist.iter().enumerate() {
                        let row_idx = 1 + start + off;
                        let focused = row_idx == self.youtube.selected_idx;
                        let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 52 };
                        self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 13) as i32, (rect.w.saturating_sub(40)) as f32, rw.px * 0.88, rw.line_h, 500, TextAlign::Left, q, pal.text_primary, y as i32, (y + 52) as i32);
                        y += 58;
                    }
                } else {
                    let msg = "No search history yet.\nSelect New Search... above and press A to search YouTube.";
                    let _ = self.tt.draw_text_styled(&mut self.fb, 48, (y + 40) as i32, (w - 96) as f32, rw.px * 0.9, rw.line_h, 400, false, TextAlign::Center, msg, pal.text_secondary, y as i32, h as i32);
                }
            }
            crate::youtube::YouTubeTab::Home | crate::youtube::YouTubeTab::Subscriptions => {
                let items = if self.youtube.tab == crate::youtube::YouTubeTab::Home {
                    &self.youtube.home_results
                } else {
                    &self.youtube.subs_results
                };
                if items.is_empty() {
                    let msg = if signed_in {
                        format!(
                            "YouTube {} (Signed in)\nPress A to load your personal {} feed over Wi-Fi.",
                            self.youtube.tab.label(),
                            self.youtube.tab.label()
                        )
                    } else {
                        format!(
                            "YouTube {} · Signed out\nGo to Account tab to import cookies.txt for personal Home & Subs.\nSearch & Downloads work without signing in. (mpv: {} · yt-dlp: {})",
                            self.youtube.tab.label(),
                            if crate::mpv_ipc::MpvController::is_available() { "ready" } else { "missing" },
                            if crate::youtube::YouTubeState::ytdlp_available() { "ready" } else { "missing" }
                        )
                    };
                    let _ = self.tt.draw_text_styled(&mut self.fb, 48, (y + 50) as i32, (w - 96) as f32, rw.px * 0.88, rw.line_h, 400, false, TextAlign::Center, &msg, pal.text_secondary, y as i32, h as i32);
                } else {
                    let max_rows = 6usize;
                    let start = self.youtube.selected_idx.saturating_sub(max_rows - 1);
                    let slice: Vec<_> = items.iter().skip(start).take(max_rows).cloned().collect();
                    for (off, item) in slice.iter().enumerate() {
                        let idx = start + off;
                        let focused = idx == self.youtube.selected_idx;
                        let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 64 };
                        self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 10) as i32, (rect.w.saturating_sub(40)) as f32, rw.px * 0.85, rw.line_h, 500, TextAlign::Left, &item.title, pal.text_primary, y as i32, (y + 38) as i32);
                        let sub = format!("{} · {:02}:{:02}", item.channel, item.duration_secs / 60, item.duration_secs % 60);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 36) as i32, (rect.w.saturating_sub(40)) as f32, mt.px * 0.9, mt.line_h, 400, TextAlign::Left, &sub, pal.text_secondary, (y + 32) as i32, (y + 62) as i32);
                        y += 70;
                    }
                }
            }
            crate::youtube::YouTubeTab::Account => {
                let status_txt = if signed_in {
                    "Status: Signed in (private /data/secrets/youtube/cookies.txt · 0600)".to_string()
                } else {
                    "Status: Signed out · Import browser cookies.txt over Wi-Fi to sign in".to_string()
                };
                let _ = self.tt.draw_text_single_line(&mut self.fb, 48, y as i32, (w - 96) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &status_txt, if signed_in { pal.focus_ring } else { pal.text_secondary }, y as i32, (y + 30) as i32);
                y += 38;

                let recv_lbl = if let Some(sess) = &self.inbox_ui.receive_session {
                    format!("Stop Cookie Wi-Fi Receive  (Code {} · {})", sess.pairing_code, sess.bind_addr)
                } else {
                    "Start Wi-Fi Cookie Receive (Port 8787 · 2-min private upload)".to_string()
                };
                let row1_lbl = if signed_in {
                    "Load Signed-In Home Feed Now".to_string()
                } else {
                    "Import Staged cookies.txt from Inbox".to_string()
                };
                let mut rows = vec![recv_lbl, row1_lbl];
                if signed_in {
                    rows.push("Sign Out (Delete Local Private Cookies)".to_string());
                }
                for (i, lbl) in rows.iter().enumerate() {
                    let focused = i == self.youtube.selected_idx;
                    let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: 56 };
                    self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                    let col = if i == 2 { pal.anki_learn } else { pal.text_primary };
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 66, (y + 15) as i32, (rect.w.saturating_sub(36)) as f32, rw.px * 0.88, rw.line_h, 500, TextAlign::Left, lbl, col, y as i32, (y + 56) as i32);
                    y += 64;
                }

                let guide = if let Some(sess) = &self.inbox_ui.receive_session {
                    format!(
                        "From your computer terminal:\ncurl -X POST -H X-Gnosis-Pairing: {} -H X-Gnosis-Filename: cookies.txt \\\n  --data-binary @cookies.txt http://{}/upload\n(Auto-imports privately as 0600 and stops receiver automatically)",
                        sess.pairing_code, sess.bind_addr
                    )
                } else {
                    "How to sign in without a browser on the handheld:\n1. On a computer, sign in to YouTube in a Private/Incognito tab.\n2. Export cookies.txt (Netscape format), then close that tab (do NOT sign out).\n3. Press A above to start Wi-Fi Receive and upload cookies.txt privately.".to_string()
                };
                let _ = self.tt.draw_text_styled(&mut self.fb, 48, (y + 12) as i32, (w - 96) as f32, mt.px * 0.92, mt.line_h, 400, false, TextAlign::Left, &guide, pal.text_secondary, (y + 10) as i32, (h - 54) as i32);
            }
        }

        let hint = "A Open/Play · B Back/Stop · Y Actions · L1/R1 Tabs · D-Pad Navigate";
        let _ = self.tt.draw_text_single_line(&mut self.fb, 48, (h.saturating_sub(42)) as i32, (w.saturating_sub(96)) as f32, mt.px, mt.line_h, 400, TextAlign::Center, hint, pal.text_secondary, (h.saturating_sub(46)) as i32, h as i32);
    }

    fn render_settings(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        self.draw_top_status_strip(pal);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let title = if self.settings_page == SettingsPage::Root {
            "Settings".to_string()
        } else {
            format!("< Settings  ·  {}", self.settings_page.title())
        };
        let _ = self.tt.draw_text_styled(&mut self.fb, 48, 52, (w - 96) as f32, hd.px * 0.9, hd.line_h, 600, false, TextAlign::Left, &title, pal.text_primary, 0, 118);

        if self.settings_page == SettingsPage::Root {
            // iOS-style 3 grouped rounded panels matching PHASE2.md
            let groups: &[&[(usize, &str, &str, String)]] = &[
                &[
                    (0, "display", "Appearance & Display", format!("{} · {}", self.theme_mode.label(), self.brightness_pct)),
                    (1, "wifi", "Wi-Fi & Network", self.wifi_state.lock().map(|g| g.label()).unwrap_or_else(|_| "Offline".into())),
                    (2, "volume", "Audio", format!("{}%", self.volume_pct)),
                ],
                &[
                    (3, "decks", "Anki & Study", format!("{} decks", self.decks.len())),
                    (4, "storage", "Storage", "Disks & usage >".into()),
                    (5, "battery", "Battery & Power", self.last_telemetry.battery_capacity_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "Health >".into())),
                ],
                &[
                    (6, "grid", "Apps & Modules", format!("{} enabled >", self.registry.home_tiles().len())),
                    (7, "settings", "System & Updates", if self.nerds_mode { "Nerds ON >".into() } else { "gnOSis >".into() }),
                ],
            ];
            let mut gy = 132u32;
            let row_h = 66u32;
            for grp in groups {
                let gh = (grp.len() as u32) * (row_h + 4) + 8;
                let gpanel = DirtyRect { x: 48, y: gy, w: w.saturating_sub(96), h: gh };
                self.fb.fill_rounded_rect(gpanel, RADIUS_LG, pal.bg_surface);
                self.fb.stroke_rounded_rect_inset(gpanel, RADIUS_LG, 1.0, pal.border_subtle);
                let mut ry = gy + 6;
                for (idx, ic, name, val) in *grp {
                    let focused = *idx == self.settings_idx;
                    let rect = DirtyRect { x: 54, y: ry, w: w.saturating_sub(108), h: row_h };
                    self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, 72, (ry + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + row_h) as i32;
                    let name_y = (ry + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
                    let val_y = (ry + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, 110, name_y, 380.0, rw.px * 0.92, rw.line_h, 400, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (w - 494) as i32, val_y, 420.0, mt.px, mt.line_h, 400, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
                    ry += row_h + 4;
                }
                gy += gh + 16;
            }
            return;
        }

        // Submenus
        let mut rows: Vec<(&str, String, String)> = Vec::new();
        match self.settings_page {
            SettingsPage::Display => {
                rows.push(("sun", "Theme".into(), self.theme_mode.label().into()));
                rows.push(("star", "Accent color".into(), self.accent_color.label().into()));
                rows.push(("type", "Text size".into(), self.text_scale.label().into()));
                rows.push(("display", "Brightness".into(), format!("{}%", self.brightness_pct)));
                rows.push(("motion", "Motion".into(), self.motion_policy.label().into()));
            }
            SettingsPage::Network => {
                let conn = match (crate::sys_tools::current_wifi_ssid(), crate::sys_tools::current_wifi_ipv4()) {
                    (Some(ssid), Some(ip)) => format!("{ssid} · {ip}"),
                    (Some(ssid), None) => format!("{ssid} (no IP)"),
                    (None, _) => "Not connected".into(),
                };
                let saved_n = crate::sys_tools::list_saved_wifi_ssids().len();
                let saved_lbl = if saved_n == 0 { "None".into() } else { format!("{saved_n} saved · A to forget") };
                rows.push(("wifi", "Wi-Fi radio".into(), if self.wifi_enabled { "On".into() } else { "Off".into() }));
                rows.push(("search", "Scan & join Wi-Fi".into(), conn));
                rows.push(("wifi_lock", "Saved Wi-Fi networks".into(), saved_lbl));
                rows.push(("usb", "USB-C Gadget".into(), "10.66.0.1 (ACM + RNDIS)".into()));
                rows.push(("tailscale", "Tailscale".into(), "On-demand".into()));
            }
            SettingsPage::WifiScan => {
                if self.wifi_networks.is_empty() {
                    rows.push(("wifi", "No networks found".into(), "Press B to go back".into()));
                } else {
                    for net in self.wifi_networks.iter().take(8) {
                        let ic = if net.secured { "wifi_lock" } else { "wifi" };
                        let right = if net.connected {
                            format!("Connected ({} dBm)", net.signal_dbm)
                        } else {
                            format!("{} dBm", net.signal_dbm)
                        };
                        rows.push((ic, net.ssid.clone(), right));
                    }
                }
            }
            SettingsPage::Audio => {
                rows.push(("volume", "Master volume (Left/Right)".into(), format!("{}%", self.volume_pct)));
                rows.push(("audio", "Audio output".into(), self.audio_output.label().into()));
            }
            SettingsPage::Study => {
                let sync_val = if self.sync_cfg.is_signed_in() {
                    if self.sync_cfg.last_sync_summary.is_empty() { "Ready >".into() } else { format!("{} >", self.sync_cfg.last_sync_summary) }
                } else {
                    "Sign in >".into()
                };
                let acct_val = if self.sync_cfg.is_signed_in() {
                    self.sync_cfg.username.clone()
                } else {
                    "Not signed in".into()
                };
                rows.push(("sync", "Sync now (collection & media)".into(), sync_val));
                rows.push(("sync", "Force one-way sync (Download / Upload)".into(), if self.sync_cfg.is_signed_in() { "Choose >".into() } else { "Sign in first".into() }));
                rows.push(("decks", "Sync account".into(), acct_val));
                rows.push(("wifi", "Sync server (Left/Right)".into(), self.sync_cfg.endpoint_label()));
                rows.push(("settings", "Deck options (FSRS, limits, timers)".into(), "Open >".into()));
                rows.push(("download", "Import .apkg from Inbox".into(), "/data/study/Inbox".into()));
                rows.push(("folder", "Export backup (.apkg + scheduling)".into(), "/data/study/Exports".into()));
                rows.push(("close", "Sign out & forget sync key".into(), if self.sync_cfg.is_signed_in() { "Clear >".into() } else { "Signed out".into() }));
            }
            SettingsPage::Storage => {
                let st = self.storage_cache.clone().unwrap_or_else(|| crate::sys_tools::StorageBreakdown::scan(&self.files.root_dir));
                // Visual disk bar at top
                let bar = DirtyRect { x: 48, y: 128, w: w.saturating_sub(96), h: 52 };
                self.fb.fill_rounded_rect(bar, RADIUS_MD, pal.bg_surface);
                let frac = if st.data_total > 0 { (st.data_used as f32 / st.data_total as f32).clamp(0.0, 1.0) } else { 0.0 };
                let track = DirtyRect { x: 64, y: 162, w: w.saturating_sub(128), h: 10 };
                self.fb.fill_rounded_rect(track, 5.0, pal.border_subtle);
                let fw = ((track.w as f32) * frac).round().max(6.0) as u32;
                self.fb.fill_rounded_rect(DirtyRect { x: track.x, y: track.y, w: fw.min(track.w), h: 10 }, 5.0, pal.accent_solid);
                let cap_s = format!(
                    "Study Data (/data): {} used / {} total ({} free)",
                    crate::sys_tools::format_bytes(st.data_used),
                    crate::sys_tools::format_bytes(st.data_total),
                    crate::sys_tools::format_bytes(st.data_avail)
                );
                let _ = self.tt.draw_text_styled(&mut self.fb, 64, 134, (w - 128) as f32, mt.px * 0.9, mt.line_h, 600, false, TextAlign::Left, &cap_s, pal.text_primary, 128, 162);

                let mut cy = 192u32;
                for (name, bytes) in &st.categories {
                    self.fb.draw_hline(48, cy + 44, w.saturating_sub(96), pal.border_subtle);
                    let _ = self.tt.draw_text_styled(&mut self.fb, 60, (cy + 8) as i32, 420.0, mt.px, mt.line_h, 400, false, TextAlign::Left, name, pal.text_primary, cy as i32, (cy + 44) as i32);
                    let _ = self.tt.draw_text_styled(&mut self.fb, (w - 300) as i32, (cy + 8) as i32, 240.0, mt.px, mt.line_h, 600, false, TextAlign::Right, &crate::sys_tools::format_bytes(*bytes), pal.text_secondary, cy as i32, (cy + 44) as i32);
                    cy += 48;
                }
                let root_s = format!("{} / {}", crate::sys_tools::format_bytes(st.root_used), crate::sys_tools::format_bytes(st.root_total));
                let _ = self.tt.draw_text_styled(&mut self.fb, 60, (cy + 8) as i32, 420.0, mt.px, mt.line_h, 400, false, TextAlign::Left, "System OS (/)", pal.text_secondary, cy as i32, (cy + 44) as i32);
                let _ = self.tt.draw_text_styled(&mut self.fb, (w - 300) as i32, (cy + 8) as i32, 240.0, mt.px, mt.line_h, 400, false, TextAlign::Right, &root_s, pal.text_secondary, cy as i32, (cy + 44) as i32);

                // Two action buttons at bottom
                let acts = [("Refresh storage", 0usize), ("Clear memory caches", 1usize)];
                let mut ay = 556u32;
                for (lbl, i) in acts {
                    let focused = i == self.settings_sub_idx;
                    let rect = DirtyRect { x: 48, y: ay, w: w.saturating_sub(96), h: 64 };
                    self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
                    let _ = self.tt.draw_text_styled(&mut self.fb, 72, (ay + 18) as i32, 500.0, rw.px * 0.9, rw.line_h, 500, false, TextAlign::Left, lbl, pal.text_primary, ay as i32, (ay + 64) as i32);
                    ay += 70;
                }
                return;
            }
            SettingsPage::Battery => {
                let t = &self.last_telemetry;
                let (avg_w, drain, vrange, est) = self.battery_history.summary();
                let pct_s = t.battery_capacity_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "--".into());
                let cur_w = t.battery_power_mw.map(|mw| format!("{:.2} W", mw as f64 / 1000.0)).unwrap_or_else(|| "-- W".into());
                let v_s = t.battery_voltage_uv.map(|uv| format!("{:.2} V", uv as f64 / 1_000_000.0)).unwrap_or_else(|| "-- V".into());
                let stats_rows = [
                    ("Live RK817 battery", format!("{pct_s}  ·  {v_s}  ·  {cur_w}")),
                    ("Average power draw", avg_w.map(|w| format!("{w:.2} W")).unwrap_or_else(|| "Collecting...".into())),
                    ("Drain rate & estimate", match (drain, est) {
                        (Some(d), Some(e)) => format!("{d:.1}%/hr  (~{e:.1} hrs left)"),
                        _ => "Collecting history...".into(),
                    }),
                    ("Voltage health range", vrange.map(|(lo, hi)| format!("{lo:.2} V – {hi:.2} V ({} samples)", self.battery_history.samples.len())).unwrap_or_else(|| "No samples yet".into())),
                ];
                let mut by = 132u32;
                for (k, v) in stats_rows {
                    self.fb.draw_hline(48, by + 56, w.saturating_sub(96), pal.border_subtle);
                    let _ = self.tt.draw_text_styled(&mut self.fb, 56, (by + 12) as i32, 340.0, rw.px * 0.88, rw.line_h, 400, false, TextAlign::Left, k, pal.text_secondary, by as i32, (by + 56) as i32);
                    let _ = self.tt.draw_text_styled(&mut self.fb, 400, (by + 14) as i32, (w - 456) as f32, mt.px, mt.line_h, 600, false, TextAlign::Right, &v, pal.text_primary, by as i32, (by + 56) as i32);
                    by += 60;
                }
                // Battery % history sparkline box
                let chart = DirtyRect { x: 48, y: 396, w: w.saturating_sub(96), h: 220 };
                self.fb.fill_rounded_rect(chart, RADIUS_MD, pal.bg_surface);
                self.fb.stroke_rounded_rect_inset(chart, RADIUS_MD, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, 68, 408, 400.0, mt.px * 0.9, mt.line_h, 600, false, TextAlign::Left, "Battery level over time (%)", pal.text_secondary, 400, 440);
                let n = self.battery_history.samples.len().min(48);
                if n > 0 {
                    let slice = &self.battery_history.samples[self.battery_history.samples.len() - n..];
                    let bar_w = ((chart.w.saturating_sub(48)) / (n as u32).max(1)).clamp(6, 24);
                    for (i, smp) in slice.iter().enumerate() {
                        let bh = (((smp.pct as f32) / 100.0) * 140.0).round().max(4.0) as u32;
                        let bx = chart.x + 24 + (i as u32) * bar_w;
                        let by_bar = chart.y + chart.h - 20 - bh;
                        self.fb.fill_rounded_rect(DirtyRect { x: bx, y: by_bar, w: bar_w.saturating_sub(2).max(3), h: bh }, 2.0, pal.accent_solid);
                    }
                }
                let rbtn = DirtyRect { x: 48, y: 636, w: w.saturating_sub(96), h: 64 };
                self.draw_focus_box(rbtn, RADIUS_MD, true, pal.bg_canvas, pal);
                let cyc_s = format!("Lifetime: {:.2} cycles · {:.1}h logged · {} boots (auto-recorded)", self.battery_history.lifetime.charge_cycles(), self.battery_history.lifetime.total_uptime_secs as f64 / 3600.0, self.battery_history.lifetime.boot_count);
                let _ = self.tt.draw_text_single_line(&mut self.fb, 64, (by + 18) as i32, (w - 128) as f32, mt.px * 0.92, mt.line_h, 500, TextAlign::Left, &cyc_s, pal.text_secondary, by as i32, (by + 64) as i32);
                return;
            }
            SettingsPage::Clock => {
                let tz = TIMEZONES.get(self.timezone_idx).copied().unwrap_or(TIMEZONES[0]);
                let (_, full_local) = format_local_clock(self.effective_wall_secs(), tz.2);
                rows.push(("clock", "Local time".into(), full_local));
                rows.push(("settings", "Timezone".into(), format!("{} ({})", tz.0, tz.1)));
                rows.push(("wifi", "Auto-detect timezone & sync".into(), "Wi-Fi".into()));
            }
            SettingsPage::System => {
                rows.push(("pulse", "Stats for Nerds".into(), if self.nerds_mode { "Enabled".into() } else { "Off".into() }));
                rows.push(("clock", "Clock recovery".into(), "Manual offline sync".into()));
                rows.push(("power", "Power & restart".into(), "Reboot / Off >".into()));
                if self.nerds_mode {
                    rows.push(("stats", "Diagnostics & Hardware Monitor".into(), "PSS / CPU / mW >".into()));
                }
                rows.push(("download", "Software updates".into(), Self::read_live_ota_slot_label()));
            }
            SettingsPage::Apps => {
                for id in crate::registry::AppId::ALL {
                    let st = if id.is_system_core() {
                        "Core (Always On)".to_string()
                    } else if self.registry.is_enabled(id) {
                        "Enabled".to_string()
                    } else {
                        "Disabled".to_string()
                    };
                    rows.push((id.icon(), id.label().to_string(), st));
                }
            }
            SettingsPage::Root => {}
        }

        let row_h = 68u32;
        let mut y = 132u32;
        for (i, (ic, name, val)) in rows.iter().enumerate() {
            let focused = i == self.settings_sub_idx;
            let rect = DirtyRect { x: 48, y, w: w.saturating_sub(96), h: row_h };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            self.fb.draw_icon(&mut self.icon_cache, ic, 68, (y + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
            let clip_y0 = y as i32;
            let clip_y1 = (y + row_h) as i32;
            let name_y = (y + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
            let val_y = (y + row_h.saturating_sub(mt.line_h.round() as u32) / 2) as i32;
            let val_w = 320.0f32;
            let lbl_w = (w.saturating_sub(96) as f32 - val_w - 84.0).max(220.0);
            let _ = self.tt.draw_text_single_line(&mut self.fb, 108, name_y, lbl_w, rw.px * 0.92, rw.line_h, 400, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
            let _ = self.tt.draw_text_single_line(&mut self.fb, (w - 48 - 20 - val_w as u32) as i32, val_y, val_w, mt.px, mt.line_h, 400, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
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



    fn render_simple_list_modal(&mut self, pal: &ThemePalette, title: &str, items: &[&str]) {
        let w = self.fb.width();
        let h = self.fb.height();
        let bw = 520u32.min(w.saturating_sub(32));
        let bh = (72 + (items.len() as u32) * 52).min(h.saturating_sub(32));
        let bx = (w.saturating_sub(bw)) / 2;
        let by = (h.saturating_sub(bh)) / 2;
        let rect = DirtyRect { x: bx, y: by, w: bw, h: bh };
        self.fb.fill_rounded_rect(rect, RADIUS_LG, pal.bg_elevated);
        self.fb.stroke_rounded_rect_inset(rect, RADIUS_LG, 2.0, pal.focus_ring);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let _ = self.tt.draw_text_single_line(&mut self.fb, (bx + 20) as i32, (by + 16) as i32, (bw.saturating_sub(40)) as f32, lb.px, lb.line_h, 600, TextAlign::Left, title, pal.text_primary, by as i32, (by + 56) as i32);
        let mut y = by + 58;
        for (i, label) in items.iter().enumerate() {
            let focused = i == self.overlay_idx;
            let r = DirtyRect { x: bx + 16, y, w: bw.saturating_sub(32), h: 46 };
            self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_surface, pal);
            let _ = self.tt.draw_text_single_line(&mut self.fb, (bx + 32) as i32, (y + 11) as i32, (bw.saturating_sub(64)) as f32, mt.px, mt.line_h, 500, TextAlign::Left, label, pal.text_primary, y as i32, (y + 46) as i32);
            y += 50;
        }
    }

    fn render_help_modal(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        let bw = 620u32.min(w.saturating_sub(32));
        let bh = 420u32.min(h.saturating_sub(32));
        let bx = (w.saturating_sub(bw)) / 2;
        let by = (h.saturating_sub(bh)) / 2;
        let box_rect = DirtyRect { x: bx, y: by, w: bw, h: bh };
        self.fb.fill_rounded_rect(box_rect, RADIUS_LG, pal.bg_elevated);
        self.fb.stroke_rounded_rect_inset(box_rect, RADIUS_LG, 2.0, pal.focus_ring);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let _ = self.tt.draw_text_styled(
            &mut self.fb, (bx + 24) as i32, (by + 20) as i32, (bw.saturating_sub(48)) as f32,
            lb.px, lb.line_h, 600, false, TextAlign::Left,
            "Controls Help (Current Layout)", pal.text_primary, 0, h as i32,
        );
        let lines = [
            "A (Right)  · Confirm / Open / Reveal",
            "B (Bottom) · Back / Cancel",
            "X (Top)    · Undo last reversible action",
            "Y (Left)   · Actions menu / Shift (OSK)",
            "SELECT     · Quick Controls",
            "START      · Quick Switcher",
            "FN         · Controls Help",
            "L1/L2/R2/R1· Again / Hard / Good / Easy (or Slides jump)",
            "R3         · Reset Zoom · Left Stick: Pan · Right Stick: Zoom",
        ];
        let mut y = by + 64;
        for line in lines {
            if y + 32 > by + bh.saturating_sub(36) { break; }
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, (bx + 24) as i32, y as i32, (bw.saturating_sub(48)) as f32,
                mt.px, mt.line_h, 400, TextAlign::Left, line, pal.text_secondary, y as i32, (y + 32) as i32,
            );
            y += 32;
        }
        let _ = self.tt.draw_text_single_line(
            &mut self.fb, (bx + 24) as i32, (by + bh - 34) as i32, (bw.saturating_sub(48)) as f32,
            mt.px, mt.line_h, 600, TextAlign::Center, "B or FN to close", pal.focus_ring,
            (by + bh - 38) as i32, (by + bh) as i32,
        );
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
                    ("bury", "Bury card"),
                    ("bury", "Bury note"),
                    ("pause", "Suspend card"),
                    ("pause", "Suspend note"),
                    ("audio", "Replay audio"),
                    ("hint", if self.hints_expanded { "Hide hint" } else { "Show hint" }),
                    ("zoom_in", "Expand / Zoom image"),
                    ("stats", "Card info (FSRS)"),
                    ("settings", "Deck options"),
                ];
                let max_vis = 7usize;
                let start = if self.overlay_idx >= max_vis { self.overlay_idx + 1 - max_vis } else { 0 };
                let mut ry = py + 96;
                for i in start..(start + max_vis).min(items.len()) {
                    let (ic, lbl) = items[i];
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 58 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (px + 42) as i32, (ry + 18) as i32, 22, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 78) as i32, (ry + 14) as i32, (pw - 120) as f32, rw.px * 0.92, rw.line_h, 400, TextAlign::Left, lbl, pal.text_primary, ry as i32, (ry + 58) as i32);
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
                    ("folder", "Files"),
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
                let left_ref = ["A (Red) - Select / Reveal", "B (Yellow) - Back", "X (Blue) - Undo / Invert", "Y (Green) - Actions"];
                let right_ref = ["L1 Again · L2 Hard · R2 Good · R1 Easy", "Sticks - Zoom & Pan (Click: Reset)", "SELECT - Quick Controls · START - Switcher", "POWER - Safe Restart / Power Off"];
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
                let _ = self.tt.draw_text_single_line(&mut self.fb, (mpx + 32) as i32, (mpy + 28) as i32, (mpw - 64) as f32, hd.px * 0.85, hd.line_h, 600, TextAlign::Left, "Power", pal.text_primary, mpy as i32, (mpy + 82) as i32);
                let opts = [
                    ("close", "Cancel"),
                    ("restart", "Restart"),
                    ("power", "Power off"),
                ];
                let row_h = 68u32;
                let mut ry = mpy + 104;
                for (i, (ic, lbl)) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: mpx + 24, y: ry, w: mpw - 48, h: row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let fg = if i == 2 { pal.status_error } else { pal.text_primary };
                    self.fb.draw_icon(&mut self.icon_cache, ic, (mpx + 42) as i32, (ry + (row_h - 24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { fg }));
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + row_h) as i32;
                    let lbl_y = (ry + row_h.saturating_sub(rw.line_h.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (mpx + 80) as i32, lbl_y, (mpw - 120) as f32, rw.px * 0.94, rw.line_h, 500, TextAlign::Left, lbl, fg, clip_y0, clip_y1);
                    ry += 74;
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
            Overlay::Osk => {
                if let Some(osk) = self.osk.clone() {
                    let panel = DirtyRect { x: 32, y: 76, w: w.saturating_sub(64), h: 616 };
                    self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                    self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                    let _ = self.tt.draw_text_styled(&mut self.fb, 56, 96, (w - 112) as f32, hd.px * 0.72, hd.line_h, 600, false, TextAlign::Left, &osk.title, pal.text_primary, 88, 140);
                    let field = DirtyRect { x: 56, y: 146, w: w.saturating_sub(112), h: 76 };
                    self.fb.fill_rounded_rect(field, RADIUS_MD, pal.bg_surface);
                    self.fb.stroke_rounded_rect_inset(field, RADIUS_MD, 1.5, pal.border_strong);
                    let disp = format!("{}|", osk.display_text());
                    let _ = self.tt.draw_text_styled(&mut self.fb, 74, 168, (field.w - 36) as f32, rw.px, rw.line_h, 500, false, TextAlign::Left, &disp, pal.text_primary, 146, 222);

                    let char_rows = osk.char_rows();
                    for (r, row_keys) in char_rows.iter().enumerate() {
                        let ky = 242 + (r as u32) * 76;
                        for (c, key) in row_keys.iter().enumerate() {
                            let kx = 56 + (c as u32) * 92;
                            let focused = osk.row == r && osk.col == c;
                            let kr = DirtyRect { x: kx, y: ky, w: 84, h: 66 };
                            self.draw_focus_box(kr, RADIUS_SM, focused, pal.bg_surface, pal);
                            let _ = self.tt.draw_text_styled(&mut self.fb, kx as i32, (ky + 16) as i32, 84.0, rw.px * 0.95, rw.line_h, 600, false, TextAlign::Center, key, pal.text_primary, ky as i32, (ky + 66) as i32);
                        }
                    }
                    let acts = osk.action_row_labels();
                    let ay = 242 + 4 * 76;
                    for (c, lbl) in acts.iter().enumerate() {
                        let kx = 56 + (c as u32) * 154;
                        let focused = osk.row == 4 && osk.col == c;
                        let kr = DirtyRect { x: kx, y: ay, w: 144, h: 66 };
                        self.draw_focus_box(kr, RADIUS_SM, focused, pal.bg_surface, pal);
                        let _ = self.tt.draw_text_styled(&mut self.fb, kx as i32, (ay + 18) as i32, 144.0, mt.px, mt.line_h, 600, false, TextAlign::Center, lbl, pal.text_primary, ay as i32, (ay + 66) as i32);
                    }
                }
            }
            Overlay::FileActions => {
                let mpw = 560u32.min(w.saturating_sub(48));
                let mph = 480u32;
                let mpx = (w - mpw) / 2;
                let mpy = (h.saturating_sub(mph)) / 2;
                let panel = DirtyRect { x: mpx, y: mpy, w: mpw, h: mph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 28) as i32, (mpy + 22) as i32, (mpw - 56) as f32, hd.px * 0.78, hd.line_h, 600, false, TextAlign::Left, "File actions", pal.text_primary, mpy as i32, (mpy + 72) as i32);
                let acts = [
                    ("copy", "Copy"),
                    ("cut", "Cut"),
                    ("paste", "Paste here"),
                    ("rename", "Rename"),
                    ("folder", "New folder"),
                    ("trash", "Delete"),
                ];
                let mut ry = mpy + 82;
                for (i, (ic, lbl)) in acts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: mpx + 20, y: ry, w: mpw - 40, h: 58 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let fg = if i == 5 { pal.status_error } else { pal.text_primary };
                    self.fb.draw_icon(&mut self.icon_cache, ic, (mpx + 38) as i32, (ry + 17) as i32, 24, Some(if focused { pal.focus_ring } else { fg }));
                    let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 76) as i32, (ry + 14) as i32, (mpw - 110) as f32, rw.px * 0.9, rw.line_h, 500, false, TextAlign::Left, lbl, fg, ry as i32, (ry + 58) as i32);
                    ry += 62;
                }
            }
            Overlay::DeleteConfirm => {
                let mpw = 600u32.min(w.saturating_sub(48));
                let mph = 280u32;
                let mpx = (w - mpw) / 2;
                let mpy = (h.saturating_sub(mph)) / 2;
                let panel = DirtyRect { x: mpx, y: mpy, w: mpw, h: mph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let fname = self.files.selected().map(|e| e.name.clone()).unwrap_or_else(|| "item".into());
                let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 28) as i32, (mpy + 24) as i32, (mpw - 56) as f32, hd.px * 0.78, hd.line_h, 600, false, TextAlign::Left, "Delete item?", pal.status_error, mpy as i32, (mpy + 72) as i32);
                let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 28) as i32, (mpy + 76) as i32, (mpw - 56) as f32, mt.px, mt.line_h, 400, false, TextAlign::Left, &fname, pal.text_secondary, (mpy + 72) as i32, (mpy + 116) as i32);
                let opts = [("close", "Cancel"), ("trash", "Delete permanently")];
                let mut ry = mpy + 126;
                for (i, (ic, lbl)) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: mpx + 24, y: ry, w: mpw - 48, h: 62 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let fg = if i == 1 { pal.status_error } else { pal.text_primary };
                    self.fb.draw_icon(&mut self.icon_cache, ic, (mpx + 42) as i32, (ry + 19) as i32, 24, Some(if focused { pal.focus_ring } else { fg }));
                    let _ = self.tt.draw_text_styled(&mut self.fb, (mpx + 80) as i32, (ry + 16) as i32, (mpw - 110) as f32, rw.px * 0.9, rw.line_h, 500, false, TextAlign::Left, lbl, fg, ry as i32, (ry + 62) as i32);
                    ry += 68;
                }
            }
            Overlay::CardInfo => {
                let ph = 480u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, TextAlign::Left, "Card info", pal.text_primary, py as i32, (py + 76) as i32);
                if let Some(info) = &self.card_info_cache {
                    let stab = info.fsrs_stability.map(|v| format!("{v:.1} d")).unwrap_or_else(|| "--".into());
                    let diff = info.fsrs_difficulty.map(|v| format!("{v:.2}")).unwrap_or_else(|| "--".into());
                    let rows = [
                        ("Deck", info.deck_name.clone()),
                        ("Note type", info.notetype_name.clone()),
                        ("State", info.queue_label.clone()),
                        ("Reviews / Lapses", format!("{} reps · {} lapses", info.reps, info.lapses)),
                        ("Interval", format!("{} days", info.interval_days)),
                        ("FSRS Stability / Difficulty", format!("{stab} · D={diff}")),
                    ];
                    let mut ry = py + 92;
                    for (k, v) in rows {
                        let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, ry as i32, 260.0, mt.px, mt.line_h, 400, TextAlign::Left, k, pal.text_secondary, ry as i32, (ry + 44) as i32);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 300) as i32, ry as i32, (pw - 332) as f32, mt.px, mt.line_h, 600, TextAlign::Right, &v, pal.text_primary, ry as i32, (ry + 44) as i32);
                        ry += 52;
                    }
                }
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + ph - 48) as i32, (pw - 64) as f32, mt.px, mt.line_h, 400, TextAlign::Center, "Press A or B to close", pal.text_secondary, (py + ph - 54) as i32, (py + ph) as i32);
            }
            Overlay::SyncConflict => {
                let ph = 340u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, TextAlign::Left, "Full sync required", pal.text_primary, py as i32, (py + 76) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 76) as i32, (pw - 64) as f32, mt.px, mt.line_h, 400, TextAlign::Left, "Collections diverged. Choose which copy to keep:", pal.text_secondary, (py + 72) as i32, (py + 110) as i32);
                let opts = ["Cancel (keep both unchanged)", "Download from Server (replace handheld)", "Upload to Server (replace server)"];
                let mut ry = py + 122;
                for (i, lbl) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 58 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 42) as i32, (ry + 14) as i32, (pw - 84) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, lbl, pal.text_primary, ry as i32, (ry + 58) as i32);
                    ry += 66;
                }
            }
            Overlay::SyncProgress => {
                let ph = 240u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let dots = match self.active_sync.as_ref().map(|j| j.spinner_idx % 4).unwrap_or(0) {
                    0 => "",
                    1 => ".",
                    2 => "..",
                    _ => "...",
                };
                let title = format!("Syncing{dots}");
                let status = self
                    .active_sync
                    .as_ref()
                    .and_then(|j| j.status.lock().ok().map(|s| s.clone()))
                    .unwrap_or_else(|| "Working...".into());
                let elapsed = self
                    .active_sync
                    .as_ref()
                    .map(|j| j.started.elapsed().as_secs())
                    .unwrap_or(0);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 28) as i32, (pw - 64) as f32, hd.px * 0.9, hd.line_h, 600, TextAlign::Left, &title, pal.text_primary, py as i32, (py + 82) as i32);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 96) as i32, (pw - 64) as f32, rw.px * 0.9, rw.line_h, 400, TextAlign::Left, &status, pal.text_secondary, (py + 90) as i32, (py + 140) as i32);
                let footer = format!("Elapsed: {elapsed}s · Press B to cancel media sync");
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + ph - 52) as i32, (pw - 64) as f32, mt.px, mt.line_h, 400, TextAlign::Left, &footer, pal.text_secondary, (py + ph - 58) as i32, (py + ph) as i32);
            }
            Overlay::ResetDeckConfirm => {
                let ph = 310u32;
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let dname = self
                    .pending_reset_deck
                    .as_ref()
                    .map(|(_, n)| n.as_str())
                    .unwrap_or("Deck");
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, TextAlign::Left, "Reset deck progress?", pal.text_primary, py as i32, (py + 76) as i32);
                let msg = format!("Reset '{dname}' & subdecks to New? Clears FSRS memory & reps.");
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 32) as i32, (py + 78) as i32, (pw - 64) as f32, mt.px, mt.line_h, 400, TextAlign::Left, &msg, pal.text_secondary, (py + 72) as i32, (py + 114) as i32);
                let opts = ["Cancel (keep progress)", "Reset progress to New"];
                let mut ry = py + 130;
                for (i, lbl) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: 58 };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let col = if i == 1 { pal.anki_learn } else { pal.text_primary };
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 42) as i32, (ry + 14) as i32, (pw - 84) as f32, rw.px * 0.9, rw.line_h, 500, TextAlign::Left, lbl, col, ry as i32, (ry + 58) as i32);
                    ry += 66;
                }
            }
            Overlay::Help => self.render_help_modal(pal),
            Overlay::DeckActions => {
                let items = ["Sync now", "Deck options", "Study this deck (including children)"];
                self.render_simple_list_modal(pal, "Deck Actions", &items);
            }
            Overlay::YouTubeActions => {
                let keep_lbl = if self.youtube.keep_screen_on_video { "Keep screen on: ON" } else { "Keep screen on: OFF" };
                let items = [
                    "Play Video (480p)",
                    "Play Audio Only",
                    "Continue in Background (Audio)",
                    "Download Video (480p)",
                    "Download Audio Only",
                    keep_lbl,
                    "Clear Search History",
                    "Stop Playback",
                ];
                self.render_simple_list_modal(pal, "YouTube Actions", &items);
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

    pub fn close(mut self) -> Result<(), String> {
        self.audio_player.stop();
        crate::sys_tools::set_audio_idle();
        let mono = self.clock.mono_secs();
        self.backend.close(mono)
    }
}

pub fn sample_all_threads_ctxt_switches() -> (usize, u64, u64) {
    let m = ultrax_telemetry::sample_proc_metrics();
    (m.threads as usize, m.voluntary_ctxt_switches, m.nonvoluntary_ctxt_switches)
}


/// Renders a single frame of the `gnOSis` boot splash with tinted logo, wordmark,
/// full title, `by oarasaiah` credit, and animated progress loader bar.
pub fn render_boot_splash_frame(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    icons: &mut IconCache,
    pal: &ThemePalette,
    progress: f32,
    status: &str,
) {
    let w = fb.width();
    let h = fb.height();
    fb.fill_rect(DirtyRect::full(w, h), pal.bg_canvas);

    let logo_sz = 200u32;
    fb.draw_brand_logo(icons, ((w - logo_sz) / 2) as i32, 150, logo_sz, pal.accent_solid);

    let hd = TypeMetrics::for_role(TypeRole::Heading, TextScale::Default);
    let mt = TypeMetrics::for_role(TypeRole::Meta, TextScale::Default);

    let _ = tt.draw_text_single_line(
        fb, 48, 372, (w - 96) as f32, hd.px * 1.15, hd.line_h * 1.15, 600, TextAlign::Center,
        "gnOSis", pal.text_primary, 360, 444,
    );
    let _ = tt.draw_text_single_line(
        fb, 48, 444, (w - 96) as f32, mt.px * 0.96, mt.line_h, 400, TextAlign::Center,
        "General Noetic Operating System for Independent Study", pal.text_secondary, 438, 484,
    );

    // Sleek animated progress loader bar
    let bar_w = 340u32;
    let bar_x = (w - bar_w) / 2;
    let bar_y = 516u32;
    fb.fill_rounded_rect(DirtyRect { x: bar_x, y: bar_y, w: bar_w, h: 6 }, 3.0, pal.border_subtle);
    let fill_w = ((bar_w as f32) * progress.clamp(0.05, 1.0)).round() as u32;
    fb.fill_rounded_rect(DirtyRect { x: bar_x, y: bar_y, w: fill_w.min(bar_w), h: 6 }, 3.0, pal.accent_solid);

    let _ = tt.draw_text_single_line(
        fb, 48, 536, (w - 96) as f32, mt.px * 0.85, mt.line_h, 400, TextAlign::Center,
        status, pal.text_muted, 530, 572,
    );
    let _ = tt.draw_text_single_line(
        fb, 48, (h - 68) as i32, (w - 96) as f32, mt.px * 0.9, mt.line_h, 400, TextAlign::Center,
        "by oarasaiah", pal.text_muted, (h - 74) as i32, h as i32,
    );
}

pub fn show_animated_boot_splash(
    col_dir: &Path,
    presenter: &mut ultrax_ui::fbdev::FbdevPresenter,
    progress: f32,
    status: &str,
) -> Result<(), String> {
    use ultrax_ui::fbdev::DisplayPresenter;
    let saved = PersistedSettings::load(&col_dir.join("settings.json"));
    let pal = ThemePalette::for_mode_and_accent(saved.to_theme_mode(), AccentColor::from_str(&saved.accent_color));
    let mut fb = Framebuffer::with_size(presenter.width(), presenter.height());
    let mut tt = TrueTypeRenderer::load_default();
    let mut icons = IconCache::new();
    render_boot_splash_frame(&mut fb, &mut tt, &mut icons, &pal, progress, status);
    presenter.present(&mut fb)
}

pub fn render_standalone_boot_splash(col_dir: &Path, fb_path: &Path) -> Result<(), String> {
    let mut presenter = ultrax_ui::fbdev::FbdevPresenter::open(fb_path)?;
    show_animated_boot_splash(col_dir, &mut presenter, 0.20, "Booting gnOSis...")
}

#[cfg(test)]
mod deck_tree_and_reset_ui_tests {
    use super::*;
    use ultrax_anki_adapter::{DeterministicClock, SystemStudyClock};

    #[test]
    fn parent_header_toggles_collapse_and_only_leaf_opens_review() {
        let dir = std::env::temp_dir().join(format!("gnosis_ui_deck_tree_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();
        let clock = Box::new(DeterministicClock::new(now, 1));
        let mut app = StudyApp::open_with_size(&dir, clock, 1024, 768).unwrap();
        let child_did = app.backend.seed_synthetic_deck("Quarter2::Genetics::Lecture1", 4).unwrap();
        app.backend.configure_deck_limits(child_did, 20, 200, true).unwrap();
        app.deck_rows = app.backend.deck_tree_rows_at(app.effective_wall_secs()).unwrap();
        app.activity = Activity::DeckSelect;

        let parent_idx = app.deck_rows.iter().position(|r| r.name == "Quarter2").expect("parent row");
        assert!(app.deck_rows[parent_idx].has_children);
        assert_eq!(app.deck_rows[parent_idx].new_count, 4);
        app.selected_deck_idx = parent_idx;

        // Ensure parent starts expanded, then collapse & re-expand with Confirm
        if app.deck_rows[parent_idx].collapsed {
            assert!(app.handle_action(AppAction::Confirm).ok);
            assert_eq!(app.activity, Activity::DeckSelect);
        }
        // Pressing Confirm on expanded parent collapses it without opening AnkiReview
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.activity, Activity::DeckSelect);
        assert!(app.deck_rows.iter().all(|r| r.deck_id != child_did));

        // Pressing Confirm again expands Quarter2
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.activity, Activity::DeckSelect);
        // Expand Genetics if collapsed
        if let Some(gen_idx) = app.deck_rows.iter().position(|r| r.name == "Genetics" && r.collapsed) {
            app.selected_deck_idx = gen_idx;
            assert!(app.handle_action(AppAction::Confirm).ok);
            assert_eq!(app.activity, Activity::DeckSelect);
        }
        let leaf_idx = app.deck_rows.iter().position(|r| r.deck_id == child_did).expect("leaf row");
        assert!(!app.deck_rows[leaf_idx].has_children);

        // Pressing Confirm on leaf deck opens AnkiReview
        app.selected_deck_idx = leaf_idx;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.activity, Activity::AnkiReview);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_deck_confirm_cancels_on_0_and_resets_on_1() {
        let dir = std::env::temp_dir().join(format!("gnosis_ui_reset_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();
        let clock = Box::new(DeterministicClock::new(now, 1));
        let mut app = StudyApp::open_with_size(&dir, clock, 1024, 768).unwrap();
        let did = app.backend.seed_synthetic_deck("ResetTestDeck", 3).unwrap();
        app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
        app.backend.select_deck(did).unwrap();
        let card = app.backend.peek_current_card().unwrap().unwrap();
        let clk = DeterministicClock::new(now + 1, 5);
        app.backend.grade_presented_card(&card, StudyGrade::Good, 1000, &clk).unwrap();

        // Open DeckOptions -> Presets -> row 4 -> Confirm -> Overlay::ResetDeckConfirm
        app.open_deck_options_for(did, Activity::DeckSelect).unwrap();
        if let Some(ui) = app.deck_options_ui.as_mut() {
            ui.switch_tab(crate::deck_options::DeckOptionsTab::Presets);
            ui.row_idx = 4;
        }
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::ResetDeckConfirm);
        assert_eq!(app.overlay_idx, 0);

        // Confirm option 0 cancels
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        let rows_before = app.backend.deck_tree_rows_at(now).unwrap();
        assert!(rows_before.iter().find(|r| r.deck_id == did).unwrap().new_count < 3);

        // Re-open and confirm option 1 resets all 3 cards to New
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.overlay_idx, 1);
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        let rows_after = app.backend.deck_tree_rows_at(now).unwrap();
        assert_eq!(rows_after.iter().find(|r| r.deck_id == did).unwrap().new_count, 3);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_nav_offline_history_back_and_private_cookie_inbox_route() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_app_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clock = Box::new(DeterministicClock::new(1_760_000_000, 100));
        let mut app = StudyApp::open(&dir, clock).unwrap();
        // Use disposable cookies path so we never touch /data/secrets during tests
        let priv_cookie = dir.join("private_secrets/youtube/cookies.txt");
        app.youtube.cookies_path = priv_cookie.clone();
        app.youtube.record_search_history("cardiology");
        app.youtube.record_search_history("genetics");

        app.transition_activity(Activity::YouTube);
        assert_eq!(app.activity, Activity::YouTube);

        // Cycle all 5 tabs and render every tab cleanly (must never hang spawning yt-dlp)
        for _ in 0..5 {
            assert!(app.handle_action(AppAction::NavRight).ok);
        }

        // Go to Search tab and test NavDown / NavUp over Row 0 ("New Search...") + offline history
        app.youtube.tab = crate::youtube::YouTubeTab::Search;
        app.youtube.selected_idx = 0;
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.youtube.selected_idx, 1);
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.youtube.selected_idx, 2);
        assert!(app.handle_action(AppAction::NavUp).ok);
        assert_eq!(app.youtube.selected_idx, 1);

        // Populate search results, confirm Back steps back to offline history first (stays in YouTube)
        app.youtube.search_results.push(crate::youtube::YouTubeSearchResult {
            video_id: "jNQXAC9IVRw".into(),
            title: "Me at the zoo".into(),
            channel: "jawed".into(),
            duration_secs: 19,
            url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".into(),
        });
        assert!(app.handle_action(AppAction::Back).ok);
        assert_eq!(app.activity, Activity::YouTube);
        assert!(app.youtube.search_results.is_empty());

        // Stage synthetic cookies.txt via Inbox -> MUST route to YouTubeCookies private 0600, NOT Books!
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_TEST\n";
        let staged = crate::inbox::stage_into_inbox(&dir, "cookies.txt", "127.0.0.1", synthetic, 64 * 1024).unwrap();
        assert_eq!(staged.route, crate::inbox::InboxRoute::YouTubeCookies);
        app.transition_activity(Activity::Inbox);
        app.inbox_ui.refresh();
        app.inbox_ui.selected_idx = 1;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.youtube.is_signed_in());
        assert!(priv_cookie.exists());
        assert!(!dir.join("Books/cookies.txt").exists());

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
