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
    SavedWifi,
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
            SettingsPage::SavedWifi => "Saved Wi-Fi Networks",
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

pub const DISPLAY_TIMEOUT_OPTIONS_MINS: &[u16] = &[1, 2, 5, 10, 15, 30, 0];

pub fn normalize_display_timeout_mins(mins: u16) -> u16 {
    if DISPLAY_TIMEOUT_OPTIONS_MINS.contains(&mins) {
        mins
    } else {
        5
    }
}

pub fn display_timeout_label(mins: u16) -> String {
    match normalize_display_timeout_mins(mins) {
        0 => "Never".to_string(),
        m => format!("{m} min"),
    }
}

fn step_display_timeout_mins(cur: u16, delta: isize) -> u16 {
    let norm = normalize_display_timeout_mins(cur);
    let idx = DISPLAY_TIMEOUT_OPTIONS_MINS
        .iter()
        .position(|&m| m == norm)
        .unwrap_or(2);
    let len = DISPLAY_TIMEOUT_OPTIONS_MINS.len() as isize;
    let next = (idx as isize + delta).rem_euclid(len) as usize;
    DISPLAY_TIMEOUT_OPTIONS_MINS[next]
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
    media_keep_screen_on_video: Option<bool>,
    youtube_keep_screen_on_video: Option<bool>,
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
            media_keep_screen_on_video: None,
            youtube_keep_screen_on_video: None,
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
    PlayerActions,
    ClockRecovery,
    PowerConfirm,
    Osk,
    FileActions,
    DeleteConfirm,
    CardInfo,
    SyncConflict,
    SyncProgress,
    ResetDeckConfirm,
    ForgetWifiConfirm,
    YouTubeAccountConfirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeAccountConfirm {
    Replace(crate::inbox::StagedFileFingerprint),
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiForgetTarget {
    Single(String),
    All(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GradeEligibilityToken {
    pub card_id: CardId,
    pub col_gen: u64,
    pub frame_gen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickControlKind {
    Brightness,
    Volume,
    AudioOutput,
    Theme,
    Network,
    Home,
    Power,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickControlRow {
    pub kind: QuickControlKind,
    pub icon: &'static str,
    pub label: &'static str,
    pub slider_pct: Option<u8>,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardActionKind {
    Undo,
    Flag,
    BuryCard,
    BuryNote,
    SuspendCard,
    SuspendNote,
    ReplayAudio,
    ToggleHints,
    ToggleZoom,
    CardInfo,
    DeckOptions,
    LinkedSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardActionRow {
    pub kind: CardActionKind,
    pub icon: &'static str,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckActionKind {
    SyncNow,
    DeckOptions,
    StudyWithChildren,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeckActionRow {
    pub kind: DeckActionKind,
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerActionKind {
    Speed,
    KeepScreenOn,
    JumpBack1,
    JumpForward1,
    JumpBack10,
    JumpForward10,
    JumpBack60,
    JumpForward60,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerActionRow {
    pub kind: PlayerActionKind,
    pub label: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePlayerOwner {
    Media,
    YouTube,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudySettingKind {
    SyncNow,
    ForceOneWaySync,
    SyncAccount,
    SyncServer,
    DeckOptions,
    ImportInboxApkg,
    ExportBackup,
    SignOutSync,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudySettingRow {
    pub kind: StudySettingKind,
    pub icon: &'static str,
    pub label: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplaySettingKind {
    Theme,
    AccentColor,
    TextScale,
    Brightness,
    Motion,
    DisplayTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySettingRow {
    pub kind: DisplaySettingKind,
    pub icon: &'static str,
    pub label: &'static str,
    pub value: String,
}

fn activity_icon(act: Activity) -> &'static str {
    match act {
        Activity::Home => "home",
        Activity::AnkiReview => "card",
        Activity::DeckSelect => "decks",
        Activity::DeckOptions => "settings",
        Activity::Slides => "file",
        Activity::Media => "audio",
        Activity::Notebooks => "book",
        Activity::Reader => "bookmark",
        Activity::Inbox => "download",
        Activity::Files => "folder",
        Activity::YouTube => "play",
        Activity::Stats => "stats",
        Activity::PowerHud => "pulse",
        Activity::Settings => "settings",
    }
}

/// Normalizes Anki's internal U+001F deck hierarchy separator to user-facing `::`.
pub fn normalize_deck_name_display(raw: &str) -> String {
    raw.replace('\u{001f}', "::")
}

/// Returns the leaf display name of a deck path after normalizing U+001F separators.
pub fn deck_leaf_display(raw: &str) -> String {
    let norm = normalize_deck_name_display(raw);
    norm.rsplit("::").next().unwrap_or(&norm).to_string()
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
    pub grade_armed_token: Option<GradeEligibilityToken>,
    rendered_answer_token: Option<(CardId, u64)>,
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
    pub power_sys_root: Option<PathBuf>,
    pub full_frame_renders: u64,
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
    pub saved_wifi_ssids: Vec<String>,
    pub pending_forget_wifi: Option<WifiForgetTarget>,
    pub wifi_conf_paths: Option<(PathBuf, PathBuf)>,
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
    pub pending_youtube_account_confirm: Option<YouTubeAccountConfirm>,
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
    pub toast_until: Option<Instant>,
    osk_render_cache: Option<OskRenderCache>,
    osk_nav_only_pending: bool,
    last_rendered_top_status: Option<TopStatusSnapshot>,
    pub osk_partial_renders: u64,
    pub last_action_us: u64,
    pub latencies_us: Vec<u64>,
    pub review_start: Instant,
    pub last_telemetry: SystemTelemetrySnapshot,
    pub fb: Framebuffer,
    pub tt: TrueTypeRenderer,
}

pub const TOAST_DURATION: Duration = Duration::from_millis(2600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopStatusWifiIcon {
    Off,
    Online,
    Local,
    Connecting,
    Attention,
}

impl TopStatusWifiIcon {
    fn from_state(state: &crate::sys_tools::WifiConnectionState) -> Self {
        match state {
            crate::sys_tools::WifiConnectionState::Off => Self::Off,
            crate::sys_tools::WifiConnectionState::Online => Self::Online,
            crate::sys_tools::WifiConnectionState::LocalOnly
            | crate::sys_tools::WifiConnectionState::AddressAcquired => Self::Local,
            crate::sys_tools::WifiConnectionState::Scanning
            | crate::sys_tools::WifiConnectionState::Joining { .. } => Self::Connecting,
            crate::sys_tools::WifiConnectionState::SignInRequired { .. }
            | crate::sys_tools::WifiConnectionState::Failed(_) => Self::Attention,
        }
    }

    fn icon_and_tint(self, pal: &ThemePalette) -> (&'static str, [u8; 4]) {
        match self {
            Self::Off => ("plane", pal.text_muted),
            Self::Online => ("wifi", pal.status_ok),
            Self::Local => ("wifi", pal.status_warn),
            Self::Connecting => ("signal_1", pal.text_secondary),
            Self::Attention => ("wifi_lock", pal.anki_learn),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TopStatusSnapshot {
    local_minute: i64,
    battery_pct: Option<i32>,
    wifi_icon: TopStatusWifiIcon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OskRenderCache {
    width: u32,
    height: u32,
    theme_mode: ThemeMode,
    accent_color: AccentColor,
    text_scale: TextScale,
    row: usize,
    col: usize,
    shift: bool,
    symbols: bool,
    secret: bool,
    masked: bool,
    buffer_len: usize,
    title: String,
    toast_active: bool,
    volume_hud_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastAvoidRect {
    pub rect: DirtyRect,
    pub weight: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToastLayout {
    pub rect: DirtyRect,
    pub lines: Vec<String>,
    pub font_px: f32,
    pub line_h: f32,
    pub pad_x: u32,
    pub pad_y: u32,
}

/// Returns remaining milliseconds until a toast expires (`>= 1` so poll wakes promptly),
/// or `None` when no expiry deadline is armed.
pub fn toast_remaining_ms(toast_until: Option<Instant>, now: Instant) -> Option<i32> {
    let until = toast_until?;
    let rem = until.saturating_duration_since(now).as_millis();
    Some((rem.min(i32::MAX as u128) as i32).max(1))
}

/// High-contrast inverted toast surface colors `(bg, fg, border)` guaranteeing strong
/// legibility across Light, PureLight, Dark, and TrueBlack themes.
pub fn toast_colors(pal: &ThemePalette) -> ([u8; 4], [u8; 4], [u8; 4]) {
    match pal.mode {
        ThemeMode::Light | ThemeMode::PureLight => (
            [0x1A, 0x22, 0x1F, 0xFF],
            [0xF8, 0xF6, 0xEF, 0xFF],
            pal.focus_ring,
        ),
        ThemeMode::Dark | ThemeMode::TrueBlack => (
            [0xF2, 0xEE, 0xE3, 0xFF],
            [0x1A, 0x22, 0x1F, 0xFF],
            pal.focus_ring,
        ),
    }
}

pub fn rect_intersection_area(a: DirtyRect, b: DirtyRect) -> u64 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    if x1 > x0 && y1 > y0 {
        ((x1 - x0) as u64) * ((y1 - y0) as u64)
    } else {
        0
    }
}

fn truncate_toast_line_ellipsis(
    text: &str,
    max_w: f32,
    measure: &mut impl FnMut(&str) -> f32,
) -> String {
    if measure(text) <= max_w {
        return text.to_string();
    }
    let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let mut lo = 0usize;
    let mut hi = offsets.len() - 1;
    let mut cand = String::new();
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        cand.clear();
        cand.push_str(text[..offsets[mid]].trim_end());
        cand.push('…');
        if measure(&cand) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out = text[..offsets[lo]].trim_end().to_string();
    out.push('…');
    out
}

fn split_toast_word_prefix<'a>(
    word: &'a str,
    max_w: f32,
    measure: &mut impl FnMut(&str) -> f32,
) -> (&'a str, &'a str) {
    let mut offsets: Vec<usize> = word.char_indices().map(|(i, _)| i).collect();
    offsets.push(word.len());
    if offsets.len() <= 2 {
        return (word, "");
    }
    let mut lo = 1usize;
    let mut hi = offsets.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        if measure(&word[..offsets[mid]]) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let cut = offsets[lo];
    (&word[..cut], &word[cut..])
}

/// Wraps a toast message into at most `max_lines` bounded lines, each fitting within
/// `max_text_w`, ellipsizing the final line if overflow remains.
pub fn wrap_toast_lines(
    msg: &str,
    max_text_w: f32,
    max_lines: usize,
    mut measure: impl FnMut(&str) -> f32,
) -> Vec<String> {
    let words: Vec<&str> = msg.split_whitespace().collect();
    if words.is_empty() || max_lines == 0 || max_text_w <= 8.0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::with_capacity(max_lines);
    let mut cur = String::new();
    let mut wi = 0usize;
    let mut pending: Option<&str> = None;

    while wi < words.len() || pending.is_some() {
        let is_last = lines.len() + 1 >= max_lines;
        if is_last {
            let mut rest = cur;
            if let Some(p) = pending.take() {
                if !rest.is_empty() {
                    rest.push(' ');
                }
                rest.push_str(p);
            }
            while wi < words.len() {
                if !rest.is_empty() {
                    rest.push(' ');
                }
                rest.push_str(words[wi]);
                wi += 1;
            }
            lines.push(truncate_toast_line_ellipsis(&rest, max_text_w, &mut measure));
            return lines;
        }

        let token = if let Some(p) = pending.take() {
            p
        } else {
            let w = words[wi];
            wi += 1;
            w
        };

        if cur.is_empty() {
            if measure(token) <= max_text_w {
                cur.push_str(token);
            } else {
                let (head, tail) = split_toast_word_prefix(token, max_text_w, &mut measure);
                lines.push(head.to_string());
                if !tail.is_empty() {
                    pending = Some(tail);
                }
            }
        } else {
            let mut cand = String::with_capacity(cur.len() + 1 + token.len());
            cand.push_str(&cur);
            cand.push(' ');
            cand.push_str(token);
            if measure(&cand) <= max_text_w {
                cur = cand;
            } else {
                lines.push(std::mem::take(&mut cur));
                pending = Some(token);
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Computes a responsive, bounded, non-obscuring toast layout strictly inside `w x h`.
pub fn compute_toast_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    msg: &str,
    avoid: &[ToastAvoidRect],
    max_h_cap: Option<u32>,
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> Option<ToastLayout> {
    let meta = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let pad_x = if w < 360 { 10u32 } else { 16u32 };
    let mut pad_y = if h < 280 { 4u32 } else if h < 420 { 6u32 } else { 8u32 };
    let margin_x = if w < 360 { 6u32 } else { 16u32 };
    let margin_y = if h < 280 { 2u32 } else if h < 420 { 6u32 } else { 10u32 };

    let mut font_px = if w < 360 || h < 280 {
        (meta.px * 0.62).clamp(11.0, 14.0)
    } else if w < 640 || h < 420 {
        (meta.px * 0.76).clamp(12.0, 17.0)
    } else {
        (meta.px * 0.88).clamp(14.0, 21.0)
    };

    let avail_h = h.saturating_sub(margin_y * 2).max(16);
    let cap_h = max_h_cap.map(|c| c.min(avail_h)).unwrap_or(avail_h).max(16);
    if pad_y * 2 + 12 > cap_h {
        pad_y = cap_h.saturating_sub(12) / 2;
    }
    let max_single_lh = cap_h.saturating_sub(pad_y * 2).max(12) as f32;
    font_px = font_px.min((max_single_lh / 1.22).max(9.5));
    let line_h = (font_px * 1.22).ceil().min(max_single_lh);

    let default_max_lines: usize = if h < 280 { 1 } else { 2 };
    let cap_lines = (cap_h.saturating_sub(pad_y * 2) / (line_h as u32).max(1)).max(1) as usize;
    let max_lines = default_max_lines.min(cap_lines).max(1);

    let max_box_w = w.saturating_sub(margin_x * 2).min(760).max(w.min(120));
    let max_text_w = max_box_w.saturating_sub(pad_x * 2 + 2).max(32) as f32;

    let lines = wrap_toast_lines(msg, max_text_w, max_lines, |s| measure(font_px, 600, s));
    if lines.is_empty() {
        return None;
    }
    let widest = lines
        .iter()
        .map(|l| measure(font_px, 600, l))
        .fold(0.0f32, f32::max);
    let box_w = (widest.ceil() as u32 + 2 + pad_x * 2).clamp(112u32.min(max_box_w), max_box_w);
    let text_h = (lines.len() as u32) * (line_h as u32);
    let box_h = (text_h + pad_y * 2).min(cap_h).min(avail_h);

    let top_y = margin_y.min(h.saturating_sub(box_h));
    let bot_y = h.saturating_sub(box_h + margin_y);
    let cx = w.saturating_sub(box_w) / 2;
    let lx = margin_x.min(w.saturating_sub(box_w));
    let rx = w.saturating_sub(box_w + margin_x);

    let candidates = [
        DirtyRect { x: cx, y: top_y, w: box_w, h: box_h },
        DirtyRect { x: cx, y: bot_y, w: box_w, h: box_h },
        DirtyRect { x: rx, y: top_y, w: box_w, h: box_h },
        DirtyRect { x: lx, y: top_y, w: box_w, h: box_h },
        DirtyRect { x: rx, y: bot_y, w: box_w, h: box_h },
        DirtyRect { x: lx, y: bot_y, w: box_w, h: box_h },
    ];

    let mut best = candidates[0];
    let mut best_cost = u64::MAX;
    for cand in candidates {
        let cost: u64 = avoid
            .iter()
            .map(|a| rect_intersection_area(cand, a.rect).saturating_mul(a.weight))
            .sum();
        if cost < best_cost {
            best_cost = cost;
            best = cand;
            if best_cost == 0 {
                break;
            }
        }
    }

    Some(ToastLayout {
        rect: best,
        lines,
        font_px,
        line_h,
        pad_x,
        pad_y,
    })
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
        let init_display_timeout_mins = normalize_display_timeout_mins(saved.display_timeout_mins);
        let init_media_keep_screen_on = saved
            .media_keep_screen_on_video
            .unwrap_or(saved.keep_screen_on_video);
        let init_youtube_keep_screen_on = saved
            .youtube_keep_screen_on_video
            .unwrap_or(saved.keep_screen_on_video);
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
            Some(c) => format!("Loaded deck '{}' — Card #{}", normalize_deck_name_display(&c.deck_name), c.card_id.0),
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
            grade_armed_token: None,
            rendered_answer_token: None,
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
            display_timeout_mins: init_display_timeout_mins,
            keep_screen_on_video: init_media_keep_screen_on || init_youtube_keep_screen_on,
            power_sys_root: None,
            full_frame_renders: 0,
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
            saved_wifi_ssids: Vec::new(),
            pending_forget_wifi: None,
            wifi_conf_paths: None,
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
            pending_youtube_account_confirm: None,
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
            toast_until: None,
            osk_render_cache: None,
            osk_nav_only_pending: false,
            last_rendered_top_status: None,
            osk_partial_renders: 0,
            last_action_us: 0,
            latencies_us: Vec::new(),
            review_start: Instant::now(),
            last_telemetry: sample_system_telemetry(),
            fb: Framebuffer::with_size(width, height),
            tt: TrueTypeRenderer::load_default(),
        };
        app.media_lib.keep_screen_on_video = init_media_keep_screen_on;
        app.media_lib.player.keep_screen_on = init_media_keep_screen_on;
        app.youtube.keep_screen_on_video = init_youtube_keep_screen_on;
        app.youtube.player.keep_screen_on = init_youtube_keep_screen_on;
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

    fn power_control(&self) -> ultrax_platform::power::SysfsPowerControl {
        match &self.power_sys_root {
            Some(root) => ultrax_platform::power::SysfsPowerControl::with_sys_root(root.clone()),
            None => ultrax_platform::power::SysfsPowerControl::system_default(),
        }
    }

    pub fn save_settings(&mut self) {
        let norm_timeout = normalize_display_timeout_mins(self.display_timeout_mins);
        self.display_timeout_mins = norm_timeout;
        self.keep_screen_on_video =
            self.media_lib.keep_screen_on_video || self.youtube.keep_screen_on_video;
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
            display_timeout_mins: norm_timeout,
            keep_screen_on_video: self.keep_screen_on_video,
            media_keep_screen_on_video: Some(self.media_lib.keep_screen_on_video),
            youtube_keep_screen_on_video: Some(self.youtube.keep_screen_on_video),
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
            self.disarm_grading();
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
            self.disarm_grading();
            self.rebuild_cached_doc();
        }
        self.activity = next;
        match next {
            Activity::PowerHud => self.last_telemetry = sample_system_telemetry(),
            Activity::Stats => self.cached_stats = self.backend.student_stats(self.effective_wall_secs()),
            Activity::DeckSelect => {
                self.deck_rows = self.backend.deck_tree_rows_at(self.effective_wall_secs()).unwrap_or_default();
                let n = self.deck_rows.len().max(self.decks.len());
                if n == 0 {
                    self.selected_deck_idx = 0;
                } else {
                    self.selected_deck_idx = self.selected_deck_idx.min(n - 1);
                }
            }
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
        self.disarm_grading();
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

    /// Shared Quick Controls menu model (SELECT): drives count, Left/Right, Confirm, and render.
    pub fn quick_controls_items(&self) -> Vec<QuickControlRow> {
        let net_val = if !self.wifi_enabled {
            "Offline".to_string()
        } else {
            self.wifi_state
                .lock()
                .map(|g| g.label())
                .unwrap_or_else(|_| "Wi-Fi".into())
        };
        vec![
            QuickControlRow {
                kind: QuickControlKind::Brightness,
                icon: "sun",
                label: "Brightness",
                slider_pct: Some(self.brightness_pct),
                value: format!("{}%", self.brightness_pct),
            },
            QuickControlRow {
                kind: QuickControlKind::Volume,
                icon: "volume",
                label: "Volume",
                slider_pct: Some(self.volume_pct),
                value: format!("{}%", self.volume_pct),
            },
            QuickControlRow {
                kind: QuickControlKind::AudioOutput,
                icon: "audio",
                label: "Audio output",
                slider_pct: None,
                value: self.audio_output.label().to_string(),
            },
            QuickControlRow {
                kind: QuickControlKind::Theme,
                icon: "moon",
                label: "Theme",
                slider_pct: None,
                value: self.theme_mode.label().to_string(),
            },
            QuickControlRow {
                kind: QuickControlKind::Network,
                icon: "wifi",
                label: "Network",
                slider_pct: None,
                value: net_val,
            },
            QuickControlRow {
                kind: QuickControlKind::Home,
                icon: "home",
                label: "Return to Home",
                slider_pct: None,
                value: "Open >".into(),
            },
            QuickControlRow {
                kind: QuickControlKind::Power,
                icon: "power",
                label: "Power & restart",
                slider_pct: None,
                value: "Open >".into(),
            },
        ]
    }

    /// Shared Card Actions menu model (Y on AnkiReview): drives count, Confirm, and render.
    pub fn card_actions_items(&self) -> Vec<CardActionRow> {
        let has_link = self
            .current_card
            .as_ref()
            .and_then(|c| self.source_links.get_link("default", c.card_id.0, 0))
            .is_some();
        let link_lbl = if has_link {
            "Open linked source"
        } else {
            "Link current slide"
        };
        vec![
            CardActionRow { kind: CardActionKind::Undo, icon: "undo", label: "Undo last rating".into() },
            CardActionRow { kind: CardActionKind::Flag, icon: "flag", label: "Flag >".into() },
            CardActionRow { kind: CardActionKind::BuryCard, icon: "bury", label: "Bury card".into() },
            CardActionRow { kind: CardActionKind::BuryNote, icon: "bury", label: "Bury note".into() },
            CardActionRow { kind: CardActionKind::SuspendCard, icon: "pause", label: "Suspend card".into() },
            CardActionRow { kind: CardActionKind::SuspendNote, icon: "pause", label: "Suspend note".into() },
            CardActionRow { kind: CardActionKind::ReplayAudio, icon: "audio", label: "Replay audio".into() },
            CardActionRow {
                kind: CardActionKind::ToggleHints,
                icon: "hint",
                label: if self.hints_expanded { "Hide hint".into() } else { "Show hint".into() },
            },
            CardActionRow { kind: CardActionKind::ToggleZoom, icon: "zoom", label: "Expand / Zoom image".into() },
            CardActionRow { kind: CardActionKind::CardInfo, icon: "stats", label: "Card info (FSRS)".into() },
            CardActionRow { kind: CardActionKind::DeckOptions, icon: "settings", label: "Deck options".into() },
            CardActionRow { kind: CardActionKind::LinkedSource, icon: "bookmark", label: link_lbl.into() },
        ]
    }

    /// Shared Deck Actions menu model (Y on DeckSelect): keeps Sync now first (Q3).
    pub fn deck_actions_items(&self) -> [DeckActionRow; 3] {
        [
            DeckActionRow { kind: DeckActionKind::SyncNow, label: "Sync now" },
            DeckActionRow { kind: DeckActionKind::DeckOptions, label: "Deck options" },
            DeckActionRow { kind: DeckActionKind::StudyWithChildren, label: "Study this deck (including children)" },
        ]
    }

    /// Shared Settings -> Anki & Study row model: drives NavDown bounds, Left/Right, Confirm, and render.
    pub fn study_settings_items(&self) -> Vec<StudySettingRow> {
        let sync_val = if self.sync_cfg.is_signed_in() {
            if self.sync_cfg.last_sync_summary.is_empty() {
                "Ready >".into()
            } else {
                format!("{} >", self.sync_cfg.last_sync_summary)
            }
        } else {
            "Sign in >".into()
        };
        let acct_val = if self.sync_cfg.is_signed_in() {
            self.sync_cfg.username.clone()
        } else {
            "Not signed in".into()
        };
        vec![
            StudySettingRow {
                kind: StudySettingKind::SyncNow,
                icon: "sync",
                label: "Sync now (collection & media)",
                value: sync_val,
            },
            StudySettingRow {
                kind: StudySettingKind::ForceOneWaySync,
                icon: "sync",
                label: "Force one-way sync (Download / Upload)",
                value: if self.sync_cfg.is_signed_in() { "Choose >".into() } else { "Sign in first".into() },
            },
            StudySettingRow {
                kind: StudySettingKind::SyncAccount,
                icon: "decks",
                label: "Sync account",
                value: acct_val,
            },
            StudySettingRow {
                kind: StudySettingKind::SyncServer,
                icon: "wifi",
                label: "Sync server (Left/Right)",
                value: self.sync_cfg.endpoint_label(),
            },
            StudySettingRow {
                kind: StudySettingKind::DeckOptions,
                icon: "settings",
                label: "Deck options (FSRS, limits, timers)",
                value: "Open >".into(),
            },
            StudySettingRow {
                kind: StudySettingKind::ImportInboxApkg,
                icon: "download",
                label: "Import .apkg from Inbox",
                value: "/data/study/Inbox".into(),
            },
            StudySettingRow {
                kind: StudySettingKind::ExportBackup,
                icon: "folder",
                label: "Export backup (.apkg + scheduling)",
                value: "/data/study/Exports".into(),
            },
            StudySettingRow {
                kind: StudySettingKind::SignOutSync,
                icon: "close",
                label: "Sign out & forget sync key",
                value: if self.sync_cfg.is_signed_in() { "Clear >".into() } else { "Signed out".into() },
            },
        ]
    }

    pub fn load_saved_wifi_ssids(&self) -> Vec<String> {
        if let Some((legacy, target)) = &self.wifi_conf_paths {
            crate::sys_tools::list_saved_wifi_ssids_paths(legacy, target)
        } else {
            crate::sys_tools::list_saved_wifi_ssids()
        }
    }

    pub fn refresh_saved_wifi_ssids(&mut self) {
        self.saved_wifi_ssids = self.load_saved_wifi_ssids();
        if self.settings_page == SettingsPage::SavedWifi {
            let max_idx = self.settings_sub_row_count().saturating_sub(1);
            self.settings_sub_idx = self.settings_sub_idx.min(max_idx);
        }
    }

    fn execute_forget_wifi(&mut self, target: WifiForgetTarget) -> Result<String, String> {
        let res = match target {
            WifiForgetTarget::Single(ref ssid) => {
                if let Some((legacy, conf)) = &self.wifi_conf_paths {
                    crate::sys_tools::forget_wifi_network_paths(legacy, conf, ssid)
                } else {
                    crate::sys_tools::forget_wifi_network(ssid)
                }
            }
            WifiForgetTarget::All(_) => {
                if let Some((legacy, conf)) = &self.wifi_conf_paths {
                    crate::sys_tools::forget_saved_wifi_networks_paths(legacy, conf)
                } else {
                    crate::sys_tools::forget_saved_wifi_networks()
                }
            }
        };
        self.refresh_saved_wifi_ssids();
        res
    }

    /// Shared Settings -> Appearance & Display model: drives count, Left/Right, Confirm, and render.
    pub fn display_settings_items(&self) -> Vec<DisplaySettingRow> {
        vec![
            DisplaySettingRow {
                kind: DisplaySettingKind::Theme,
                icon: "sun",
                label: "Theme",
                value: self.theme_mode.label().into(),
            },
            DisplaySettingRow {
                kind: DisplaySettingKind::AccentColor,
                icon: "star",
                label: "Accent color",
                value: self.accent_color.label().into(),
            },
            DisplaySettingRow {
                kind: DisplaySettingKind::TextScale,
                icon: "type",
                label: "Text size",
                value: self.text_scale.label().into(),
            },
            DisplaySettingRow {
                kind: DisplaySettingKind::Brightness,
                icon: "display",
                label: "Brightness",
                value: format!("{}%", self.brightness_pct),
            },
            DisplaySettingRow {
                kind: DisplaySettingKind::Motion,
                icon: "motion",
                label: "Motion",
                value: self.motion_policy.label().into(),
            },
            DisplaySettingRow {
                kind: DisplaySettingKind::DisplayTimeout,
                icon: "clock",
                label: "Screen timeout",
                value: display_timeout_label(self.display_timeout_mins),
            },
        ]
    }

    pub fn settings_sub_row_count(&self) -> usize {
        match self.settings_page {
            SettingsPage::Root => 8,
            SettingsPage::Display => self.display_settings_items().len(),
            SettingsPage::Network => 5,
            SettingsPage::WifiScan => self.wifi_networks.len().max(1),
            SettingsPage::SavedWifi => {
                if self.saved_wifi_ssids.is_empty() {
                    1
                } else if self.saved_wifi_ssids.len() >= 2 {
                    self.saved_wifi_ssids.len() + 1
                } else {
                    self.saved_wifi_ssids.len()
                }
            }
            SettingsPage::Audio => 2,
            SettingsPage::Study => self.study_settings_items().len(),
            SettingsPage::Storage => 2,
            SettingsPage::Battery => 1,
            SettingsPage::Clock => 3,
            SettingsPage::Apps => crate::registry::AppId::ALL.len(),
            SettingsPage::System => if self.nerds_mode { 5 } else { 4 },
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
                    self.media_lib.player.snapshot.status_label().into()
                }
                Activity::YouTube if self.youtube.player.snapshot.running => {
                    self.youtube.player.snapshot.status_label().into()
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

    /// Revision 2 §12: keep display awake ONLY for visible, genuinely playing video when
    /// that player's independent opt-in toggle is enabled — never for overlays, paused,
    /// stalled/buffering, audio-only, or backgrounded playback.
    pub fn should_keep_display_awake(&self) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff || self.overlay != Overlay::None {
            return false;
        }
        match self.activity {
            Activity::Media => {
                self.media_lib.keep_screen_on_video
                    && self
                        .media_lib
                        .active
                        .as_ref()
                        .map(|a| !a.is_transcript_only())
                        .unwrap_or(false)
                    && self.media_lib.player.is_genuinely_playing_video()
            }
            Activity::YouTube => {
                self.youtube.keep_screen_on_video
                    && self.youtube.tab != crate::youtube::YouTubeTab::Account
                    && self.youtube.player.is_genuinely_playing_video()
            }
            _ => false,
        }
    }

    pub fn enter_screen_off(&mut self) {
        self.display_state = DisplayPowerState::ScreenOff;
        self.disarm_grading();
        let _ = self.power_control().set_backlight_pct(0);
        let _ = self.media_lib.player.enter_audio_only_mode();
        let _ = self.youtube.player.enter_audio_only_mode();
    }

    pub fn wake_from_screen_off(&mut self) {
        self.display_state = DisplayPowerState::Active;
        self.last_input_at = Instant::now();
        self.disarm_grading();
        let _ = self
            .power_control()
            .set_backlight_pct(self.brightness_pct.clamp(5, 100));
        if self.overlay == Overlay::None {
            if self.activity == Activity::Media
                && self
                    .media_lib
                    .active
                    .as_ref()
                    .map(|a| !a.is_transcript_only())
                    .unwrap_or(false)
                && self.media_lib.player.is_active()
                && !self.media_lib.player.audio_only
            {
                let _ = self.media_lib.player.restore_video_at_audio_time();
            } else if self.activity == Activity::YouTube
                && self.youtube.tab != crate::youtube::YouTubeTab::Account
                && self.youtube.player.is_active()
                && !self.youtube.player.audio_only
            {
                let _ = self.youtube.player.restore_video_at_audio_time();
            }
        }
        if self.activity == Activity::AnkiReview && self.revealed && self.overlay == Overlay::None {
            self.pending_grade_arm = true;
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

    /// Returns true ONLY when an answer for the exact active card is currently visible on an active
    /// display with no overlay and has been both rendered and presented since the last state transition.
    pub fn is_grade_eligible(&self) -> bool {
        if self.activity != Activity::AnkiReview
            || self.overlay != Overlay::None
            || self.display_state != DisplayPowerState::Active
            || !self.collection_available
            || !self.revealed
        {
            return false;
        }
        let Some(card) = &self.current_card else {
            return false;
        };
        if self.presented_card_id != Some(card.card_id) {
            return false;
        }
        match (self.grade_armed_token, self.grade_armed_frame) {
            (Some(tok), Some(fg)) => {
                tok.card_id == card.card_id && tok.col_gen == self.col_gen && tok.frame_gen == fg
            }
            _ => false,
        }
    }

    pub fn mark_frame_presented(&mut self) {
        if self.display_state == DisplayPowerState::ScreenOff {
            self.grade_armed_frame = None;
            self.grade_armed_token = None;
            return;
        }
        self.frame_gen = self.frame_gen.wrapping_add(1);
        let can_arm = self.revealed
            && self.activity == Activity::AnkiReview
            && self.overlay == Overlay::None
            && self.display_state == DisplayPowerState::Active
            && self.collection_available;
        if can_arm {
            if let Some(card) = &self.current_card {
                if self.presented_card_id == Some(card.card_id)
                    && self.rendered_answer_token == Some((card.card_id, self.col_gen))
                {
                    self.grade_armed_frame = Some(self.frame_gen);
                    self.grade_armed_token = Some(GradeEligibilityToken {
                        card_id: card.card_id,
                        col_gen: self.col_gen,
                        frame_gen: self.frame_gen,
                    });
                    self.pending_grade_arm = false;
                    return;
                }
            }
        }
        self.grade_armed_frame = None;
        self.grade_armed_token = None;
    }

    /// Invalidates any armed grade token (called on overlay open/close, activity switch, sync, or wake).
    pub fn disarm_grading(&mut self) {
        self.grade_armed_frame = None;
        self.grade_armed_token = None;
        self.rendered_answer_token = None;
        self.pending_grade_arm = false;
    }

    fn displayed_local_secs(&self) -> i64 {
        let tz_off = TIMEZONES.get(self.timezone_idx).map(|t| t.2).unwrap_or(0);
        self.effective_wall_secs().saturating_add(tz_off as i64)
    }

    fn current_top_status_wifi_icon(&self) -> TopStatusWifiIcon {
        self.wifi_state
            .lock()
            .map(|g| TopStatusWifiIcon::from_state(&g))
            .unwrap_or(TopStatusWifiIcon::Off)
    }

    fn current_top_status_snapshot(&self) -> TopStatusSnapshot {
        TopStatusSnapshot {
            local_minute: self.displayed_local_secs().div_euclid(60),
            battery_pct: self.last_telemetry.battery_capacity_pct,
            wifi_icon: self.current_top_status_wifi_icon(),
        }
    }

    fn is_fullscreen_video_snapshot(&self) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff || self.overlay != Overlay::None {
            return false;
        }
        let media_vid = self.activity == Activity::Media
            && self.media_lib.active.is_some()
            && self.media_lib.player.snapshot.running
            && self.media_lib.player.snapshot.vid_enabled;
        let yt_vid = self.activity == Activity::YouTube
            && self.youtube.player.snapshot.running
            && self.youtube.player.snapshot.vid_enabled;
        media_vid || yt_vid
    }

    fn has_visible_top_status_strip(&self) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff {
            return false;
        }
        if self.overlay == Overlay::Osk && self.osk.is_some() {
            return false;
        }
        if self.is_fullscreen_video_snapshot() {
            return false;
        }
        match self.activity {
            Activity::AnkiReview => false,
            Activity::Slides => self.slides.open_doc.is_none(),
            Activity::Home
            | Activity::DeckSelect
            | Activity::DeckOptions
            | Activity::Media
            | Activity::Notebooks
            | Activity::Reader
            | Activity::Inbox
            | Activity::Files
            | Activity::YouTube
            | Activity::Stats
            | Activity::PowerHud
            | Activity::Settings => true,
        }
    }

    /// Dynamic event-driven poll timeout in milliseconds (§06, §12, P1 08).
    /// While `ScreenOff`, suppresses high-rate visual/stick polling while preserving
    /// status polling for background audio/sync/jobs/inbox and instant evdev wake on keypress.
    pub fn next_wake_timeout_ms(&self, sticks_active: bool) -> i32 {
        let has_bg_status = self.media_lib.player.snapshot.running
            || self.youtube.player.snapshot.running
            || self.active_sync.is_some()
            || self.youtube.active_job.is_some()
            || self.youtube.active_download_rx.is_some()
            || self.inbox_ui.receive_session.is_some();
        if self.display_state == DisplayPowerState::ScreenOff {
            return if has_bg_status { 1000 } else { 5000 };
        }
        let mut wake_ms = if sticks_active {
            33
        } else if self.has_active_hud_timer() {
            250
        } else if has_bg_status {
            1000
        } else if self.display_timeout_mins > 0 {
            let timeout = Duration::from_secs((self.display_timeout_mins as u64) * 60);
            let rem_ms = timeout
                .saturating_sub(self.last_input_at.elapsed())
                .as_millis();
            rem_ms.clamp(1000, 5000) as i32
        } else {
            5000
        };
        if self.has_visible_top_status_strip() {
            let secs_to_next_min = (60 - self.displayed_local_secs().rem_euclid(60)) as i32;
            wake_ms = wake_ms.min(secs_to_next_min.saturating_mul(1000));
        }
        if self.toast.is_some() {
            let toast_ms = toast_remaining_ms(self.toast_until, Instant::now())
                .unwrap_or(TOAST_DURATION.as_millis() as i32);
            wake_ms.min(toast_ms)
        } else {
            wake_ms
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some(msg.into());
        self.toast_until = Some(Instant::now() + TOAST_DURATION);
    }

    pub fn clear_toast(&mut self) {
        self.toast = None;
        self.toast_until = None;
    }

    /// Expires active toasts once `now >= toast_until`, and arms an expiry deadline if
    /// `self.toast` was populated directly without `toast_until`. Returns `true` if a
    /// visible toast was dismissed.
    pub fn tick_toast_expiry_at(&mut self, now: Instant) -> bool {
        if self.toast.is_none() {
            self.toast_until = None;
            return false;
        }
        match self.toast_until {
            Some(until) if now >= until => {
                self.toast = None;
                self.toast_until = None;
                true
            }
            Some(_) => false,
            None => {
                self.toast_until = Some(now + TOAST_DURATION);
                false
            }
        }
    }

    pub fn has_active_hud_timer(&self) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff {
            return false;
        }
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

    fn finish_player_action(&mut self, res: Result<String, String>) -> Result<String, String> {
        match &res {
            Ok(msg) | Err(msg) => self.toast = Some(msg.clone()),
        }
        res
    }

    fn active_foreground_player_owner(&mut self) -> Option<ActivePlayerOwner> {
        match self.activity {
            Activity::Media => {
                let not_transcript_only = self
                    .media_lib
                    .active
                    .as_ref()
                    .map(|a| !a.is_transcript_only())
                    .unwrap_or(false);
                if not_transcript_only && self.media_lib.player.is_active() {
                    Some(ActivePlayerOwner::Media)
                } else {
                    None
                }
            }
            Activity::YouTube => {
                if self.youtube.player.is_active() {
                    Some(ActivePlayerOwner::YouTube)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Shared compact Player Actions model for active Media and YouTube playback (§§14-15).
    /// Speed row is always first; unavailable actions (e.g. Keep screen on for audio-only) are omitted.
    pub fn player_actions_items(&self) -> Vec<PlayerActionRow> {
        let (speed, audio_only, keep_screen_on) = match self.activity {
            Activity::Media => (
                self.media_lib.player.snapshot.speed,
                self.media_lib.player.audio_only,
                self.media_lib.keep_screen_on_video,
            ),
            Activity::YouTube => (
                self.youtube.player.snapshot.speed,
                self.youtube.player.audio_only,
                self.youtube.keep_screen_on_video,
            ),
            _ => return Vec::new(),
        };
        let spd = if speed.is_finite() && speed > 0.01 {
            speed
        } else {
            1.0
        };
        let mut rows = vec![PlayerActionRow {
            kind: PlayerActionKind::Speed,
            label: "Speed",
            value: format!("< {spd:.2}x >"),
        }];
        if !audio_only {
            rows.push(PlayerActionRow {
                kind: PlayerActionKind::KeepScreenOn,
                label: "Keep screen on",
                value: if keep_screen_on { "ON" } else { "OFF" }.into(),
            });
        }
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpBack1,
            label: "Jump -1s",
            value: "A / Left".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpForward1,
            label: "Jump +1s",
            value: "A / Right".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpBack10,
            label: "Jump -10s",
            value: "A / L2".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpForward10,
            label: "Jump +10s",
            value: "A / R2".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpBack60,
            label: "Jump -60s",
            value: "A / L1".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::JumpForward60,
            label: "Jump +60s",
            value: "A / R1".into(),
        });
        rows.push(PlayerActionRow {
            kind: PlayerActionKind::Stop,
            label: "Stop Playback",
            value: "A".into(),
        });
        rows
    }

    fn perform_player_seek(
        &mut self,
        owner: ActivePlayerOwner,
        delta_secs: f64,
    ) -> Result<String, String> {
        let res = match owner {
            ActivePlayerOwner::Media => {
                let r = self.media_lib.player.seek_relative(delta_secs);
                if let Ok(pos) = r {
                    if let Some(a) = self.media_lib.active.as_mut() {
                        if !a.is_transcript_only() && !a.manual_transcript_browse {
                            let pos_ms = (pos.max(0.0) * 1000.0) as u64;
                            if let Some(idx) = a.transcript.active_cue_at(pos_ms) {
                                a.cue_idx = idx;
                            }
                        }
                    }
                }
                r
            }
            ActivePlayerOwner::YouTube => self.youtube.player.seek_relative(delta_secs),
        };
        let rounded = delta_secs.round() as i64;
        let label = if rounded >= 0 {
            format!("Seek +{rounded}s")
        } else {
            format!("Seek {rounded}s")
        };
        let mapped = res.map(|pos| {
            format!(
                "{label} ({})",
                crate::mpv_ipc::format_playback_time(pos)
            )
        });
        self.finish_player_action(mapped)
    }

    fn perform_player_speed_step(
        &mut self,
        owner: ActivePlayerOwner,
        delta: Option<isize>,
    ) -> Result<String, String> {
        let player = match owner {
            ActivePlayerOwner::Media => &mut self.media_lib.player,
            ActivePlayerOwner::YouTube => &mut self.youtube.player,
        };
        let res = match delta {
            Some(d) => player.step_playback_speed(d),
            None => player.cycle_playback_speed(),
        }
        .map(|sp| format!("Speed {:.2}x", sp));
        if self.overlay == Overlay::PlayerActions && res.is_ok() {
            res
        } else {
            self.finish_player_action(res)
        }
    }

    fn toggle_player_keep_screen_on(
        &mut self,
        owner: ActivePlayerOwner,
    ) -> Result<String, String> {
        let enabled = match owner {
            ActivePlayerOwner::Media => {
                self.media_lib.keep_screen_on_video = !self.media_lib.keep_screen_on_video;
                self.media_lib.player.keep_screen_on = self.media_lib.keep_screen_on_video;
                self.media_lib.keep_screen_on_video
            }
            ActivePlayerOwner::YouTube => {
                self.youtube.keep_screen_on_video = !self.youtube.keep_screen_on_video;
                self.youtube.player.keep_screen_on = self.youtube.keep_screen_on_video;
                self.youtube.keep_screen_on_video
            }
        };
        self.keep_screen_on_video =
            self.media_lib.keep_screen_on_video || self.youtube.keep_screen_on_video;
        self.save_settings();
        let msg = format!(
            "Keep screen on while video plays: {}",
            if enabled { "ON" } else { "OFF" }
        );
        self.toast = Some(msg.clone());
        Ok(msg)
    }

    fn stop_foreground_player(&mut self, owner: ActivePlayerOwner) -> Result<String, String> {
        self.overlay = Overlay::None;
        match owner {
            ActivePlayerOwner::Media => {
                self.media_lib.active = None;
                self.media_lib.player.stop();
                let msg = "Stopped media playback".to_string();
                self.toast = Some(msg.clone());
                Ok(msg)
            }
            ActivePlayerOwner::YouTube => {
                self.youtube.cancel_active_job();
                self.youtube.player.stop();
                let msg = "Stopped YouTube playback".to_string();
                self.youtube.status_message = msg.clone();
                self.toast = Some(msg.clone());
                Ok(msg)
            }
        }
    }

    fn open_youtube_search_osk(&mut self) -> Result<String, String> {
        self.youtube.tab = crate::youtube::YouTubeTab::Search;
        self.youtube.selected_idx = 0;
        self.osk = Some(crate::osk::OskState::new(
            "Search YouTube",
            crate::osk::OskPurpose::YouTubeSearch,
            &self.youtube.search_query,
            false,
        ));
        self.overlay = Overlay::Osk;
        Ok("Search YouTube".into())
    }

    fn poll_active_players(&mut self) -> bool {
        let mut dirty = false;
        let media_upd = self.media_lib.poll_player();
        if media_upd.changed {
            dirty = true;
        }
        if let Some(exit) = media_upd.exit {
            self.set_toast(exit.message);
            dirty = true;
        }
        if let Some(msg) = self.youtube.poll_bg_jobs() {
            self.set_toast(msg);
            dirty = true;
        }
        let yt_upd = self.youtube.poll_player();
        if yt_upd.changed {
            dirty = true;
        }
        if let Some(exit) = yt_upd.exit {
            self.set_toast(exit.message);
            dirty = true;
        }
        if self.overlay == Overlay::PlayerActions && self.active_foreground_player_owner().is_none()
        {
            self.overlay = Overlay::None;
            dirty = true;
        }
        dirty
    }

    pub fn tick_periodic(&mut self) -> bool {
        let mut dirty = false;
        if self.poll_active_players() {
            dirty = true;
        }
        if self.inbox_ui.receive_session.is_some() {
            let prev_len = self.inbox_ui.staged.len();
            self.inbox_ui.refresh();
            if self.inbox_ui.staged.len() != prev_len {
                dirty = true;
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
            if !self.should_keep_display_awake() {
                let timeout = Duration::from_secs((self.display_timeout_mins as u64) * 60);
                if self.last_input_at.elapsed() >= timeout {
                    self.enter_screen_off();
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
        if self.tick_toast_expiry_at(Instant::now()) {
            dirty = true;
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
        if self.display_state == DisplayPowerState::ScreenOff {
            return false;
        }
        if !dirty
            && self.has_visible_top_status_strip()
            && self.last_rendered_top_status != Some(self.current_top_status_snapshot())
        {
            dirty = true;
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
        if let Some(ui) = self.deck_options_ui.as_ref() {
            if ui.dirty {
                if let Err(e) = self.backend.save_deck_options(&ui.snap, false) {
                    let msg = format!("Save failed (retry [B]): {e}");
                    self.toast = Some(msg.clone());
                    return Err(msg);
                }
                self.toast = Some("Saved deck options".into());
            }
        }
        self.deck_options_ui = None;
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
            DeckOptionsEffect::Blocked(msg) => {
                self.toast = Some(msg.clone());
                Err(msg)
            }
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
                if ui.dirty {
                    let msg = crate::deck_options::DIRTY_PRESET_SWITCH_MSG.to_string();
                    self.toast = Some(msg.clone());
                    return Err(msg);
                }
                let did = ui.snap.deck_id;
                let snap = match self.backend.switch_deck_preset(did, new_id) {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("Preset switch failed: {e}");
                        self.toast = Some(msg.clone());
                        return Err(msg);
                    }
                };
                ui.snap = snap;
                ui.dirty = false;
                let preset_name = ui.snap.preset_name.clone();
                self.refresh_active_deck_options();
                self.toast = Some(format!("Switched preset: {preset_name}"));
                Ok(format!("Preset: {preset_name}"))
            }
            DeckOptionsEffect::SavePreset { apply_to_children } => {
                let Some(ui) = self.deck_options_ui.as_mut() else {
                    return Ok("".into());
                };
                if let Err(e) = self.backend.save_deck_options(&ui.snap, apply_to_children) {
                    let msg = format!("Save failed (retry [A]): {e}");
                    self.toast = Some(msg.clone());
                    return Err(msg);
                }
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
                if let Err(e) = self.backend.unbury_deck(did) {
                    let msg = format!("Unbury failed: {e}");
                    self.toast = Some(msg.clone());
                    return Err(msg);
                }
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
                        self.set_toast(format!("Sync failed: {e}"));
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
                self.set_toast("Sync worker stopped — review paused until collection reopens");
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
                self.set_toast(msg.clone());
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
                self.set_toast(msg.clone());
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
                self.set_toast(msg.clone());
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
        if self.display_state == DisplayPowerState::ScreenOff
            || self.activity != Activity::AnkiReview
            || self.overlay != Overlay::None
            || self.current_card.is_none()
        {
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
                    self.set_toast("Time to reveal answer");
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
                        _ => { self.set_toast("Time to rate card"); }
                    }
                    dirty = true;
                }
            }
        }
        dirty
    }

    /// Handles smooth dual analog sticks: Right Stick Y = zoom in/out, Left Stick X/Y = pan FOV.
    pub fn handle_sticks(&mut self, lx: i8, ly: i8, _rx: i8, ry: i8) -> bool {
        if self.display_state == DisplayPowerState::ScreenOff || self.overlay != Overlay::None {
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
                    let next = self.scroll_y.saturating_add(dy).max(0);
                    if next != self.scroll_y {
                        self.scroll_y = next;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.last_input_at = Instant::now();
        }
        changed
    }

    /// Executes an action WITHOUT immediately calling `render_frame()` (for batched evdev coalescing).
    pub fn handle_action_deferred(&mut self, action: AppAction) -> ActionOutcome {
        let t0 = Instant::now();
        let prev_toast_was_some = self.toast.is_some();
        self.toast = None;
        self.toast_until = None;
        let prev_overlay = self.overlay;
        let prev_activity = self.activity;
        let prev_display = self.display_state;
        let prev_card_id = self.current_card.as_ref().map(|c| c.card_id);
        let res = self.handle_action_core(action);
        if self.toast.is_some() && self.toast_until.is_none() {
            self.toast_until = Some(Instant::now() + TOAST_DURATION);
        }
        let is_pure_osk_nav = prev_overlay == Overlay::Osk
            && self.overlay == Overlay::Osk
            && prev_activity == self.activity
            && prev_display == DisplayPowerState::Active
            && self.display_state == DisplayPowerState::Active
            && !prev_toast_was_some
            && self.toast.is_none()
            && matches!(
                action,
                AppAction::NavUp | AppAction::NavDown | AppAction::NavLeft | AppAction::NavRight
            );
        if is_pure_osk_nav {
            self.osk_nav_only_pending = true;
        } else {
            self.osk_nav_only_pending = false;
            self.osk_render_cache = None;
        }
        // Central grading safety invariant (P0 03 / Revision 2): any overlay presence/exit,
        // task/activity change, display power transition (including wake), or card identity change
        // invalidates grade eligibility until a fresh visible answer frame is rendered & presented.
        let card_changed = self.current_card.as_ref().map(|c| c.card_id) != prev_card_id;
        if self.overlay != Overlay::None
            || prev_overlay != self.overlay
            || prev_activity != self.activity
            || self.display_state != DisplayPowerState::Active
            || prev_display != self.display_state
            || card_changed
        {
            self.disarm_grading();
            if self.activity == Activity::AnkiReview
                && self.overlay == Overlay::None
                && self.display_state == DisplayPowerState::Active
                && self.revealed
                && self.current_card.is_some()
            {
                self.pending_grade_arm = true;
            }
        }
        // Central DRM/fbdev overlay invariant: whenever ANY modal opens over fullscreen mpv DRM
        // video, immediately release DRM master so the modal renders visibly on /dev/fb0;
        // when closing back to None on the video screen, restore video at the live audio clock.
        if prev_overlay == Overlay::None && self.overlay != Overlay::None {
            let _ = self.youtube.player.release_display_for_overlay();
            let _ = self.media_lib.player.release_display_for_overlay();
            if self.overlay == Overlay::PlayerActions
                && self.active_foreground_player_owner().is_none()
            {
                self.overlay = Overlay::None;
                self.toast = Some("Playback stopped (player unresponsive)".into());
            }
        } else if prev_overlay != Overlay::None
            && self.overlay == Overlay::None
            && self.display_state != DisplayPowerState::ScreenOff
        {
            if self.activity == Activity::YouTube
                && self.youtube.tab != crate::youtube::YouTubeTab::Account
                && self.youtube.player.is_active()
                && !self.youtube.player.audio_only
            {
                if self.youtube.player.restore_video_at_audio_time().is_ok()
                    && prev_overlay == Overlay::PlayerActions
                {
                    self.youtube.player.show_osd_summary();
                }
            }
            if self.activity == Activity::Media
                && self
                    .media_lib
                    .active
                    .as_ref()
                    .map(|a| !a.is_transcript_only())
                    .unwrap_or(false)
                && self.media_lib.player.is_active()
                && !self.media_lib.player.audio_only
            {
                if self.media_lib.player.restore_video_at_audio_time().is_ok()
                    && prev_overlay == Overlay::PlayerActions
                {
                    self.media_lib.player.show_osd_summary();
                }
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
            let _ = self
                .power_control()
                .set_backlight_pct(self.brightness_pct.clamp(5, 100));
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
            AppAction::ToggleActions if self.overlay == Overlay::PlayerActions => {
                self.overlay = Overlay::None;
                Ok("Closed player actions".into())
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
                if self.youtube.player.is_active() {
                    self.overlay = Overlay::PlayerActions;
                    self.overlay_idx = 0;
                    Ok("Player actions".into())
                } else {
                    self.overlay = Overlay::YouTubeActions;
                    self.overlay_idx = 0;
                    Ok("YouTube actions".into())
                }
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Media => {
                if self.media_lib.active.as_ref().map(|a| a.is_transcript_only()).unwrap_or(false) {
                    let msg = "Transcript only — use Up/Down or L1/R1 to read".to_string();
                    self.toast = Some(msg.clone());
                    return Ok(msg);
                }
                if self.active_foreground_player_owner() == Some(ActivePlayerOwner::Media) {
                    self.overlay = Overlay::PlayerActions;
                    self.overlay_idx = 0;
                    return Ok("Player actions".into());
                }
                self.toggle_player_keep_screen_on(ActivePlayerOwner::Media)
            }
            AppAction::ToggleActions if self.overlay == Overlay::None && self.activity == Activity::Notebooks => {
                if let Some((ok, save_err)) = self.notebooks_lib.submit_active_quiz_selected() {
                    if let Some(err) = save_err {
                        self.toast = Some(format!("Warning: quiz progress not saved ({err})"));
                    }
                    return Ok(if ok { "Correct!".into() } else { "Incorrect".into() });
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
                let _ = self.power_control().set_backlight_pct(self.brightness_pct);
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
                    if self.overlay == Overlay::ForgetWifiConfirm {
                        self.pending_forget_wifi = None;
                    }
                    if self.overlay == Overlay::YouTubeAccountConfirm {
                        self.pending_youtube_account_confirm = None;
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
                    if self.activity == Activity::Media {
                        if let Some(active) = self.media_lib.active.take() {
                            let was_running = self.media_lib.player.snapshot.running
                                || self.media_lib.player.is_active();
                            self.media_lib.player.stop();
                            let msg = if active.is_transcript_only() {
                                "Closed transcript"
                            } else if was_running {
                                "Stopped media playback"
                            } else {
                                "Closed media player"
                            };
                            self.toast = Some(msg.into());
                            return Ok(msg.into());
                        }
                        if self.media_lib.player.snapshot.running || self.media_lib.player.is_active() {
                            self.media_lib.player.stop();
                            self.toast = Some("Stopped media playback".into());
                            return Ok("Stopped media playback".into());
                        }
                    }
                    if self.activity == Activity::YouTube {
                        if self.youtube.cancel_active_job() {
                            self.toast = Some("Cancelled YouTube request".into());
                            return Ok("Cancelled YouTube request".into());
                        }
                        if self.youtube.player.snapshot.running || self.youtube.player.is_active() {
                            self.youtube.player.stop();
                            self.youtube.status_message = "Stopped YouTube playback".into();
                            self.toast = Some("Stopped YouTube playback".into());
                            return Ok("Stopped YouTube playback".into());
                        }
                        if self.youtube.player.snapshot.diag_note.is_some() {
                            self.youtube.player.clear_diagnostic();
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
                        self.reader_lib.close_active();
                        return Ok("Closed document".into());
                    }
                    if self.activity == Activity::Slides && self.slides.go_back_browser() {
                        Ok("Slides back".into())
                    } else if self.activity == Activity::Files && self.files.go_up() {
                        Ok("Files up".into())
                    } else if self.activity == Activity::DeckOptions {
                        self.save_and_close_deck_options()
                    } else if self.activity == Activity::Settings && self.settings_page != SettingsPage::Root {
                        if self.settings_page == SettingsPage::SavedWifi {
                            self.settings_page = SettingsPage::Network;
                            self.settings_sub_idx = 2;
                        } else if self.settings_page == SettingsPage::WifiScan {
                            self.settings_page = SettingsPage::Network;
                            self.settings_sub_idx = 1;
                        } else {
                            self.settings_page = SettingsPage::Root;
                            self.settings_sub_idx = 0;
                        }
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
            Overlay::CardActions => self.card_actions_items().len(),
            Overlay::FlagPicker => 8,
            Overlay::QuickSwitcher => self.switcher_items().len().max(1),
            Overlay::QuickControls => self.quick_controls_items().len(),
            Overlay::ClockRecovery => 2,
            Overlay::PowerConfirm => 3,
            Overlay::Osk => 5,
            Overlay::FileActions => 6,
            Overlay::DeleteConfirm => 2,
            Overlay::CardInfo => 1,
            Overlay::SyncConflict => 3,
            Overlay::ResetDeckConfirm => 2,
            Overlay::ForgetWifiConfirm => 2,
            Overlay::YouTubeAccountConfirm => 2,
            Overlay::Help => controls_help_lines(self.active_foreground_player_owner().is_some()).len(),
            Overlay::DeckActions => self.deck_actions_items().len(),
            Overlay::YouTubeActions => 8,
            Overlay::PlayerActions => self.player_actions_items().len(),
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
            AppAction::NavLeft if self.overlay == Overlay::PlayerActions => {
                let Some(owner) = self.active_foreground_player_owner() else {
                    self.overlay = Overlay::None;
                    return Err("No active playback".into());
                };
                let items = self.player_actions_items();
                let idx = self.overlay_idx.min(items.len().saturating_sub(1));
                match items.get(idx).map(|r| r.kind) {
                    Some(PlayerActionKind::Speed) => self.perform_player_speed_step(owner, Some(-1)),
                    Some(PlayerActionKind::KeepScreenOn) => self.toggle_player_keep_screen_on(owner),
                    _ => Ok("".into()),
                }
            }
            AppAction::NavRight if self.overlay == Overlay::PlayerActions => {
                let Some(owner) = self.active_foreground_player_owner() else {
                    self.overlay = Overlay::None;
                    return Err("No active playback".into());
                };
                let items = self.player_actions_items();
                let idx = self.overlay_idx.min(items.len().saturating_sub(1));
                match items.get(idx).map(|r| r.kind) {
                    Some(PlayerActionKind::Speed) => self.perform_player_speed_step(owner, Some(1)),
                    Some(PlayerActionKind::KeepScreenOn) => self.toggle_player_keep_screen_on(owner),
                    _ => Ok("".into()),
                }
            }
            AppAction::NavLeft if self.overlay == Overlay::ClockRecovery => {
                self.clock_recovery_unix = (self.clock_recovery_unix - 3600).max(1_735_689_600);
                Ok(format!("Clock target unix={}", self.clock_recovery_unix))
            }
            AppAction::NavRight if self.overlay == Overlay::ClockRecovery => {
                self.clock_recovery_unix += 3600;
                Ok(format!("Clock target unix={}", self.clock_recovery_unix))
            }
            AppAction::NavLeft if self.overlay == Overlay::QuickControls => {
                match self.quick_controls_items().get(self.overlay_idx).map(|r| r.kind) {
                    Some(QuickControlKind::Brightness) => {
                        self.brightness_pct = self.brightness_pct.saturating_sub(5).max(5);
                        let _ = self.power_control().set_backlight_pct(self.brightness_pct);
                        self.save_settings();
                        Ok(format!("Brightness {}%", self.brightness_pct))
                    }
                    Some(QuickControlKind::Volume) => {
                        self.volume_pct = self.volume_pct.saturating_sub(5);
                        crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                        self.save_settings();
                        Ok(format!("Volume {}%", self.volume_pct))
                    }
                    Some(QuickControlKind::AudioOutput) => {
                        self.audio_output = self.audio_output.toggle();
                        self.apply_audio_output_setting();
                        self.save_settings();
                        Ok(format!("Audio: {}", self.audio_output.label()))
                    }
                    Some(QuickControlKind::Theme) => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    Some(QuickControlKind::Network) => self.toggle_wifi_checked(),
                    _ => Ok("".into()),
                }
            }
            AppAction::NavRight if self.overlay == Overlay::QuickControls => {
                match self.quick_controls_items().get(self.overlay_idx).map(|r| r.kind) {
                    Some(QuickControlKind::Brightness) => {
                        self.brightness_pct = (self.brightness_pct + 5).min(100);
                        let _ = self.power_control().set_backlight_pct(self.brightness_pct);
                        self.save_settings();
                        Ok(format!("Brightness {}%", self.brightness_pct))
                    }
                    Some(QuickControlKind::Volume) => {
                        self.volume_pct = (self.volume_pct + 5).min(100);
                        crate::sys_tools::set_alsa_volume_pct(self.volume_pct);
                        self.save_settings();
                        Ok(format!("Volume {}%", self.volume_pct))
                    }
                    Some(QuickControlKind::AudioOutput) => {
                        self.audio_output = self.audio_output.toggle();
                        self.apply_audio_output_setting();
                        self.save_settings();
                        Ok(format!("Audio: {}", self.audio_output.label()))
                    }
                    Some(QuickControlKind::Theme) => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    Some(QuickControlKind::Network) => self.toggle_wifi_checked(),
                    _ => Ok("".into()),
                }
            }
            AppAction::Confirm | AppAction::Reveal => match self.overlay {
                Overlay::CardActions => {
                    let kind = self.card_actions_items().get(self.overlay_idx).map(|r| r.kind);
                    if kind == Some(CardActionKind::Flag) {
                        self.overlay = Overlay::FlagPicker;
                        self.overlay_idx = 0;
                        return Ok("Flag picker".into());
                    }
                    self.overlay = Overlay::None;
                    match kind {
                        Some(CardActionKind::Undo) => self.handle_screen_action(AppAction::Undo),
                        Some(CardActionKind::BuryCard) => self.handle_screen_action(AppAction::Bury),
                        Some(CardActionKind::BuryNote) => {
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
                        Some(CardActionKind::SuspendCard) => self.handle_screen_action(AppAction::Suspend),
                        Some(CardActionKind::SuspendNote) => self.handle_screen_action(AppAction::SuspendNote),
                        Some(CardActionKind::ReplayAudio) => {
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
                        Some(CardActionKind::ToggleHints) => self.handle_screen_action(AppAction::ToggleHints),
                        Some(CardActionKind::ToggleZoom) => self.handle_screen_action(AppAction::ToggleZoom),
                        Some(CardActionKind::CardInfo) => {
                            if let Some(card) = &self.current_card {
                                self.card_info_cache = self.backend.card_info(card.card_id).ok();
                                self.overlay = Overlay::CardInfo;
                                self.overlay_idx = 0;
                                Ok("Card info".into())
                            } else {
                                Err("No active card".into())
                            }
                        }
                        Some(CardActionKind::DeckOptions) => {
                            if let Some(card) = &self.current_card {
                                let did = card.deck_id;
                                self.open_deck_options_for(did, Activity::AnkiReview)
                            } else {
                                Err("No active card".into())
                            }
                        }
                        Some(CardActionKind::LinkedSource) => {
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
                    let kind = self.deck_actions_items().get(self.overlay_idx).map(|r| r.kind);
                    self.overlay = Overlay::None;
                    match kind {
                        Some(DeckActionKind::SyncNow) => self.trigger_anki_sync(),
                        Some(DeckActionKind::DeckOptions) => {
                            if let Some(row) = self.deck_rows.get(self.selected_deck_idx) {
                                let did = row.deck_id;
                                self.open_deck_options_for(did, Activity::DeckSelect)
                            } else {
                                Ok("No deck selected".into())
                            }
                        }
                        Some(DeckActionKind::StudyWithChildren) => {
                            if let Some(row) = self.deck_rows.get(self.selected_deck_idx).cloned() {
                                self.backend.select_deck(row.deck_id)?;
                                self.refresh_current_card()?;
                                self.transition_activity(Activity::AnkiReview);
                                Ok(format!("Studying '{}'", row.name))
                            } else {
                                Ok("No deck selected".into())
                            }
                        }
                        None => Ok("".into()),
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
                            let res = if self.youtube.player.is_active() {
                                match self.youtube.player.enter_audio_only_mode() {
                                    Ok(()) => {
                                        self.transition_activity(Activity::Home);
                                        Ok("YouTube audio continuing in background".into())
                                    }
                                    Err(e) => Err(e),
                                }
                            } else {
                                Err("No active YouTube playback".into())
                            };
                            self.finish_player_action(res)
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
                            self.youtube.player.keep_screen_on = self.youtube.keep_screen_on_video;
                            self.keep_screen_on_video = self.media_lib.keep_screen_on_video
                                || self.youtube.keep_screen_on_video;
                            self.save_settings();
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
                Overlay::PlayerActions => {
                    let Some(owner) = self.active_foreground_player_owner() else {
                        self.overlay = Overlay::None;
                        return Err("No active playback".into());
                    };
                    let items = self.player_actions_items();
                    let idx = self.overlay_idx.min(items.len().saturating_sub(1));
                    match items.get(idx).map(|r| r.kind) {
                        Some(PlayerActionKind::Speed) => self.perform_player_speed_step(owner, None),
                        Some(PlayerActionKind::KeepScreenOn) => self.toggle_player_keep_screen_on(owner),
                        Some(PlayerActionKind::JumpBack1) => self.perform_player_seek(owner, -1.0),
                        Some(PlayerActionKind::JumpForward1) => self.perform_player_seek(owner, 1.0),
                        Some(PlayerActionKind::JumpBack10) => self.perform_player_seek(owner, -10.0),
                        Some(PlayerActionKind::JumpForward10) => self.perform_player_seek(owner, 10.0),
                        Some(PlayerActionKind::JumpBack60) => self.perform_player_seek(owner, -60.0),
                        Some(PlayerActionKind::JumpForward60) => self.perform_player_seek(owner, 60.0),
                        Some(PlayerActionKind::Stop) => self.stop_foreground_player(owner),
                        None => Ok("".into()),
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
                Overlay::ForgetWifiConfirm => {
                    let choice = self.overlay_idx;
                    self.overlay = Overlay::None;
                    if choice == 1 {
                        if let Some(target) = self.pending_forget_wifi.take() {
                            let msg = self.execute_forget_wifi(target)?;
                            self.toast = Some(msg.clone());
                            Ok(msg)
                        } else {
                            Ok("No Wi-Fi network selected".into())
                        }
                    } else {
                        self.pending_forget_wifi = None;
                        Ok("Cancelled forget Wi-Fi".into())
                    }
                }
                Overlay::YouTubeAccountConfirm => {
                    let choice = self.overlay_idx;
                    self.overlay = Overlay::None;
                    let pending = self.pending_youtube_account_confirm.take();
                    if choice != 1 {
                        let msg = match pending {
                            Some(YouTubeAccountConfirm::Replace(_)) => "Cancelled cookie replacement",
                            Some(YouTubeAccountConfirm::Delete) => "Cancelled cookie deletion",
                            None => "Cancelled",
                        };
                        self.toast = Some(msg.into());
                        return Ok(msg.into());
                    }
                    match pending {
                        Some(YouTubeAccountConfirm::Replace(fp)) => {
                            match crate::inbox::resolve_staged_youtube_cookie_file(&self.col_dir) {
                                crate::inbox::StagedCookieLookup::Unique(cur_path)
                                    if cur_path == fp.path =>
                                {
                                    let res = self.youtube.import_verified_staged_cookie_file(&fp);
                                    self.inbox_ui.refresh();
                                    self.youtube.clamp_selection();
                                    match res {
                                        Ok(cnt) => {
                                            let msg = format!(
                                                "Replaced local cookies ({cnt} saved privately, 0600, unverified)"
                                            );
                                            self.toast = Some(msg.clone());
                                            Ok(msg)
                                        }
                                        Err(e) => {
                                            self.toast = Some(e.clone());
                                            Err(e)
                                        }
                                    }
                                }
                                crate::inbox::StagedCookieLookup::None => {
                                    let msg = "Staged cookie file disappeared; local cookies unchanged"
                                        .to_string();
                                    self.toast = Some(msg.clone());
                                    Err(msg)
                                }
                                crate::inbox::StagedCookieLookup::Ambiguous(names) => {
                                    let msg = format!(
                                        "Multiple staged cookie files ({}); local cookies unchanged",
                                        names.join(", ")
                                    );
                                    self.toast = Some(msg.clone());
                                    Err(msg)
                                }
                                crate::inbox::StagedCookieLookup::Unique(_) => {
                                    let msg = "Staged cookie file changed; review and confirm again"
                                        .to_string();
                                    self.toast = Some(msg.clone());
                                    Err(msg)
                                }
                            }
                        }
                        Some(YouTubeAccountConfirm::Delete) => match self.youtube.sign_out() {
                            Ok(()) => {
                                self.youtube.clamp_selection();
                                let msg = "Local YouTube cookies deleted".to_string();
                                self.toast = Some(msg.clone());
                                Ok(msg)
                            }
                            Err(e) => {
                                self.toast = Some(e.clone());
                                Err(e)
                            }
                        },
                        None => Err("No pending account confirmation".into()),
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
                Overlay::QuickControls => match self.quick_controls_items().get(self.overlay_idx).map(|r| r.kind) {
                    Some(QuickControlKind::AudioOutput) => {
                        self.audio_output = self.audio_output.toggle();
                        self.apply_audio_output_setting();
                        self.save_settings();
                        Ok(format!("Audio: {}", self.audio_output.label()))
                    }
                    Some(QuickControlKind::Theme) => {
                        self.theme_mode = self.theme_mode.toggle();
                        self.save_settings();
                        Ok(format!("Theme: {}", self.theme_mode.label()))
                    }
                    Some(QuickControlKind::Network) => self.toggle_wifi_checked(),
                    Some(QuickControlKind::Home) => {
                        self.overlay = Overlay::None;
                        self.transition_activity(Activity::Home);
                        Ok("Returned to Home".into())
                    }
                    Some(QuickControlKind::Power) => {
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
                                if crate::inbox::is_youtube_cookie_filename(&ent.name)
                                    || crate::inbox::is_youtube_cookie_path(&ent.path)
                                {
                                    return Err("Cookie files cannot be renamed in Files".into());
                                }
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
            _ => Err("Close overlay before other actions".into()),
        }
    }

    fn handle_screen_action(&mut self, action: AppAction) -> Result<String, String> {
        match action {
            AppAction::NavUp => match self.activity {
                Activity::Home => {
                    self.clamp_home_focus();
                    let cols = self.current_home_layout().cols;
                    if self.show_continue_hero() {
                        if self.home_focus_idx > cols {
                            self.home_focus_idx -= cols;
                        } else if self.home_focus_idx >= 1 {
                            self.home_focus_idx = 0;
                        }
                    } else if self.home_focus_idx >= cols {
                        self.home_focus_idx -= cols;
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
                Activity::Reader => self.reader_nav_vertical(-1),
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
                    self.clamp_home_focus();
                    let tiles = self.registry.home_tiles();
                    let cols = self.current_home_layout().cols;
                    if self.show_continue_hero() {
                        if self.home_focus_idx == 0 && !tiles.is_empty() {
                            self.home_focus_idx = 1;
                        } else if self.home_focus_idx >= 1 && self.home_focus_idx + cols <= tiles.len() {
                            self.home_focus_idx += cols;
                        } else if self.home_focus_idx >= 1 && self.home_focus_idx < tiles.len() {
                            self.home_focus_idx = tiles.len();
                        }
                    } else if !tiles.is_empty() {
                        if self.home_focus_idx + cols < tiles.len() {
                            self.home_focus_idx += cols;
                        } else if self.home_focus_idx + 1 < tiles.len() {
                            self.home_focus_idx = tiles.len() - 1;
                        }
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
                Activity::Reader => self.reader_nav_vertical(1),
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
                        let max_idx = self.settings_sub_row_count().saturating_sub(1);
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
                    self.clamp_home_focus();
                    let cols = self.current_home_layout().cols;
                    if self.show_continue_hero() {
                        if self.home_focus_idx >= 1 && ((self.home_focus_idx - 1) % cols) > 0 {
                            self.home_focus_idx -= 1;
                        }
                    } else if (self.home_focus_idx % cols) > 0 {
                        self.home_focus_idx -= 1;
                    }
                    Ok("Home left".into())
                }
                Activity::Media => {
                    if let Some(a) = self.media_lib.active.as_ref() {
                        if a.is_transcript_only() {
                            self.finish_player_action(Err("No active mpv playback (transcript only)".into()))
                        } else if self.media_lib.player.is_active() {
                            self.perform_player_seek(ActivePlayerOwner::Media, -1.0)
                        } else {
                            self.finish_player_action(Err("No active mpv playback".into()))
                        }
                    } else {
                        self.media_lib.tab = self.media_lib.tab.prev();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        self.perform_player_seek(ActivePlayerOwner::YouTube, -1.0)
                    } else {
                        self.youtube.tab = self.youtube.tab.prev();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                }
                Activity::Reader => self.reader_nav_horizontal(-1),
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
                Activity::Settings
                    if self.settings_page == SettingsPage::Study
                        && self.study_settings_items().get(self.settings_sub_idx).map(|r| r.kind)
                            == Some(StudySettingKind::SyncServer) =>
                {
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
                Activity::Settings if self.settings_page == SettingsPage::Display => {
                    match self.display_settings_items().get(self.settings_sub_idx).map(|r| r.kind) {
                        Some(DisplaySettingKind::AccentColor) => {
                            self.accent_color = self.accent_color.prev();
                            self.save_settings();
                            Ok(format!("Accent: {}", self.accent_color.label()))
                        }
                        Some(DisplaySettingKind::Brightness) => {
                            self.brightness_pct = self.brightness_pct.saturating_sub(5).max(5);
                            let _ = self.power_control().set_backlight_pct(self.brightness_pct);
                            self.save_settings();
                            Ok(format!("Brightness {}%", self.brightness_pct))
                        }
                        Some(DisplaySettingKind::DisplayTimeout) => {
                            self.display_timeout_mins =
                                step_display_timeout_mins(self.display_timeout_mins, -1);
                            self.save_settings();
                            Ok(format!(
                                "Screen timeout: {}",
                                display_timeout_label(self.display_timeout_mins)
                            ))
                        }
                        _ => Ok("Left".into()),
                    }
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
                    self.clamp_home_focus();
                    let tiles = self.registry.home_tiles();
                    let cols = self.current_home_layout().cols;
                    if self.show_continue_hero() {
                        if self.home_focus_idx >= 1
                            && ((self.home_focus_idx - 1) % cols) + 1 < cols
                            && self.home_focus_idx < tiles.len()
                        {
                            self.home_focus_idx += 1;
                        }
                    } else if (self.home_focus_idx % cols) + 1 < cols
                        && self.home_focus_idx + 1 < tiles.len()
                    {
                        self.home_focus_idx += 1;
                    }
                    Ok("Home right".into())
                }
                Activity::Media => {
                    if let Some(a) = self.media_lib.active.as_ref() {
                        if a.is_transcript_only() {
                            self.finish_player_action(Err("No active mpv playback (transcript only)".into()))
                        } else if self.media_lib.player.is_active() {
                            self.perform_player_seek(ActivePlayerOwner::Media, 1.0)
                        } else {
                            self.finish_player_action(Err("No active mpv playback".into()))
                        }
                    } else {
                        self.media_lib.tab = self.media_lib.tab.next();
                        self.media_lib.refresh();
                        Ok(format!("Media: {}", self.media_lib.tab.label()))
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        self.perform_player_seek(ActivePlayerOwner::YouTube, 1.0)
                    } else {
                        self.youtube.tab = self.youtube.tab.next();
                        self.youtube.selected_idx = 0;
                        if self.youtube.tab == crate::youtube::YouTubeTab::Downloads {
                            self.youtube.refresh_downloads();
                        }
                        Ok(format!("YouTube: {}", self.youtube.tab.label()))
                    }
                }
                Activity::Reader => self.reader_nav_horizontal(1),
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
                Activity::Settings
                    if self.settings_page == SettingsPage::Study
                        && self.study_settings_items().get(self.settings_sub_idx).map(|r| r.kind)
                            == Some(StudySettingKind::SyncServer) =>
                {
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
                Activity::Settings if self.settings_page == SettingsPage::Display => {
                    match self.display_settings_items().get(self.settings_sub_idx).map(|r| r.kind) {
                        Some(DisplaySettingKind::AccentColor) => {
                            self.accent_color = self.accent_color.next();
                            self.save_settings();
                            Ok(format!("Accent: {}", self.accent_color.label()))
                        }
                        Some(DisplaySettingKind::Brightness) => {
                            self.brightness_pct = (self.brightness_pct + 5).min(100);
                            let _ = self.power_control().set_backlight_pct(self.brightness_pct);
                            self.save_settings();
                            Ok(format!("Brightness {}%", self.brightness_pct))
                        }
                        Some(DisplaySettingKind::DisplayTimeout) => {
                            self.display_timeout_mins =
                                step_display_timeout_mins(self.display_timeout_mins, 1);
                            self.save_settings();
                            Ok(format!(
                                "Screen timeout: {}",
                                display_timeout_label(self.display_timeout_mins)
                            ))
                        }
                        _ => Ok("Right".into()),
                    }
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
                    self.clamp_home_focus();
                    if self.show_continue_hero() && self.home_focus_idx == 0 {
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
                        let tile_idx = if self.show_continue_hero() {
                            self.home_focus_idx.saturating_sub(1)
                        } else {
                            self.home_focus_idx
                        };
                        match tiles.get(tile_idx).copied() {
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
                    if let Some(a) = self.media_lib.active.as_ref() {
                        let res = if a.is_transcript_only() {
                            Err("Transcript only — no active playback".into())
                        } else {
                            self.media_lib
                                .player
                                .toggle_pause()
                                .map(|paused| if paused { "Paused".into() } else { "Playing".into() })
                        };
                        self.finish_player_action(res)
                    } else {
                        let res = self.media_lib.open_selected(self.audio_output);
                        self.finish_player_action(res)
                    }
                }
                Activity::YouTube => {
                    if self.youtube.player.is_active() {
                        let res = self
                            .youtube
                            .player
                            .toggle_pause()
                            .map(|p| if p { "YouTube paused".into() } else { "YouTube playing".into() });
                        self.finish_player_action(res)
                    } else {
                        match self.youtube.tab {
                            crate::youtube::YouTubeTab::Search => {
                                if self.youtube.selected_idx == 0 {
                                    self.open_youtube_search_osk()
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
                                self.youtube.clamp_selection();
                                let action = self
                                    .youtube
                                    .account_rows()
                                    .get(self.youtube.selected_idx)
                                    .map(|r| r.action);
                                match action {
                                    Some(crate::youtube::YouTubeAccountAction::ImportLocalCookies) => {
                                        match crate::inbox::resolve_staged_youtube_cookie_file(&self.col_dir) {
                                            crate::inbox::StagedCookieLookup::Unique(staged_path) => {
                                                if self.youtube.has_local_cookies() {
                                                    match crate::inbox::StagedFileFingerprint::capture(
                                                        &self.col_dir,
                                                        &staged_path,
                                                        crate::youtube::MAX_COOKIES_BYTES,
                                                    ) {
                                                        Ok(fp) => {
                                                            self.pending_youtube_account_confirm =
                                                                Some(YouTubeAccountConfirm::Replace(fp));
                                                            self.overlay = Overlay::YouTubeAccountConfirm;
                                                            self.overlay_idx = 0; // Cancel-first
                                                            Ok("Confirm replacing local cookies".into())
                                                        }
                                                        Err(e) => {
                                                            self.toast = Some(e.clone());
                                                            Err(e)
                                                        }
                                                    }
                                                } else {
                                                    let res = self.youtube.import_cookies_from_file(&staged_path);
                                                    self.inbox_ui.refresh();
                                                    self.youtube.clamp_selection();
                                                    match res {
                                                        Ok(cnt) => {
                                                            let msg = format!(
                                                                "Saved {cnt} local YouTube cookies privately (0600, unverified)"
                                                            );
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
                                            crate::inbox::StagedCookieLookup::None => {
                                                let msg = "No staged cookie file in /data/study/Inbox".to_string();
                                                self.toast = Some(msg.clone());
                                                Err(msg)
                                            }
                                            crate::inbox::StagedCookieLookup::Ambiguous(names) => {
                                                let msg = format!(
                                                    "Multiple staged cookie files ({}); leave only one",
                                                    names.join(", ")
                                                );
                                                self.toast = Some(msg.clone());
                                                Err(msg)
                                            }
                                        }
                                    }
                                    Some(crate::youtube::YouTubeAccountAction::LoadHomeFeed) => {
                                        self.youtube.tab = crate::youtube::YouTubeTab::Home;
                                        self.youtube.selected_idx = 0;
                                        let res = self.youtube.start_fetch_feed_async(crate::youtube::YouTubeTab::Home);
                                        match &res {
                                            Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                        }
                                        res
                                    }
                                    Some(crate::youtube::YouTubeAccountAction::DeleteLocalCookies) => {
                                        if self.youtube.has_local_cookies() {
                                            self.pending_youtube_account_confirm =
                                                Some(YouTubeAccountConfirm::Delete);
                                            self.overlay = Overlay::YouTubeAccountConfirm;
                                            self.overlay_idx = 0; // Cancel-first
                                            Ok("Confirm deleting local cookies".into())
                                        } else {
                                            let msg = "No local cookies to delete".to_string();
                                            self.toast = Some(msg.clone());
                                            Err(msg)
                                        }
                                    }
                                    None => Err("No account action selected".into()),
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
                                if self.youtube.downloads.is_empty() {
                                    self.open_youtube_search_osk()
                                } else {
                                    let res = self.youtube.start_play_selected_async(false, self.audio_output);
                                    match &res {
                                        Ok(m) | Err(m) => self.toast = Some(m.clone()),
                                    }
                                    res
                                }
                            }
                        }
                    }
                }
                Activity::Notebooks => {
                    if let Some((msg, save_err)) = self.notebooks_lib.confirm_active_quiz() {
                        if let Some(err) = save_err {
                            self.toast = Some(format!("Warning: quiz progress not saved ({err})"));
                        }
                        return Ok(msg);
                    }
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
                        Some(crate::study_modules_ui::ActiveNotebook::Quiz { .. }) => {
                            Ok("No choice".into())
                        }
                        None => {
                            let res = self.notebooks_lib.open_selected();
                            match &res {
                                Ok(msg) if self.notebooks_lib.active_import_warning().is_some() => {
                                    self.toast = Some(msg.clone());
                                }
                                Err(e) => {
                                    self.toast = Some(e.clone());
                                }
                                Ok(_) => {}
                            }
                            res
                        }
                    }
                }
                Activity::Reader => {
                    if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, col_idx, .. }) = &self.reader_lib.active {
                        let val = if doc.rows.is_empty() {
                            doc.header_label(*col_idx)
                        } else {
                            let raw = doc.cell(*row_idx, *col_idx);
                            if raw.is_empty() {
                                format!("R{} C{}: (empty)", *row_idx + 1, *col_idx + 1)
                            } else {
                                raw.to_string()
                            }
                        };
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
                        if item.route == crate::inbox::InboxRoute::YouTubeCookies
                            || crate::inbox::is_youtube_cookie_filename(&item.file_name)
                            || crate::inbox::is_youtube_cookie_path(&item.staged_path)
                        {
                            let msg = "Cookie files are never imported through Inbox — use YouTube -> Account"
                                .to_string();
                            self.toast = Some(msg.clone());
                            return Err(msg);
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
                            self.transition_activity(Activity::AnkiReview);
                            self.refresh_active_deck_options();
                            self.refresh_current_card()?;
                            Ok(format!("Selected deck '{}'", row.name))
                        }
                    } else if let Some((did, name)) = self.decks.get(self.selected_deck_idx).cloned() {
                        self.backend.select_deck(did)?;
                        self.transition_activity(Activity::AnkiReview);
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
                        if crate::inbox::is_youtube_cookie_filename(&ent.name)
                            || crate::inbox::is_youtube_cookie_path(&ent.path)
                        {
                            let msg = "Cookie files cannot be opened in Files — use YouTube -> Account"
                                .to_string();
                            self.toast = Some(msg.clone());
                            return Err(msg);
                        }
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
                    SettingsPage::Display => {
                        match self.display_settings_items().get(self.settings_sub_idx).map(|r| r.kind) {
                            Some(DisplaySettingKind::Theme) => {
                                self.theme_mode = self.theme_mode.toggle();
                                self.save_settings();
                                Ok(format!("Theme: {}", self.theme_mode.label()))
                            }
                            Some(DisplaySettingKind::AccentColor) => {
                                self.accent_color = self.accent_color.next();
                                self.save_settings();
                                Ok(format!("Accent: {}", self.accent_color.label()))
                            }
                            Some(DisplaySettingKind::TextScale) => {
                                self.text_scale = self.text_scale.next();
                                self.save_settings();
                                Ok(format!("Text size: {}", self.text_scale.label()))
                            }
                            Some(DisplaySettingKind::Brightness) => {
                                self.brightness_pct = if self.brightness_pct >= 95 { 25 } else { (self.brightness_pct + 15).min(100) };
                                let _ = self.power_control().set_backlight_pct(self.brightness_pct);
                                self.save_settings();
                                Ok(format!("Brightness {}%", self.brightness_pct))
                            }
                            Some(DisplaySettingKind::Motion) => {
                                self.motion_policy = self.motion_policy.next();
                                self.save_settings();
                                Ok(format!("Motion: {}", self.motion_policy.label()))
                            }
                            Some(DisplaySettingKind::DisplayTimeout) => {
                                self.display_timeout_mins =
                                    step_display_timeout_mins(self.display_timeout_mins, 1);
                                self.save_settings();
                                Ok(format!(
                                    "Screen timeout: {}",
                                    display_timeout_label(self.display_timeout_mins)
                                ))
                            }
                            None => Ok("".into()),
                        }
                    }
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
                            self.refresh_saved_wifi_ssids();
                            self.settings_page = SettingsPage::SavedWifi;
                            self.settings_sub_idx = 0;
                            Ok(format!("Inspecting {} saved Wi-Fi networks", self.saved_wifi_ssids.len()))
                        }
                        3 => Ok("USB-C Gadget active at 10.66.0.1".into()),
                        _ => Ok("Tailscale: offline / on-demand".into()),
                    },
                    SettingsPage::SavedWifi => {
                        if self.saved_wifi_ssids.is_empty() {
                            Ok("No saved Wi-Fi networks".into())
                        } else if let Some(ssid) = self.saved_wifi_ssids.get(self.settings_sub_idx).cloned() {
                            self.pending_forget_wifi = Some(WifiForgetTarget::Single(ssid.clone()));
                            self.overlay = Overlay::ForgetWifiConfirm;
                            self.overlay_idx = 0; // Cancel by default
                            Ok(format!("Confirm forget Wi-Fi '{ssid}'"))
                        } else if self.saved_wifi_ssids.len() >= 2
                            && self.settings_sub_idx == self.saved_wifi_ssids.len()
                        {
                            self.pending_forget_wifi =
                                Some(WifiForgetTarget::All(self.saved_wifi_ssids.clone()));
                            self.overlay = Overlay::ForgetWifiConfirm;
                            self.overlay_idx = 0; // Cancel by default
                            Ok("Confirm forget all saved Wi-Fi networks".into())
                        } else {
                            Ok("No Wi-Fi network selected".into())
                        }
                    }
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
                    SettingsPage::Study => {
                        match self.study_settings_items().get(self.settings_sub_idx).map(|r| r.kind) {
                            Some(StudySettingKind::SyncNow) => self.trigger_anki_sync(),
                            Some(StudySettingKind::ForceOneWaySync) => {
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
                            Some(StudySettingKind::SyncAccount) => {
                                self.osk = Some(crate::osk::OskState::new(
                                    "AnkiWeb / Sync Username",
                                    crate::osk::OskPurpose::AnkiSyncUser,
                                    &self.sync_cfg.username,
                                    false,
                                ));
                                self.overlay = Overlay::Osk;
                                Ok("Sign in to Anki sync".into())
                            }
                            Some(StudySettingKind::SyncServer) => {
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
                            Some(StudySettingKind::DeckOptions) => {
                                let did = self.deck_rows.get(self.selected_deck_idx).map(|r| r.deck_id)
                                    .or_else(|| self.decks.first().map(|(id, _)| *id))
                                    .unwrap_or(DeckId(1));
                                self.open_deck_options_for(did, Activity::Settings)
                            }
                            Some(StudySettingKind::ImportInboxApkg) => {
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
                            Some(StudySettingKind::ExportBackup) => {
                                let exports = self.files.root_dir.join("Exports");
                                let out = exports.join(format!("gnosis_backup_{}.apkg", self.effective_wall_secs()));
                                let n = self.backend.export_apkg_with_scheduling(&out, None)?;
                                let msg = format!("Exported {n} notes to /data/study/Exports");
                                self.toast = Some(msg.clone());
                                Ok(msg)
                            }
                            Some(StudySettingKind::SignOutSync) => {
                                ultrax_sync::SyncAccountConfig::clear(&self.sync_cfg_path);
                                self.sync_cfg = ultrax_sync::SyncAccountConfig::default();
                                self.anki_sync_user.clear();
                                self.save_settings();
                                self.toast = Some("Signed out of Anki sync".into());
                                Ok("Signed out".into())
                            }
                            None => Ok("No study setting selected".into()),
                        }
                    }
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
                                    self.clamp_home_focus();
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
                        self.transition_activity(Activity::DeckSelect);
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
                if self.media_lib.active.is_some() {
                    let transcript_only = self
                        .media_lib
                        .active
                        .as_ref()
                        .map(|a| a.is_transcript_only())
                        .unwrap_or(false);
                    if transcript_only {
                        if let Some(a) = self.media_lib.active.as_mut() {
                            let max_idx = a.transcript.cues.len().saturating_sub(1);
                            match g {
                                StudyGrade::Again => {
                                    a.cue_idx = a.cue_idx.saturating_sub(5);
                                    Ok("Transcript page up".into())
                                }
                                StudyGrade::Easy => {
                                    a.cue_idx = (a.cue_idx + 5).min(max_idx);
                                    Ok("Transcript page down".into())
                                }
                                _ => Ok("Use Up/Down or L1/R1 to scroll cues".into()),
                            }
                        } else {
                            Ok("".into())
                        }
                    } else {
                        let delta = match g {
                            StudyGrade::Again => -60.0,
                            StudyGrade::Hard => -10.0,
                            StudyGrade::Good => 10.0,
                            StudyGrade::Easy => 60.0,
                        };
                        self.perform_player_seek(ActivePlayerOwner::Media, delta)
                    }
                } else {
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
                match g {
                    StudyGrade::Again => self.reader_page(-1),
                    StudyGrade::Easy => self.reader_page(1),
                    _ => Ok("Reader page".into()),
                }
            }
            AppAction::Grade(g) if self.activity == Activity::YouTube && self.overlay == Overlay::None => {
                if self.youtube.player.is_active() {
                    let delta = match g {
                        StudyGrade::Again => -60.0,
                        StudyGrade::Hard => -10.0,
                        StudyGrade::Good => 10.0,
                        StudyGrade::Easy => 60.0,
                    };
                    self.perform_player_seek(ActivePlayerOwner::YouTube, delta)
                } else {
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
            }
            AppAction::Grade(g) => {
                if self.activity != Activity::AnkiReview || self.overlay != Overlay::None {
                    return Err("Grading is only allowed while actively reviewing a card".into());
                }
                if self.display_state != DisplayPowerState::Active {
                    return Err("Display is not active — wake and view answer before grading".into());
                }
                if !self.collection_available {
                    return Err(self.collection_error.clone().unwrap_or_else(|| "Collection unavailable — reopen required".into()));
                }
                if !self.revealed {
                    return Err("Reveal answer before grading".into());
                }
                if !self.is_grade_eligible() {
                    return Err("Answer frame not yet presented — wait for display before grading".into());
                }
                self.disarm_grading();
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
                if self.activity == Activity::Reader && self.overlay == Overlay::None {
                    self.reader_nav_vertical(-1)
                } else {
                    self.scroll_y = (self.scroll_y - 72).max(0);
                    Ok(format!("Scroll y={}", self.scroll_y))
                }
            }
            AppAction::ScrollDown => {
                if self.activity == Activity::Reader && self.overlay == Overlay::None {
                    self.reader_nav_vertical(1)
                } else {
                    self.scroll_y = self.scroll_y.saturating_add(72);
                    Ok(format!("Scroll y={}", self.scroll_y))
                }
            }
            AppAction::PanLeft => {
                if self.activity == Activity::Reader && self.overlay == Overlay::None {
                    self.reader_nav_horizontal(-1)
                } else {
                    self.pan_x = (self.pan_x - 64).max(0);
                    Ok(format!("Pan x={}", self.pan_x))
                }
            }
            AppAction::PanRight => {
                if self.activity == Activity::Reader && self.overlay == Overlay::None {
                    self.reader_nav_horizontal(1)
                } else {
                    self.pan_x = (self.pan_x + 64).min(512);
                    Ok(format!("Pan x={}", self.pan_x))
                }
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
        let Some(card_id) = self.current_card.as_ref().map(|c| c.card_id) else {
            return Err("No active card to reveal".into());
        };
        self.disarm_grading();
        self.revealed = true;
        self.pending_grade_arm = true;
        self.presented_card_id = Some(card_id);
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

    pub fn show_continue_hero(&self) -> bool {
        self.registry.is_enabled(crate::registry::AppId::Anki)
            && !self.registry.config.privacy_hide_continue
    }

    pub fn current_home_layout(&self) -> crate::registry::HomeLayout {
        let tiles = self.registry.home_tiles();
        let show_hero = self.show_continue_hero();
        let focused_tile_idx = if show_hero {
            self.home_focus_idx.checked_sub(1)
        } else {
            Some(self.home_focus_idx)
        };
        crate::registry::compute_home_layout_for(
            self.fb.width(),
            self.fb.height(),
            tiles.len(),
            show_hero,
            self.text_scale,
            focused_tile_idx,
        )
    }

    fn clamp_home_focus(&mut self) {
        let tiles_len = self.registry.home_tiles().len();
        if self.show_continue_hero() {
            self.home_focus_idx = self.home_focus_idx.min(tiles_len);
        } else if tiles_len == 0 {
            self.home_focus_idx = 0;
        } else {
            self.home_focus_idx = self.home_focus_idx.min(tiles_len - 1);
        }
    }

    fn draw_top_status_strip(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        let compact = w < 520 || h < 360;
        let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let px = if compact { meta.px.min(16.0) } else { meta.px };
        let lh = if compact { meta.line_h.min(20.0) } else { meta.line_h };
        let margin = if compact { 10u32 } else { 48u32 };
        let y = if compact { 6i32 } else { 16i32 };
        let clip_b = if compact { 30i32 } else { 56i32 };
        let ic_sz = if compact { 16u32 } else { 24u32 };
        let wall_secs = self.effective_wall_secs();
        let tz_off = TIMEZONES.get(self.timezone_idx).map(|t| t.2).unwrap_or(0);
        let snap = TopStatusSnapshot {
            local_minute: wall_secs.saturating_add(tz_off as i64).div_euclid(60),
            battery_pct: self.last_telemetry.battery_capacity_pct,
            wifi_icon: self.current_top_status_wifi_icon(),
        };
        self.last_rendered_top_status = Some(snap);
        let (time_s, _) = format_local_clock(wall_secs, tz_off);
        let _ = self.tt.draw_text_styled(
            &mut self.fb, margin as i32, y, if compact { 110.0 } else { 160.0 }, px, lh, 400, false, TextAlign::Left,
            &time_s, pal.text_secondary, 0, clip_b,
        );
        let batt_s = match snap.battery_pct {
            Some(batt) => format!("{batt}%"),
            None => "--".to_string(),
        };
        let right_x = w.saturating_sub(margin) as i32;
        self.fb.draw_icon(&mut self.icon_cache, "battery", right_x - ic_sz as i32, y, ic_sz, Some(pal.text_secondary));
        let batt_w = if compact { 46.0 } else { 72.0 };
        let batt_x = right_x - ic_sz as i32 - 6 - batt_w as i32;
        let _ = self.tt.draw_text_styled(
            &mut self.fb, batt_x, y, batt_w, px, lh, 400, false, TextAlign::Right,
            &batt_s, pal.text_secondary, 0, clip_b,
        );
        let (net_icon, net_tint) = snap.wifi_icon.icon_and_tint(pal);
        let net_sz = if compact { 16u32 } else { 22u32 };
        self.fb.draw_icon(&mut self.icon_cache, net_icon, batt_x - net_sz as i32 - 6, y, net_sz, Some(net_tint));
    }

    fn draw_focus_box(&mut self, rect: DirtyRect, radius: f32, focused: bool, fill: [u8; 4], pal: &ThemePalette) {
        let bg = if focused { pal.focus_fill } else { fill };
        self.fb.fill_rounded_rect(rect, radius, bg);
        if focused {
            self.fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
        }
    }

    pub fn render_frame(&mut self) {
        if self.display_state == DisplayPowerState::ScreenOff {
            self.rendered_answer_token = None;
            self.osk_render_cache = None;
            self.osk_nav_only_pending = false;
            return;
        }
        if self.toast.is_none() {
            self.toast_until = None;
        } else if self.toast_until.is_none() {
            self.toast_until = Some(Instant::now() + TOAST_DURATION);
        }

        let pal = ThemePalette::for_mode_and_accent(self.theme_mode, self.accent_color);
        let w = self.fb.width();
        let h = self.fb.height();

        // Opaque fullscreen keyboard fast path: skips background activity render and
        // translucent scrim, and uses bounded 2-key redraw for pure OSK D-pad moves.
        if self.overlay == Overlay::Osk && self.osk.is_some() {
            self.rendered_answer_token = None;
            self.last_rendered_top_status = None;
            let toast_active = self.toast.is_some();
            let volume_hud_active = self.volume_hud_until.is_some();
            let can_partial = self.osk_nav_only_pending
                && !toast_active
                && !volume_hud_active
                && self
                    .osk_render_cache
                    .as_ref()
                    .zip(self.osk.as_ref())
                    .map(|(c, osk)| {
                        c.width == w
                            && c.height == h
                            && c.theme_mode == self.theme_mode
                            && c.accent_color == self.accent_color
                            && c.text_scale == self.text_scale
                            && c.shift == osk.shift
                            && c.symbols == osk.symbols
                            && c.secret == osk.secret
                            && c.masked == osk.masked
                            && c.buffer_len == osk.buffer.len()
                            && c.title == osk.title
                            && !c.toast_active
                            && !c.volume_hud_active
                    })
                    .unwrap_or(false);
            self.osk_nav_only_pending = false;

            if can_partial {
                if let (Some(cache), Some(osk)) =
                    (self.osk_render_cache.as_mut(), self.osk.as_ref())
                {
                    let prev_r = cache.row;
                    let prev_c = cache.col;
                    let next_r = osk.row;
                    let next_c = osk.col;
                    if (prev_r, prev_c) != (next_r, next_c) {
                        let lay = crate::osk::compute_osk_layout(w, h, self.text_scale);
                        render_osk_key_cell(
                            &mut self.fb,
                            &mut self.tt,
                            osk,
                            &lay,
                            prev_r,
                            prev_c,
                            false,
                            &pal,
                        );
                        render_osk_key_cell(
                            &mut self.fb,
                            &mut self.tt,
                            osk,
                            &lay,
                            next_r,
                            next_c,
                            true,
                            &pal,
                        );
                        cache.row = next_r;
                        cache.col = next_c;
                    }
                    self.osk_partial_renders = self.osk_partial_renders.saturating_add(1);
                    return;
                }
            }

            self.full_frame_renders = self.full_frame_renders.saturating_add(1);
            let lay = crate::osk::compute_osk_layout(w, h, self.text_scale);
            if let Some(osk) = self.osk.as_ref() {
                render_osk_fullscreen(&mut self.fb, &mut self.tt, osk, &lay, &pal);
                self.osk_render_cache = Some(OskRenderCache {
                    width: w,
                    height: h,
                    theme_mode: self.theme_mode,
                    accent_color: self.accent_color,
                    text_scale: self.text_scale,
                    row: osk.row,
                    col: osk.col,
                    shift: osk.shift,
                    symbols: osk.symbols,
                    secret: osk.secret,
                    masked: osk.masked,
                    buffer_len: osk.buffer.len(),
                    title: osk.title.clone(),
                    toast_active,
                    volume_hud_active,
                });
            }
            let vol_rect = self.render_volume_hud(&pal);
            self.render_toast(&pal, vol_rect, Some(&lay));
            return;
        }

        self.osk_render_cache = None;
        self.osk_nav_only_pending = false;
        self.last_rendered_top_status = None;
        self.full_frame_renders = self.full_frame_renders.saturating_add(1);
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

        // Record that a visible active answer frame was actually rendered for the current card
        // with no blocking overlay (required before mark_frame_presented() can arm grading).
        if self.activity == Activity::AnkiReview
            && self.overlay == Overlay::None
            && self.display_state == DisplayPowerState::Active
            && self.collection_available
            && self.revealed
        {
            if let Some(card) = &self.current_card {
                if self.presented_card_id == Some(card.card_id) {
                    self.rendered_answer_token = Some((card.card_id, self.col_gen));
                } else {
                    self.rendered_answer_token = None;
                }
            } else {
                self.rendered_answer_token = None;
            }
        } else {
            self.rendered_answer_token = None;
        }

        let vol_rect = self.render_volume_hud(&pal);
        self.render_toast(&pal, vol_rect, None);
    }

    fn render_volume_hud(&mut self, pal: &ThemePalette) -> Option<DirtyRect> {
        if self.volume_hud_until.is_none() {
            return None;
        }
        let w = self.fb.width();
        let meta = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let vw = 340u32.min(w.saturating_sub(32).max(w.min(160)));
        let vx = w.saturating_sub(vw) / 2;
        let vy = 16u32;
        let rect = DirtyRect { x: vx, y: vy, w: vw, h: 46 };
        self.fb.fill_rounded_rect(rect, RADIUS_LG, pal.bg_elevated);
        self.fb.stroke_rounded_rect_inset(rect, RADIUS_LG, 1.2, pal.border_strong);
        self.fb.draw_icon(&mut self.icon_cache, "volume", (vx + 16) as i32, (vy + 11) as i32, 24, Some(pal.accent_solid));
        let track = DirtyRect { x: vx + 50, y: vy + 19, w: vw.saturating_sub(176), h: 8 };
        if track.w > 0 {
            self.fb.fill_rounded_rect(track, 4.0, pal.border_subtle);
            let fw = ((track.w as f32) * (self.volume_pct as f32 / 100.0)).round() as u32;
            if fw > 0 {
                self.fb.fill_rounded_rect(DirtyRect { x: track.x, y: track.y, w: fw.min(track.w), h: 8 }, 4.0, pal.accent_solid);
            }
        }
        let lbl = format!("{}% · {}", self.volume_pct, if self.audio_output == crate::sys_tools::AudioOutput::Speaker { "SPK" } else { "AUX" });
        let _ = self.tt.draw_text_single_line(
            &mut self.fb, (vx + vw.saturating_sub(118)) as i32, (vy + 10) as i32, 104.0,
            meta.px * 0.88, meta.line_h, 600, TextAlign::Right, &lbl, pal.text_primary, vy as i32, (vy + 46) as i32,
        );
        Some(rect)
    }

    fn collect_toast_avoid_rects(
        &self,
        vol_rect: Option<DirtyRect>,
        osk_layout: Option<&crate::osk::OskLayout>,
    ) -> (Vec<ToastAvoidRect>, Option<u32>) {
        let w = self.fb.width();
        let h = self.fb.height();
        let mut avoid = Vec::new();
        let mut max_h_cap = None;

        if let Some(vr) = vol_rect {
            avoid.push(ToastAvoidRect { rect: vr, weight: 100 });
        }

        if let Some(lay) = osk_layout {
            avoid.push(ToastAvoidRect { rect: lay.field_rect, weight: 200 });
            if let Some(osk) = self.osk.as_ref() {
                if let Some(kr) = lay.key_rect(osk.row, osk.col) {
                    avoid.push(ToastAvoidRect { rect: kr, weight: 200 });
                }
            }
            avoid.push(ToastAvoidRect { rect: lay.grid_bounds(), weight: 20 });
            let top_margin = if h < 280 { 2u32 } else if h < 420 { 6u32 } else { 10u32 };
            if lay.field_rect.y > top_margin + 22 {
                max_h_cap = Some(lay.field_rect.y.saturating_sub(top_margin + 2));
            }
            return (avoid, max_h_cap);
        }

        match self.overlay {
            Overlay::None => match self.activity {
                Activity::AnkiReview => {
                    let bar_h = if h < 360 { 56u32 } else { 96u32 }.min(h);
                    avoid.push(ToastAvoidRect {
                        rect: DirtyRect { x: 0, y: h.saturating_sub(bar_h), w, h: bar_h },
                        weight: 150,
                    });
                    let top_strip = if w < 520 || h < 360 { 32u32 } else { 58u32 };
                    if h > top_strip + bar_h {
                        avoid.push(ToastAvoidRect {
                            rect: DirtyRect { x: 0, y: top_strip, w, h: h - top_strip - bar_h },
                            weight: 10,
                        });
                    }
                }
                Activity::Home => {
                    let hlay = self.current_home_layout();
                    if self.home_focus_idx == 0 && hlay.show_hero {
                        avoid.push(ToastAvoidRect { rect: hlay.hero_rect, weight: 150 });
                    }
                }
                _ => {
                    let foot_h = if h < 360 { 36u32 } else { 56u32 }.min(h);
                    avoid.push(ToastAvoidRect {
                        rect: DirtyRect { x: 0, y: h.saturating_sub(foot_h), w, h: foot_h },
                        weight: 100,
                    });
                }
            },
            Overlay::YouTubeAccountConfirm => {
                let cfg = compute_account_confirm_layout(w, h, self.text_scale);
                let focused = if self.overlay_idx == 0 { cfg.row0_rect } else { cfg.row1_rect };
                avoid.push(ToastAvoidRect { rect: focused, weight: 200 });
                avoid.push(ToastAvoidRect {
                    rect: DirtyRect {
                        x: cfg.panel.x,
                        y: cfg.source_y,
                        w: cfg.panel.w,
                        h: cfg.source_h + cfg.conseq_h,
                    },
                    weight: 50,
                });
            }
            Overlay::PlayerActions => {
                let items = self.player_actions_items();
                let has_status = match self.activity {
                    Activity::Media => !self.media_lib.player.format_osd_status(None).is_empty(),
                    Activity::YouTube => !self.youtube.player.format_osd_status(None).is_empty(),
                    _ => false,
                };
                let lay = compute_player_actions_layout(
                    w,
                    h,
                    self.text_scale,
                    items.len(),
                    has_status,
                );
                avoid.push(ToastAvoidRect {
                    rect: DirtyRect {
                        x: lay.panel.x,
                        y: lay.panel.y,
                        w: lay.panel.w,
                        h: lay.list_y.saturating_sub(lay.panel.y),
                    },
                    weight: 250,
                });
                if !items.is_empty() {
                    let clamped_idx = self.overlay_idx.min(items.len() - 1);
                    let start = if clamped_idx >= lay.max_vis {
                        clamped_idx + 1 - lay.max_vis
                    } else {
                        0
                    };
                    let vis_i = clamped_idx.saturating_sub(start);
                    let ry = lay.list_y + (vis_i as u32) * lay.row_step;
                    avoid.push(ToastAvoidRect {
                        rect: DirtyRect {
                            x: lay.panel.x + lay.inner_pad,
                            y: ry,
                            w: lay.panel.w.saturating_sub(lay.inner_pad * 2),
                            h: lay.row_h,
                        },
                        weight: 200,
                    });
                }
                avoid.push(ToastAvoidRect {
                    rect: DirtyRect {
                        x: lay.panel.x,
                        y: lay.list_y,
                        w: lay.panel.w,
                        h: lay.foot_y.saturating_sub(lay.list_y),
                    },
                    weight: 40,
                });
            }
            _ => {
                let mid_y = h / 4;
                let mid_h = h / 2;
                avoid.push(ToastAvoidRect {
                    rect: DirtyRect { x: 0, y: mid_y, w, h: mid_h },
                    weight: 50,
                });
            }
        }

        (avoid, max_h_cap)
    }

    fn render_toast(
        &mut self,
        pal: &ThemePalette,
        vol_rect: Option<DirtyRect>,
        osk_layout: Option<&crate::osk::OskLayout>,
    ) {
        if self.toast.is_none() {
            return;
        }
        let w = self.fb.width();
        let h = self.fb.height();
        let (avoid, max_h_cap) = self.collect_toast_avoid_rects(vol_rect, osk_layout);
        let tlay = {
            let Some(msg) = self.toast.as_deref() else {
                return;
            };
            let tt = &mut self.tt;
            let Some(layout) = compute_toast_layout(
                w,
                h,
                self.text_scale,
                msg,
                &avoid,
                max_h_cap,
                |px, wt, s| tt.measure_text_width(px, wt, s),
            ) else {
                return;
            };
            layout
        };

        let (bg, fg, border) = toast_colors(pal);
        let radius = RADIUS_MD.min(tlay.rect.h as f32 * 0.4);
        self.fb.fill_rounded_rect(tlay.rect, radius, bg);
        self.fb.stroke_rounded_rect_inset(tlay.rect, radius, 1.5, border);
        let text_x = (tlay.rect.x + tlay.pad_x) as i32;
        let text_w = tlay.rect.w.saturating_sub(tlay.pad_x * 2).max(16) as f32;
        let clip_top = tlay.rect.y as i32;
        let clip_bottom = (tlay.rect.y + tlay.rect.h) as i32;
        let step_y = tlay.line_h.ceil() as i32;
        let block_h = (tlay.lines.len() as i32) * step_y;
        let start_y = tlay.rect.y as i32 + ((tlay.rect.h as i32 - block_h).max(0)) / 2;
        for (i, line) in tlay.lines.iter().enumerate() {
            let ly = start_y + (i as i32) * step_y;
            let _ = self.tt.draw_text_styled(
                &mut self.fb,
                text_x,
                ly,
                text_w,
                tlay.font_px,
                tlay.line_h,
                600,
                false,
                TextAlign::Center,
                line,
                fg,
                clip_top,
                clip_bottom,
            );
        }
    }

    fn render_home(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        self.clamp_home_focus();
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let pr = TypeMetrics::for_role(TypeRole::Prompt, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        let tiles = self.registry.home_tiles();
        let lay = self.current_home_layout();
        let margin = lay.hero_rect.x;
        let avail_w = w.saturating_sub(margin.saturating_mul(2)).max(w.min(120));

        if let Some(hy) = lay.heading_y {
            let h_px = if lay.compact { (hd.px * 0.65).clamp(18.0, 28.0) } else { hd.px };
            let h_lh = if lay.compact { (hd.line_h * 0.68).clamp(22.0, 34.0) } else { hd.line_h };
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, margin as i32, hy as i32, avail_w as f32,
                h_px, h_lh, 600, TextAlign::Left,
                "Home", pal.text_primary, hy as i32, (hy + h_lh.ceil() as u32 + 4).min(h) as i32,
            );
        }

        if lay.show_hero && lay.hero_rect.w > 0 && lay.hero_rect.h > 0 {
            let hero = lay.hero_rect;
            self.draw_focus_box(hero, if lay.compact { RADIUS_MD } else { RADIUS_LG }, self.home_focus_idx == 0, pal.bg_surface, pal);
            let deck_title = self
                .current_card
                .as_ref()
                .map(|c| deck_leaf_display(&c.deck_name))
                .or_else(|| self.deck_rows.first().map(|d| deck_leaf_display(&d.name)))
                .unwrap_or_else(|| "All decks".into());
            let agg_due = self.total_collection_due();
            let due_str = format!(
                "{} new · {} learning · {} due",
                agg_due.new_count, agg_due.learning_count, agg_due.review_count
            );
            let hero_top = hero.y as i32;
            let hero_bot = (hero.y + hero.h).min(h) as i32;
            if lay.compact {
                let pad_x = 12u32;
                let text_w = hero.w.saturating_sub(pad_x * 2).max(40) as f32;
                let title_s = format!("Continue · {deck_title}");
                let l1_px = if hero.h <= 56 {
                    mt.px.min(17.0)
                } else if hero.h <= 62 {
                    (mt.px * 0.84).min(18.5)
                } else {
                    (mt.px * 0.92).min(22.0)
                };
                let l1_lh = (l1_px * 1.25).ceil();
                let l2_px = if hero.h <= 56 {
                    mt.px.min(15.0)
                } else if hero.h <= 62 {
                    (mt.px * 0.74).min(16.5)
                } else {
                    (mt.px * 0.84).min(20.0)
                };
                let l2_lh = (l2_px * 1.25).ceil();
                let (y1, y2) = if hero.h <= 62 {
                    let gap = if hero.h <= 56 { 0u32 } else { 1u32 };
                    let total_h = (l1_lh as u32) + gap + (l2_lh as u32);
                    let top = hero.y + hero.h.saturating_sub(total_h) / 2;
                    (top, top + (l1_lh as u32) + gap)
                } else {
                    let y1 = hero.y + 10;
                    (y1, (hero.y + hero.h / 2 + 2).max(y1 + l1_lh as u32))
                };
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, (hero.x + pad_x) as i32, y1 as i32, text_w,
                    l1_px, l1_lh, 600, TextAlign::Left,
                    &title_s, pal.focus_ring, hero_top, hero_bot,
                );
                if (y2 as i32) < hero_bot {
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb, (hero.x + pad_x) as i32, y2 as i32, text_w,
                        l2_px, l2_lh, 400, TextAlign::Left,
                        &due_str, pal.text_secondary, hero_top, hero_bot,
                    );
                }
            } else {
                let show_logo = hero.w >= 420 && hero.h >= 100;
                let logo_sz = hero.h.saturating_sub(36).clamp(64, 96);
                let right_reserve = if show_logo { logo_sz + 52 } else { 30 };
                let text_x = (hero.x + 30) as i32;
                let text_w = hero.w.saturating_sub(30 + right_reserve).max(120) as f32;
                let mt_lh = mt.line_h.ceil() as u32;
                let title_px = (pr.px * 0.88).min(36.0);
                let title_lh = (pr.line_h * 0.78).ceil().max(title_px * 1.15);
                let y1 = hero.y + 12;
                let y2 = y1 + mt_lh + 2;
                let y3 = (hero.y + hero.h).saturating_sub(mt_lh + 10).max(y2 + title_lh as u32);
                let ic_y = y1 + mt_lh.saturating_sub(22) / 2;
                self.fb.draw_icon(&mut self.icon_cache, "decks", text_x, ic_y as i32, 22, Some(pal.focus_ring));
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, text_x + 30, y1 as i32, (text_w - 30.0).max(80.0),
                    mt.px, mt.line_h, 600, TextAlign::Left,
                    "Continue in Anki", pal.focus_ring, hero_top, hero_bot,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, text_x, y2 as i32, text_w,
                    title_px, title_lh, 600, TextAlign::Left,
                    &deck_title, pal.text_primary, hero_top, hero_bot,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, text_x, y3 as i32, text_w,
                    mt.px, mt.line_h, 400, TextAlign::Left,
                    &due_str, pal.text_secondary, hero_top, hero_bot,
                );
                if show_logo {
                    let lx = hero.x + hero.w.saturating_sub(logo_sz + 24);
                    let ly = hero.y + hero.h.saturating_sub(logo_sz) / 2;
                    self.fb.draw_brand_logo(&mut self.icon_cache, lx as i32, ly as i32, logo_sz, pal.accent_solid);
                }
            }
        }

        if let Some(ay) = lay.apps_label_y {
            let _ = self.tt.draw_text_single_line(
                &mut self.fb, margin as i32, ay as i32, avail_w.min(300) as f32,
                lb.px, lb.line_h, 600, TextAlign::Left,
                "Apps", pal.text_primary, ay as i32, (ay + lb.line_h.ceil() as u32 + 4).min(h) as i32,
            );
        }

        for &(i, rect) in &lay.visible_tiles {
            let Some(&app_id) = tiles.get(i) else { continue };
            if rect.y >= h || rect.y < lay.grid_top_y {
                continue;
            }
            let focused = if lay.show_hero {
                self.home_focus_idx == i + 1
            } else {
                self.home_focus_idx == i
            };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let ic_tint = if focused { pal.focus_ring } else { pal.text_secondary };
            let clip_y0 = rect.y as i32;
            let clip_y1 = (rect.y + rect.h).min(h) as i32;
            if rect.h < 96 {
                let show_ic = rect.w >= 112;
                let ic_sz = if rect.h >= 54 { 22u32 } else { 18u32 };
                let lbl_px = if rect.h <= 42 { mt.px.min(16.0) } else { mt.px.min(20.0) };
                let lbl_lh = (lbl_px * 1.25).ceil();
                let lbl_y = rect.y + rect.h.saturating_sub(lbl_lh as u32) / 2;
                let lbl_x = if show_ic {
                    self.fb.draw_icon(
                        &mut self.icon_cache,
                        app_id.icon(),
                        (rect.x + 10) as i32,
                        (rect.y + rect.h.saturating_sub(ic_sz) / 2) as i32,
                        ic_sz,
                        Some(ic_tint),
                    );
                    rect.x + 10 + ic_sz + 8
                } else {
                    rect.x + 10
                };
                let lbl_w = rect.x.saturating_add(rect.w).saturating_sub(lbl_x + 8).max(24) as f32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, lbl_x as i32, lbl_y as i32, lbl_w,
                    lbl_px, lbl_lh, 600, TextAlign::Left,
                    app_id.label(), pal.text_primary, clip_y0, clip_y1,
                );
            } else {
                let ic_sz = if rect.h >= 120 { 36u32 } else { 28u32 };
                let tile_lbl_px = lb.px.min(28.0);
                let tile_lbl_lh = (tile_lbl_px * 1.25).ceil();
                let content_h = ic_sz + 10 + tile_lbl_lh as u32;
                let top_y = rect.y + rect.h.saturating_sub(content_h) / 2;
                self.fb.draw_icon(
                    &mut self.icon_cache,
                    app_id.icon(),
                    (rect.x + rect.w.saturating_sub(ic_sz) / 2) as i32,
                    top_y as i32,
                    ic_sz,
                    Some(ic_tint),
                );
                let lbl_y = top_y + ic_sz + 10;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb, (rect.x + 8) as i32, lbl_y as i32,
                    (rect.w.saturating_sub(16)) as f32,
                    tile_lbl_px, tile_lbl_lh, 600, TextAlign::Center,
                    app_id.label(), pal.text_primary, clip_y0, clip_y1,
                );
            }
        }
    }

    fn render_decks(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let lay = compute_decks_layout(w, h, self.text_scale);

        let title_h = lay.title_lh.ceil() as u32;
        let title_clip_y0 = lay.title_y as i32;
        let title_clip_y1 = lay.title_y.saturating_add(title_h).min(h) as i32;
        let title_w = self.tt.measure_text_width(lay.title_px, 600, "Decks").ceil() as u32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.title_y as i32,
            title_w.saturating_add(4).min(lay.avail_w) as f32,
            lay.title_px,
            lay.title_lh,
            600,
            TextAlign::Left,
            "Decks",
            pal.text_primary,
            title_clip_y0,
            title_clip_y1,
        );

        let (full_badge, short_badge) = if self.sync_cfg.is_signed_in() {
            if self
                .sync_cfg
                .endpoint
                .as_deref()
                .map(|e| e.contains("10.66.0.2"))
                .unwrap_or(false)
            {
                ("[Y] Actions · Laptop", "[Y] Laptop")
            } else {
                ("[Y] Actions · Sync", "[Y] Sync")
            }
        } else {
            ("[Y] Actions · Sign in", "[Y] Sign in")
        };
        let full_badge_w = self.tt.measure_text_width(lay.badge_px, 400, full_badge).ceil() as u32;
        let avail_badge_w = w
            .saturating_sub(lay.margin_x)
            .saturating_sub(lay.margin_x.saturating_add(title_w).saturating_add(12));
        let (sync_badge, badge_text_w) = if full_badge_w.saturating_add(4) <= avail_badge_w {
            (full_badge, full_badge_w)
        } else {
            let short_w = self.tt.measure_text_width(lay.badge_px, 400, short_badge).ceil() as u32;
            (short_badge, short_w)
        };
        let (icon_x_opt, badge_x, badge_w) = layout_decks_badge(
            w,
            lay.margin_x,
            title_w,
            badge_text_w,
            lay.badge_icon_sz,
            lay.badge_icon_gap,
        );
        let badge_h = lay.badge_lh.ceil() as u32;
        let badge_y = lay.title_y.saturating_add(title_h.saturating_sub(badge_h) / 2);
        let badge_clip_y0 = badge_y as i32;
        let badge_clip_y1 = badge_y.saturating_add(badge_h).min(h) as i32;
        if let Some(ix) = icon_x_opt {
            let iy = badge_y.saturating_add(badge_h.saturating_sub(lay.badge_icon_sz) / 2);
            self.fb.draw_icon(
                &mut self.icon_cache,
                "sync",
                ix as i32,
                iy as i32,
                lay.badge_icon_sz,
                Some(pal.text_secondary),
            );
        }
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            badge_x as i32,
            badge_y as i32,
            badge_w as f32,
            lay.badge_px,
            lay.badge_lh,
            400,
            TextAlign::Right,
            sync_badge,
            pal.text_secondary,
            badge_clip_y0,
            badge_clip_y1,
        );

        // Column headers
        let col_clip_y0 = lay.col_hdr_y as i32;
        let col_clip_y1 = lay
            .col_hdr_y
            .saturating_add(lay.col_hdr_lh.ceil() as u32)
            .min(h) as i32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.today_x as i32,
            lay.col_hdr_y as i32,
            lay.today_w as f32,
            lay.col_hdr_px,
            lay.col_hdr_lh,
            600,
            TextAlign::Left,
            "Today",
            pal.text_secondary,
            col_clip_y0,
            col_clip_y1,
        );
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.col_new_x as i32,
            lay.col_hdr_y as i32,
            lay.col_new_w as f32,
            lay.col_hdr_px,
            lay.col_hdr_lh,
            600,
            TextAlign::Right,
            "New",
            pal.anki_new,
            col_clip_y0,
            col_clip_y1,
        );
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.col_lrn_x as i32,
            lay.col_hdr_y as i32,
            lay.col_lrn_w as f32,
            lay.col_hdr_px,
            lay.col_hdr_lh,
            600,
            TextAlign::Right,
            "Learn",
            pal.anki_learn,
            col_clip_y0,
            col_clip_y1,
        );
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.col_rev_x as i32,
            lay.col_hdr_y as i32,
            lay.col_rev_w as f32,
            lay.col_hdr_px,
            lay.col_hdr_lh,
            600,
            TextAlign::Right,
            "Review",
            pal.anki_review,
            col_clip_y0,
            col_clip_y1,
        );

        // Deck rows (windowed around clamped selected_deck_idx via shared helper)
        let total_rows = self.deck_rows.len();
        let clamped_deck_idx = self.selected_deck_idx.min(total_rows.saturating_sub(1));
        let (start, end) = compute_visible_window(total_rows, clamped_deck_idx, lay.max_visible);
        let row_radius = RADIUS_MD.min(lay.row_h as f32 * 0.35);
        let icon_y_off = lay.row_h.saturating_sub(lay.icon_sz) / 2;
        let name_y_off = lay.row_h.saturating_sub(lay.row_lh.ceil() as u32) / 2;
        let count_y_off = lay.row_h.saturating_sub(lay.count_lh.ceil() as u32) / 2;
        let mut y = lay.list_y;
        for i in start..end {
            let row = self.deck_rows[i].clone();
            let focused = i == clamped_deck_idx;
            let rect = DirtyRect { x: lay.margin_x, y, w: lay.avail_w, h: lay.row_h };
            self.draw_focus_box(rect, row_radius, focused, pal.bg_canvas, pal);
            let (icon_x, name_x, name_w) = lay.row_name_geometry(row.level);
            let ic = if row.has_children {
                if row.collapsed { "right" } else { "down" }
            } else {
                "card"
            };
            self.fb.draw_icon(
                &mut self.icon_cache,
                ic,
                icon_x as i32,
                (y + icon_y_off) as i32,
                lay.icon_sz,
                Some(pal.text_secondary),
            );
            let clip_y0 = y as i32;
            let clip_y1 = (y + lay.row_h).min(lay.list_bottom) as i32;
            let row_name = normalize_deck_name_display(&row.name);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                name_x as i32,
                (y + name_y_off) as i32,
                name_w as f32,
                lay.row_px,
                lay.row_lh,
                if row.has_children { 600 } else { 400 },
                TextAlign::Left,
                &row_name,
                pal.text_primary,
                clip_y0,
                clip_y1,
            );
            let count_y = (y + count_y_off) as i32;
            let new_s = row.new_count.to_string();
            let lrn_s = row.learn_count.to_string();
            let rev_s = row.review_count.to_string();
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.col_new_x as i32,
                count_y,
                lay.col_new_w as f32,
                lay.count_px,
                lay.count_lh,
                400,
                TextAlign::Right,
                &new_s,
                pal.anki_new,
                clip_y0,
                clip_y1,
            );
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.col_lrn_x as i32,
                count_y,
                lay.col_lrn_w as f32,
                lay.count_px,
                lay.count_lh,
                400,
                TextAlign::Right,
                &lrn_s,
                pal.anki_learn,
                clip_y0,
                clip_y1,
            );
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.col_rev_x as i32,
                count_y,
                lay.col_rev_w as f32,
                lay.count_px,
                lay.count_lh,
                400,
                TextAlign::Right,
                &rev_s,
                pal.anki_review,
                clip_y0,
                clip_y1,
            );
            y = y.saturating_add(lay.row_step);
        }

        // Daily goal footer progress bar
        let rev_today = self.cached_stats.reviews_today;
        let goal = self.cached_stats.daily_goal.max(1);
        let goal_clip_y0 = lay.goal_y as i32;
        let goal_clip_y1 = lay
            .goal_y
            .saturating_add(lay.goal_lh.ceil() as u32)
            .min(h) as i32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.goal_y as i32,
            lay.goal_left_w as f32,
            lay.goal_px,
            lay.goal_lh,
            400,
            TextAlign::Left,
            "Daily goal",
            pal.text_secondary,
            goal_clip_y0,
            goal_clip_y1,
        );
        let goal_s = format!("{rev_today} of {goal} reviews");
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.goal_right_x as i32,
            lay.goal_y as i32,
            lay.goal_right_w as f32,
            lay.goal_px,
            lay.goal_lh,
            400,
            TextAlign::Right,
            &goal_s,
            pal.text_secondary,
            goal_clip_y0,
            goal_clip_y1,
        );
        let bar_radius = (lay.bar_h as f32) * 0.5;
        self.fb.fill_rounded_rect(
            DirtyRect { x: lay.margin_x, y: lay.bar_y, w: lay.avail_w, h: lay.bar_h },
            bar_radius,
            pal.border_subtle,
        );
        let fill_w = ((lay.avail_w as f32) * (rev_today as f32 / goal as f32).clamp(0.0, 1.0)).round() as u32;
        if fill_w > 0 {
            self.fb.fill_rounded_rect(
                DirtyRect { x: lay.margin_x, y: lay.bar_y, w: fill_w.min(lay.avail_w), h: lay.bar_h },
                bar_radius,
                pal.accent_solid,
            );
        }
    }

    fn render_anki_review(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();

        // Session complete / empty state
        if self.current_card.is_none() {
            let lay = compute_empty_review_layout(w, h, self.text_scale);
            self.fb.draw_icon(
                &mut self.icon_cache,
                "check",
                lay.icon_x as i32,
                lay.icon_y as i32,
                lay.icon_sz,
                Some(pal.status_ok),
            );
            let title_px = fit_single_line_px(
                &mut self.tt,
                lay.content_w as f32,
                lay.title_px,
                14.0,
                600,
                "Session complete",
            );
            let title_lh = (title_px * 1.20).ceil();
            let title_y = lay.title_y + lay.title_h.saturating_sub(title_lh as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.content_x as i32,
                title_y as i32,
                lay.content_w as f32,
                title_px,
                title_lh,
                600,
                TextAlign::Center,
                "Session complete",
                pal.text_primary,
                0,
                h as i32,
            );
            let reviews_s = self.cached_stats.reviews_today.to_string();
            let study_s = format!("{} min", self.cached_stats.study_mins_today);
            let retention_s = self
                .cached_stats
                .retention_pct
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| "--".into());
            let cols = [
                (reviews_s.as_str(), "Reviews"),
                (study_s.as_str(), "Study time"),
                (retention_s.as_str(), "Retention"),
            ];
            let mut val_px = lay.val_px;
            let mut cap_px = lay.cap_px;
            for (val, cap) in &cols {
                val_px = fit_single_line_px(&mut self.tt, lay.col_w as f32, val_px, 11.0, 600, val);
                cap_px = fit_single_line_px(&mut self.tt, lay.col_w as f32, cap_px, 9.5, 400, cap);
            }
            let val_lh = (val_px * 1.20).ceil();
            let cap_lh = (cap_px * 1.22).ceil();
            let val_y = lay.val_y + lay.val_h.saturating_sub(val_lh as u32) / 2;
            let cap_y = lay.cap_y + lay.cap_h.saturating_sub(cap_lh as u32) / 2;
            for (i, (val, cap)) in cols.iter().enumerate() {
                let cx = lay.col_x[i] as i32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    cx,
                    val_y as i32,
                    lay.col_w as f32,
                    val_px,
                    val_lh,
                    600,
                    TextAlign::Center,
                    val,
                    pal.text_primary,
                    0,
                    h as i32,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    cx,
                    cap_y as i32,
                    lay.col_w as f32,
                    cap_px,
                    cap_lh,
                    400,
                    TextAlign::Center,
                    cap,
                    pal.text_secondary,
                    0,
                    h as i32,
                );
            }
            self.draw_focus_box(lay.btn_rect, RADIUS_MD, true, pal.focus_fill, pal);
            let btn_inner_w = lay.btn_rect.w.saturating_sub(16).max(40);
            let btn_px = fit_single_line_px(
                &mut self.tt,
                btn_inner_w as f32,
                lay.btn_px,
                12.0,
                600,
                "Back to decks",
            );
            let btn_lh = (btn_px * 1.20).ceil();
            let btn_text_y = lay.btn_rect.y + lay.btn_rect.h.saturating_sub(btn_lh as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                (lay.btn_rect.x + 8) as i32,
                btn_text_y as i32,
                btn_inner_w as f32,
                btn_px,
                btn_lh,
                600,
                TextAlign::Center,
                "Back to decks",
                pal.text_primary,
                lay.btn_rect.y as i32,
                (lay.btn_rect.y + lay.btn_rect.h).min(h) as i32,
            );
            return;
        }

        let Some(card) = self.current_card.as_ref() else {
            return;
        };

        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let tiny = w <= 360 || h <= 260;
        let compact = !tiny && (w < 640 || h < 520);
        let has_flag = card.flag >= 1 && card.flag <= 7;
        let show_timer = self
            .active_deck_options
            .as_ref()
            .map(|o| o.show_timer)
            .unwrap_or(false);
        let stop_timer_on_answer = self
            .active_deck_options
            .as_ref()
            .map(|o| o.stop_timer_on_answer)
            .unwrap_or(false);

        let flag_r = if tiny { 4.5f32 } else if compact { 5.5f32 } else { 6.0f32 };
        let flag_cx = (w.saturating_sub(if tiny { 8 } else if compact { 12 } else { 20 })) as f32;
        let top_pad_x = if tiny { 8u32 } else if compact { 16u32 } else { 36u32 };
        let right_edge = if has_flag {
            w.saturating_sub(top_pad_x.max(if tiny { 16 } else if compact { 24 } else { 36 }))
        } else {
            w.saturating_sub(top_pad_x)
        };

        // Precompute revealed dock layout (including single-line vs separate-line interval fit)
        // before rendering the card document so `vp_bot` always keeps the active lesson clear.
        let revealed_dock = if self.revealed {
            let mut dock = compute_review_dock_layout(w, h, self.text_scale, false);
            if !dock.separate_interval {
                let names = ["Again", "Hard", "Good", "Easy"];
                let needs_split = names.iter().enumerate().any(|(i, name)| {
                    let ivl = card.interval_labels[i].trim();
                    let combined = if ivl.is_empty() {
                        (*name).to_string()
                    } else {
                        format!("{name} · {ivl}")
                    };
                    self.tt.measure_text_width(dock.name_px, 600, &combined) > dock.text_w as f32
                });
                if needs_split {
                    dock = compute_review_dock_layout(w, h, self.text_scale, true);
                }
            }
            Some(dock)
        } else {
            None
        };

        // Question state shows whisper-quiet top strip; Answer state hides it for maximum reading area
        let top_bar_h = if tiny { 28u32 } else if compact { 36u32 } else { 44u32 };
        let mut timer_right_x = right_edge;
        let vp_top = if !self.revealed {
            let meta_px = if tiny {
                (mt.px * 0.58).clamp(11.5, 14.0)
            } else if compact {
                (mt.px * 0.74).clamp(14.0, 18.0)
            } else {
                mt.px.clamp(18.0, 24.0)
            };
            let meta_lh = (meta_px * 1.20).ceil();
            let text_y = top_bar_h.saturating_sub(meta_lh as u32) / 2;
            let icon_sz = if tiny { 16u32 } else if compact { 18u32 } else { 22u32 };
            let icon_y = top_bar_h.saturating_sub(icon_sz) / 2;
            self.fb.draw_icon(
                &mut self.icon_cache,
                "decks",
                top_pad_x as i32,
                icon_y as i32,
                icon_sz,
                Some(pal.text_secondary),
            );

            // Right-aligned New · Learn · Review counts sized to actual digits
            let r_s = self.cached_due.review_count.to_string();
            let l_s = self.cached_due.learning_count.to_string();
            let n_s = self.cached_due.new_count.to_string();
            let r_w = self.tt.measure_text_width(meta_px, 400, &r_s).ceil() as u32 + 4;
            let l_w = self.tt.measure_text_width(meta_px, 400, &l_s).ceil() as u32 + 4;
            let n_w = self.tt.measure_text_width(meta_px, 400, &n_s).ceil() as u32 + 4;
            let sep_w = self.tt.measure_text_width(meta_px, 400, "·").ceil() as u32 + 6;
            let r_x = right_edge.saturating_sub(r_w);
            let sep2_x = r_x.saturating_sub(sep_w);
            let l_x = sep2_x.saturating_sub(l_w);
            let sep1_x = l_x.saturating_sub(sep_w);
            let n_x = sep1_x.saturating_sub(n_w);
            let clip_bot = top_bar_h as i32;
            let _ = self.tt.draw_text_single_line(&mut self.fb, r_x as i32, text_y as i32, r_w as f32, meta_px, meta_lh, 400, TextAlign::Right, &r_s, pal.anki_review, 0, clip_bot);
            let _ = self.tt.draw_text_single_line(&mut self.fb, sep2_x as i32, text_y as i32, sep_w as f32, meta_px, meta_lh, 400, TextAlign::Center, "·", pal.text_muted, 0, clip_bot);
            let _ = self.tt.draw_text_single_line(&mut self.fb, l_x as i32, text_y as i32, l_w as f32, meta_px, meta_lh, 400, TextAlign::Right, &l_s, pal.anki_learn, 0, clip_bot);
            let _ = self.tt.draw_text_single_line(&mut self.fb, sep1_x as i32, text_y as i32, sep_w as f32, meta_px, meta_lh, 400, TextAlign::Center, "·", pal.text_muted, 0, clip_bot);
            let _ = self.tt.draw_text_single_line(&mut self.fb, n_x as i32, text_y as i32, n_w as f32, meta_px, meta_lh, 400, TextAlign::Right, &n_s, pal.anki_new, 0, clip_bot);

            timer_right_x = n_x.saturating_sub(if tiny { 6 } else { 10 });
            let timer_reserve = if show_timer {
                if tiny { 56u32 } else { 78u32 }
            } else {
                0u32
            };
            let deck_x = top_pad_x + icon_sz + if tiny { 6 } else { 10 };
            let deck_right = timer_right_x.saturating_sub(timer_reserve);
            let deck_w = deck_right.saturating_sub(deck_x);
            if deck_w >= 24 {
                let short_deck = deck_leaf_display(&card.deck_name);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    deck_x as i32,
                    text_y as i32,
                    deck_w as f32,
                    meta_px,
                    meta_lh,
                    400,
                    TextAlign::Left,
                    &short_deck,
                    pal.text_secondary,
                    0,
                    clip_bot,
                );
            }
            top_bar_h as i32
        } else {
            revealed_dock.map(|d| d.vp_top).unwrap_or(16)
        };

        let cue_h = if tiny { 30u32 } else if compact { 38u32 } else { 48u32 };
        let vp_bot = if let Some(dock) = revealed_dock {
            dock.vp_bot
        } else {
            (h.saturating_sub(cue_h + 4) as i32).max(vp_top + 40)
        };

        if let Some(doc) = &self.cached_doc {
            let clamped = self.fb.render_layout_document_themed(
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
            if clamped != self.scroll_y {
                self.scroll_y = clamped;
                let clear_y = vp_top.max(0) as u32;
                let clear_h = (vp_bot.max(0) as u32).saturating_sub(clear_y);
                self.fb.fill_rect(
                    DirtyRect { x: 0, y: clear_y, w, h: clear_h },
                    pal.bg_canvas,
                );
                let _ = self.fb.render_layout_document_themed(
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
        }

        // Live answer timer pill when show_timer is enabled in Deck Options
        if show_timer {
            let secs = if self.revealed && stop_timer_on_answer {
                self.reveal_elapsed_ms.unwrap_or(0) / 1000
            } else {
                self.review_start.elapsed().as_secs() as u32
            };
            let ts = format!("{:02}:{:02}", secs / 60, secs % 60);
            let pill_w = if tiny { 50u32 } else { 72u32 };
            let pill_h = if tiny { 20u32 } else { 26u32 };
            let pill_y = if !self.revealed {
                top_bar_h.saturating_sub(pill_h) / 2
            } else if tiny {
                4u32
            } else {
                8u32
            };
            let pill_x = timer_right_x.saturating_sub(pill_w);
            let pill = DirtyRect { x: pill_x, y: pill_y, w: pill_w, h: pill_h };
            self.fb.fill_rounded_rect(pill, (pill_h as f32) * 0.5, pal.bg_surface);
            let timer_px = if tiny { 11.5f32 } else { 15.0f32 };
            let timer_lh = (timer_px * 1.20).ceil();
            let timer_ty = pill.y + pill.h.saturating_sub(timer_lh as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                pill.x as i32,
                timer_ty as i32,
                pill.w as f32,
                timer_px,
                timer_lh,
                600,
                TextAlign::Center,
                &ts,
                pal.text_secondary,
                pill.y as i32,
                (pill.y + pill.h).min(h) as i32,
            );
        }

        // Subtle corner flag dot stays visible on both Question and Answer if card is flagged
        if has_flag {
            let fc = pal.flags[(card.flag - 1) as usize];
            let flag_cy = if !self.revealed {
                (top_bar_h / 2) as f32
            } else if tiny {
                12.0f32
            } else {
                20.0f32
            };
            self.fb.fill_circle(flag_cx, flag_cy, flag_r, fc);
        }

        // Zoom badge + pan track when zoomed
        if self.zoom > 1.05 {
            let bw = if tiny { 64u32 } else { 96u32 };
            let bh = if tiny { 26u32 } else { 38u32 };
            let bm = if tiny { 12u32 } else { 36u32 };
            let badge = DirtyRect {
                x: w.saturating_sub(bw + bm),
                y: (vp_top + if tiny { 6 } else { 14 }).max(0) as u32,
                w: bw,
                h: bh,
            };
            self.fb.fill_rounded_rect(badge, (bh as f32) * 0.5, pal.bg_scrim);
            let zs = format!("{:.1}×", self.zoom);
            let z_px = if tiny { 13.0f32 } else { 18.0f32 };
            let z_lh = (z_px * 1.20).ceil();
            let z_ty = badge.y + badge.h.saturating_sub(z_lh as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                badge.x as i32,
                z_ty as i32,
                badge.w as f32,
                z_px,
                z_lh,
                600,
                TextAlign::Center,
                &zs,
                [244, 240, 230, 255],
                badge.y as i32,
                (badge.y + badge.h).min(h) as i32,
            );
            let track_m = if w < 480 { 24u32 } else { 96u32 };
            let track_y = (vp_bot - 10).max(0) as u32;
            self.fb.fill_rounded_rect(
                DirtyRect { x: track_m, y: track_y, w: w.saturating_sub(track_m.saturating_mul(2)), h: 5 },
                2.5,
                pal.accent_solid,
            );
        }

        // Bottom cue (Question) or 4-pill rear-ergonomic Rating Dock (Answer)
        if !self.revealed {
            let cue_top = h.saturating_sub(cue_h);
            let (cap_sz, cap_px, cue_px, gap) = if tiny {
                (20u32, 12.0f32, (mt.px * 0.62).clamp(12.0, 15.0), 8u32)
            } else if compact {
                (24u32, 14.0f32, (mt.px * 0.78).clamp(15.0, 19.0), 9u32)
            } else {
                (30u32, 16.0f32, mt.px.clamp(18.0, 24.0), 10u32)
            };
            let cue_lh = (cue_px * 1.20).ceil();
            let lbl_w = self.tt.measure_text_width(cue_px, 400, "Reveal").ceil() as u32 + 4;
            let total_w = cap_sz + gap + lbl_w;
            let cx = w.saturating_sub(total_w) / 2;
            let cap_rect = DirtyRect {
                x: cx,
                y: cue_top + cue_h.saturating_sub(cap_sz) / 2,
                w: cap_sz,
                h: cap_sz,
            };
            draw_review_cap(&mut self.fb, &mut self.tt, cap_rect, true, cap_px, "A", pal.btn_a_red, pal.btn_a_red);
            let lbl_y = cue_top + cue_h.saturating_sub(cue_lh as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                (cx + cap_sz + gap) as i32,
                lbl_y as i32,
                lbl_w as f32,
                cue_px,
                cue_lh,
                400,
                TextAlign::Left,
                "Reveal",
                pal.text_secondary,
                cue_top as i32,
                h as i32,
            );
        } else if let Some(dock) = revealed_dock {
            let grades = [
                ("L1", "Again", card.interval_labels[0].as_str(), pal.grade_again, pal.grade_again_bg),
                ("L2", "Hard", card.interval_labels[1].as_str(), pal.grade_hard, pal.grade_hard_bg),
                ("R2", "Good", card.interval_labels[2].as_str(), pal.grade_good, pal.grade_good_bg),
                ("R1", "Easy", card.interval_labels[3].as_str(), pal.grade_easy, pal.grade_easy_bg),
            ];
            let mut name_px = dock.name_px;
            let mut ivl_px = dock.ivl_px;
            if dock.separate_interval {
                for (_, name, ivl, _, _) in &grades {
                    name_px = fit_single_line_px(&mut self.tt, dock.text_w as f32, name_px, dock.min_name_px, 600, name);
                    let ivl = ivl.trim();
                    if !ivl.is_empty() {
                        ivl_px = fit_single_line_px(&mut self.tt, dock.text_w as f32, ivl_px, dock.min_ivl_px, 400, ivl);
                    }
                }
            }
            let name_lh = (name_px * 1.18).ceil();
            let ivl_lh = (ivl_px * 1.18).ceil();

            for (i, (cap, name, ivl, fg, bg)) in grades.iter().enumerate() {
                let pill = dock.pill_rects[i];
                let cap_rect = dock.cap_rects[i];
                self.fb.fill_rounded_rect(pill, dock.pill_radius, *bg);
                draw_review_cap(&mut self.fb, &mut self.tt, cap_rect, false, dock.cap_px, cap, *fg, *fg);
                let tx = (pill.x + dock.text_pad) as i32;
                let tw = dock.text_w as f32;
                let pill_bot = (pill.y + pill.h).min(h) as i32;
                let ivl_trimmed = ivl.trim();
                if dock.separate_interval {
                    if ivl_trimmed.is_empty() {
                        let band_top = cap_rect.y + cap_rect.h + 2;
                        let band_h = (pill.y + pill.h).saturating_sub(band_top + 2);
                        let ny = band_top + band_h.saturating_sub(name_lh as u32) / 2;
                        let _ = self.tt.draw_text_single_line(
                            &mut self.fb, tx, ny as i32, tw, name_px, name_lh, 600,
                            TextAlign::Center, name, *fg, band_top as i32, pill_bot,
                        );
                    } else {
                        let ny = dock.name_y + (dock.name_lh as u32).saturating_sub(name_lh as u32) / 2;
                        let iy = dock.ivl_y + (dock.ivl_lh as u32).saturating_sub(ivl_lh as u32) / 2;
                        let _ = self.tt.draw_text_single_line(
                            &mut self.fb, tx, ny as i32, tw, name_px, name_lh, 600,
                            TextAlign::Center, name, *fg, dock.name_y as i32, dock.ivl_y.min(pill.y + pill.h) as i32,
                        );
                        let _ = self.tt.draw_text_single_line(
                            &mut self.fb, tx, iy as i32, tw, ivl_px, ivl_lh, 400,
                            TextAlign::Center, ivl_trimmed, *fg, dock.ivl_y as i32, pill_bot,
                        );
                    }
                } else {
                    let sub = if ivl_trimmed.is_empty() {
                        (*name).to_string()
                    } else {
                        format!("{name} · {ivl_trimmed}")
                    };
                    let ny = dock.name_y + (dock.name_lh as u32).saturating_sub(name_lh as u32) / 2;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb, tx, ny as i32, tw, name_px, name_lh, 600,
                        TextAlign::Center, &sub, *fg, (cap_rect.y + cap_rect.h) as i32, pill_bot,
                    );
                }
            }
        }
    }

    fn render_stats(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let compact = w < 640 || h < 520;
        let m = if compact { if w <= 360 { 12u32 } else { 16u32 } } else { 48u32 };
        let avail_w = w.saturating_sub(m.saturating_mul(2)).max(w.min(120)).max(1);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let hd_px = if compact { (hd.px * 0.56).clamp(18.0, 26.0) } else { hd.px };
        let hd_lh = if compact { (hd_px * 1.25).ceil() } else { hd.line_h };
        let lb_px = if compact { (lb.px * 0.78).clamp(15.0, 20.0) } else { lb.px };
        let lb_lh = if compact { (lb_px * 1.25).ceil() } else { lb.line_h };
        let mt_px = if compact { (mt.px * 0.78).clamp(13.0, 18.0) } else { mt.px };
        let mt_lh = if compact { (mt_px * 1.25).ceil() } else { mt.line_h };

        let title_y = if compact { 32u32 } else { 56u32 };
        let sub_w = (avail_w * 2 / 5).min(272);
        let title_w = avail_w.saturating_sub(sub_w + 8).max(80);
        let _ = self.tt.draw_text_single_line(&mut self.fb, m as i32, title_y as i32, title_w as f32, hd_px, hd_lh, 600, TextAlign::Left, "Study stats", pal.text_primary, 0, h as i32);
        let sub_y = title_y + (hd_lh.ceil() as u32).saturating_sub(mt_lh.ceil() as u32) / 2;
        let _ = self.tt.draw_text_single_line(&mut self.fb, (m + avail_w.saturating_sub(sub_w)) as i32, sub_y as i32, sub_w as f32, mt_px, mt_lh, 400, TextAlign::Right, "All decks - Today", pal.text_secondary, 0, h as i32);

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
        let metrics_y = if compact { title_y + hd_lh.ceil() as u32 + 6 } else { 142u32 };
        let col_w = (avail_w / 3).max(40);
        let cap_y = metrics_y + if compact { hd_lh.ceil() as u32 } else { 58u32 };
        for (i, (val, cap)) in metrics.iter().enumerate() {
            let x = (m + (i as u32) * col_w) as i32;
            let cw = col_w.saturating_sub(6).max(32) as f32;
            let _ = self.tt.draw_text_single_line(&mut self.fb, x, metrics_y as i32, cw, hd_px, hd_lh, 600, TextAlign::Left, val, pal.text_primary, 0, h as i32);
            let _ = self.tt.draw_text_single_line(&mut self.fb, x, cap_y as i32, cw, mt_px, mt_lh, 400, TextAlign::Left, cap, pal.text_secondary, 0, h as i32);
        }

        let div1_y = if compact { cap_y + mt_lh.ceil() as u32 + 6 } else { 256u32 };
        if div1_y + 24 >= h {
            return;
        }
        self.fb.draw_hline(m, div1_y, avail_w, pal.border_subtle);
        let chart_lbl_y = div1_y + if compact { 6 } else { 20 };
        let _ = self.tt.draw_text_single_line(&mut self.fb, m as i32, chart_lbl_y as i32, avail_w as f32, lb_px, lb_lh, 600, TextAlign::Left, "Upcoming reviews", pal.text_primary, 0, h as i32);

        // 7-day bar chart
        let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let max_v = st.upcoming_7d.iter().copied().max().unwrap_or(1).max(1);
        let slot_w = (avail_w / 7).max(8);
        let pad = (slot_w / 5).clamp(2, 18);
        let bw = slot_w.saturating_sub(pad.saturating_mul(2)).max(4);
        let val_lbl_h = (mt_lh.ceil() as u32).clamp(14, 28);
        let bar_max_h = if compact {
            let rem = h.saturating_sub(chart_lbl_y + lb_lh.ceil() as u32 + val_lbl_h * 2 + 12);
            (rem * 45 / 100).clamp(18, 68)
        } else {
            90u32
        };
        let chart_base_y = if compact {
            (chart_lbl_y + lb_lh.ceil() as u32 + val_lbl_h + bar_max_h).min(h.saturating_sub(val_lbl_h + 6))
        } else {
            456u32
        };
        let min_bar_h = if compact { 6.0f32 } else { 12.0f32 };
        for (i, &val) in st.upcoming_7d.iter().enumerate() {
            let x = m + (i as u32) * slot_w + pad;
            let bh = ((val as f32 / max_v as f32) * (bar_max_h as f32)).round().max(min_bar_h).min(bar_max_h as f32) as u32;
            let by = chart_base_y.saturating_sub(bh);
            self.fb.fill_rounded_rect(DirtyRect { x, y: by, w: bw, h: bh }, RADIUS_SM.min((bw / 2) as f32), pal.accent_solid);
            let _ = self.tt.draw_text_single_line(&mut self.fb, x as i32, by.saturating_sub(val_lbl_h) as i32, bw as f32, mt_px * 0.88, mt_lh, 400, TextAlign::Center, &val.to_string(), pal.text_secondary, 0, h as i32);
            let _ = self.tt.draw_text_single_line(&mut self.fb, x as i32, (chart_base_y + 4) as i32, bw as f32, mt_px * 0.85, mt_lh, 400, TextAlign::Center, days[i], pal.text_secondary, 0, h as i32);
        }

        let div2_y = if compact { chart_base_y + val_lbl_h + 8 } else { 514u32 };
        if div2_y + lb_lh.ceil() as u32 + 16 >= h {
            return;
        }
        self.fb.draw_hline(m, div2_y, avail_w, pal.border_subtle);
        let hm_hdr_y = div2_y + if compact { 6 } else { 20 };
        let streak_w = (avail_w / 2).min(292);
        let hdr_w = avail_w.saturating_sub(streak_w + 8).max(60);
        let _ = self.tt.draw_text_single_line(&mut self.fb, m as i32, hm_hdr_y as i32, hdr_w as f32, lb_px, lb_lh, 600, TextAlign::Left, "Last 16 weeks", pal.text_primary, 0, h as i32);
        let streak_s = format!("{}-day streak", st.streak_days);
        let _ = self.tt.draw_text_single_line(&mut self.fb, (m + avail_w.saturating_sub(streak_w)) as i32, hm_hdr_y as i32, streak_w as f32, lb_px, lb_lh, 600, TextAlign::Right, &streak_s, pal.text_primary, 0, h as i32);

        // 16x7 heatmap (28 cols x 4 rows, scaled cleanly to available width & height)
        let hm_y = if compact { hm_hdr_y + lb_lh.ceil() as u32 + 6 } else { 582u32 };
        let avail_hm_h = h.saturating_sub(hm_y + 6);
        if avail_hm_h < 12 {
            return;
        }
        let cols = 28u32;
        let rows = 4u32;
        let step_w = (avail_w / cols).max(2);
        let step_h = (avail_hm_h / rows).max(2);
        let step = step_w.min(step_h).min(32);
        let gap = if step >= 24 { 8u32 } else if step >= 12 { 3u32 } else if step >= 6 { 1u32 } else { 0u32 };
        let cell = step.saturating_sub(gap).max(2);
        for idx in 0..112usize {
            let c = (idx as u32) % cols;
            let r = (idx as u32) / cols;
            let x = m + c * step;
            let y = hm_y + r * step;
            if x + cell > w || y + cell > h {
                continue;
            }
            let v = st.heatmap_112d[idx];
            let color = if v == 0 {
                pal.bg_surface
            } else if v < 10 {
                pal.plot_wash
            } else {
                pal.accent_solid
            };
            self.fb.fill_rounded_rect(DirtyRect { x, y, w: cell, h: cell }, if cell >= 12 { 4.0 } else { 1.0 }, color);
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
        let compact = w < 640 || h < 520;
        let tiny = w <= 360 || h <= 260;
        let strip_compact = w < 520 || h < 360;
        let margin_x = if tiny {
            10u32
        } else if compact {
            16u32
        } else {
            48u32
        };
        let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);
        let title_y = if strip_compact { 32u32 } else { 52u32 };
        let title_px = if tiny {
            (hd.px * 0.42).clamp(15.0, 18.0)
        } else if compact {
            (hd.px * 0.56).clamp(18.0, 26.0)
        } else {
            hd.px
        };
        let title_lh = if compact { (title_px * 1.25).ceil() } else { hd.line_h };
        let title_bottom = title_y.saturating_add(title_lh.ceil() as u32).min(h);
        let list_y = if compact {
            title_bottom.saturating_add(if tiny { 6 } else { 8 })
        } else {
            124u32.max(title_bottom.saturating_add(8))
        };
        let crumb = self.slides.breadcrumb();
        let fitted_crumb = {
            let tt = &mut self.tt;
            fit_breadcrumb_text(&crumb, avail_w as f32, |s| tt.measure_text_width(title_px, 600, s))
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            margin_x as i32,
            title_y as i32,
            avail_w as f32,
            title_px,
            title_lh,
            600,
            TextAlign::Left,
            &fitted_crumb,
            pal.text_primary,
            title_y as i32,
            list_y.min(h) as i32,
        );

        let bot_pad = if tiny { 8u32 } else if compact { 10u32 } else { 16u32 };
        let list_bottom = h.saturating_sub(bot_pad);
        let row_px = if tiny {
            (rw.px * 0.50).clamp(12.5, 14.5)
        } else if compact {
            (rw.px * 0.68).clamp(15.0, 19.5)
        } else {
            rw.px * 0.92
        };
        let row_lh = if compact { (row_px * 1.25).ceil() } else { rw.line_h };
        let meta_px = if tiny {
            (mt.px * 0.56).clamp(11.5, 13.0)
        } else if compact {
            (mt.px * 0.72).clamp(13.0, 16.5)
        } else {
            mt.px
        };
        let meta_lh = if compact { (meta_px * 1.25).ceil() } else { mt.line_h };

        if self.slides.entries.is_empty() {
            let empty_msg = "No PDF slides found in /data/study/Slides";
            let empty_px = if compact { row_px } else { rw.px };
            let empty_lh = if compact { row_lh } else { rw.line_h };
            let empty_y = if compact {
                let single_w = self.tt.measure_text_width(empty_px, 400, empty_msg);
                let est_lines = if single_w > avail_w as f32 { 2u32 } else { 1u32 };
                let est_h = (empty_lh.ceil() as u32).saturating_mul(est_lines);
                list_y + list_bottom.saturating_sub(list_y).saturating_sub(est_h) / 2
            } else {
                220u32.min(list_bottom.saturating_sub(empty_lh.ceil() as u32))
            };
            let _ = self.tt.draw_text_styled(
                &mut self.fb,
                margin_x as i32,
                empty_y as i32,
                avail_w as f32,
                empty_px,
                empty_lh,
                400,
                false,
                TextAlign::Center,
                empty_msg,
                pal.text_secondary,
                list_y as i32,
                list_bottom as i32,
            );
            return;
        }

        let row_h = if tiny {
            32u32
        } else if compact {
            if h <= 360 { 38u32 } else { 48u32 }
        } else {
            68u32
        };
        let row_gap = 4u32;
        let row_step = row_h + row_gap;
        let list_h = list_bottom.saturating_sub(list_y);
        let max_vis = if list_h >= row_h {
            ((list_h + row_gap) / row_step).max(1) as usize
        } else {
            1
        };
        let total = self.slides.entries.len();
        let clamped_idx = self.slides.selected_idx.min(total.saturating_sub(1));
        let (start, end) = compute_visible_window(total, clamped_idx, max_vis);
        let row_radius = RADIUS_MD.min(row_h as f32 * 0.35);
        let ic_sz = if tiny { 16u32 } else if compact { if h <= 360 { 18u32 } else { 20u32 } } else { 24u32 };
        let pad_l = if tiny { 8u32 } else if compact { 12u32 } else { 20u32 };
        let pad_r = if tiny { 8u32 } else if compact { 12u32 } else { 16u32 };
        let ic_gap = if tiny { 6u32 } else if compact { 10u32 } else { 16u32 };
        let ic_x = margin_x + pad_l;
        let name_x = ic_x + ic_sz + ic_gap;
        let right_w = if compact { ((meta_px * 5.8).ceil() as u32).clamp(52, 104) } else { 120u32 };
        let right_x = margin_x + avail_w.saturating_sub(pad_r + right_w);
        let name_w = right_x.saturating_sub(name_x + 8).max(40);
        let mut y = list_y;
        for idx in start..end {
            let ent = self.slides.entries[idx].clone();
            let focused = idx == clamped_idx;
            let rect = DirtyRect { x: margin_x, y, w: avail_w, h: row_h };
            self.draw_focus_box(rect, row_radius, focused, pal.bg_canvas, pal);
            let ic = if ent.is_dir { "decks" } else { "file" };
            self.fb.draw_icon(&mut self.icon_cache, ic, ic_x as i32, (y + row_h.saturating_sub(ic_sz) / 2) as i32, ic_sz, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
            let clip_y0 = y as i32;
            let clip_y1 = (y + row_h).min(list_bottom) as i32;
            let name_y = (y + row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
            let val_y = (y + row_h.saturating_sub(meta_lh.round() as u32) / 2) as i32;
            let disp = ent.name.strip_suffix(".pdf").or_else(|| ent.name.strip_suffix(".PDF")).unwrap_or(&ent.name);
            let _ = self.tt.draw_text_single_line(&mut self.fb, name_x as i32, name_y, name_w as f32, row_px, row_lh, 400, TextAlign::Left, disp, pal.text_primary, clip_y0, clip_y1);
            let right_lbl = if ent.is_dir {
                "Open >".to_string()
            } else {
                crate::sys_tools::format_bytes(ent.size_bytes)
            };
            let _ = self.tt.draw_text_single_line(&mut self.fb, right_x as i32, val_y, right_w as f32, meta_px, meta_lh, 400, TextAlign::Right, &right_lbl, pal.text_secondary, clip_y0, clip_y1);
            y += row_step;
        }
    }

    fn render_files(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let has_clipboard = self.files.clipboard.is_some();
        let lay = compute_files_layout(w, h, self.text_scale, has_clipboard);

        let crumb = self.files.breadcrumb();
        let fitted_crumb = {
            let tt = &mut self.tt;
            fit_breadcrumb_text(&crumb, lay.avail_w as f32, |s| {
                tt.measure_text_width(lay.crumb_px, 600, s)
            })
        };
        let crumb_clip_y0 = lay.crumb_y as i32;
        let crumb_clip_y1 = lay
            .crumb_y
            .saturating_add(lay.crumb_lh.ceil() as u32)
            .min(h) as i32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.crumb_y as i32,
            lay.avail_w as f32,
            lay.crumb_px,
            lay.crumb_lh,
            600,
            TextAlign::Left,
            &fitted_crumb,
            pal.text_primary,
            crumb_clip_y0,
            crumb_clip_y1,
        );

        if let (Some(clip), Some(banner)) = (self.files.clipboard.clone(), lay.clip_rect) {
            self.fb.fill_rounded_rect(banner, RADIUS_SM, pal.bg_surface);
            let op_s = if clip.op == crate::files::ClipboardOp::Copy {
                "Copy"
            } else {
                "Cut"
            };
            let msg = if w < 520 {
                format!("Y Paste ({op_s}): {}", clip.name)
            } else {
                format!("Clipboard ({op_s}): {} — press Y -> Paste here", clip.name)
            };
            let pad = lay.row_pad_left;
            let text_y = banner.y + banner.h.saturating_sub(lay.clip_lh.ceil() as u32) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                (banner.x + pad) as i32,
                text_y as i32,
                banner.w.saturating_sub(pad.saturating_mul(2)).max(24) as f32,
                lay.clip_px,
                lay.clip_lh,
                600,
                TextAlign::Left,
                &msg,
                pal.accent_solid,
                banner.y as i32,
                (banner.y + banner.h) as i32,
            );
        }

        if self.files.entries.is_empty() {
            let empty_h = lay.row_lh.ceil() as u32;
            let empty_y = lay.list_y
                + lay
                    .list_bottom
                    .saturating_sub(lay.list_y)
                    .saturating_sub(empty_h)
                    / 2;
            let empty_msg = if w < 420 {
                "Empty folder (Y: New / Paste)"
            } else {
                "Empty folder (press Y for New Folder / Paste)"
            };
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.margin_x as i32,
                empty_y as i32,
                lay.avail_w as f32,
                lay.row_px,
                lay.row_lh,
                400,
                TextAlign::Center,
                empty_msg,
                pal.text_secondary,
                lay.list_y as i32,
                lay.list_bottom as i32,
            );
        } else {
            let total = self.files.entries.len();
            let clamped_idx = self.files.selected_idx.min(total.saturating_sub(1));
            let (start, end) = compute_visible_window(total, clamped_idx, lay.max_visible);
            let row_radius = RADIUS_MD.min(lay.row_h as f32 * 0.35);
            let icon_x = (lay.margin_x + lay.row_pad_left) as i32;
            let icon_y_off = lay.row_h.saturating_sub(lay.icon_sz) / 2;
            let name_y_off = lay.row_h.saturating_sub(lay.row_lh.ceil() as u32) / 2;
            let val_y_off = lay.row_h.saturating_sub(lay.meta_lh.ceil() as u32) / 2;
            let mut y = lay.list_y;
            for idx in start..end {
                let ent = self.files.entries[idx].clone();
                let focused = idx == clamped_idx;
                let rect = DirtyRect {
                    x: lay.margin_x,
                    y,
                    w: lay.avail_w,
                    h: lay.row_h,
                };
                self.draw_focus_box(rect, row_radius, focused, pal.bg_canvas, pal);
                let ic = if ent.is_dir { "folder" } else { "file" };
                self.fb.draw_icon(
                    &mut self.icon_cache,
                    ic,
                    icon_x,
                    (y + icon_y_off) as i32,
                    lay.icon_sz,
                    Some(if focused {
                        pal.focus_ring
                    } else {
                        pal.text_secondary
                    }),
                );
                let clip_y0 = y as i32;
                let clip_y1 = (y + lay.row_h).min(lay.list_bottom) as i32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.name_x as i32,
                    (y + name_y_off) as i32,
                    lay.name_w as f32,
                    lay.row_px,
                    lay.row_lh,
                    400,
                    TextAlign::Left,
                    &ent.name,
                    pal.text_primary,
                    clip_y0,
                    clip_y1,
                );
                let right = if ent.is_dir {
                    "Folder >".into()
                } else {
                    crate::sys_tools::format_bytes(ent.size_bytes)
                };
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.right_x as i32,
                    (y + val_y_off) as i32,
                    lay.right_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    400,
                    TextAlign::Right,
                    &right,
                    pal.text_secondary,
                    clip_y0,
                    clip_y1,
                );
                y = y.saturating_add(lay.row_step);
            }
        }

        // Bottom storage + actions footer (two non-overlapping single-line zones)
        let foot_clip_y0 = lay.foot_y as i32;
        let foot_clip_y1 = lay.foot_y.saturating_add(lay.foot_h).min(h) as i32;
        if let Some((used, total, avail)) = crate::sys_tools::fs_usage_bytes(&self.files.root_dir) {
            let storage_s = format_files_storage_label(w, used, total, avail);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.foot_storage_x as i32,
                lay.foot_y as i32,
                lay.foot_storage_w as f32,
                lay.foot_px,
                lay.foot_lh,
                400,
                TextAlign::Left,
                &storage_s,
                pal.text_muted,
                foot_clip_y0,
                foot_clip_y1,
            );
        }
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.foot_action_x as i32,
            lay.foot_y as i32,
            lay.foot_action_w as f32,
            lay.foot_px,
            lay.foot_lh,
            400,
            TextAlign::Right,
            "Y: Actions",
            pal.text_muted,
            foot_clip_y0,
            foot_clip_y1,
        );
    }



    fn render_media(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let text_scale = self.text_scale;
        let lay = compute_browse_screen_layout(w, h, text_scale, true);
        let fb = &mut self.fb;
        let tt = &mut self.tt;
        let icons = &mut self.icon_cache;
        let media_lib = &mut self.media_lib;

        let _ = tt.draw_text_single_line(
            fb,
            lay.margin_x as i32,
            lay.hdr_y as i32,
            lay.avail_w as f32,
            lay.hdr_px,
            lay.hdr_lh,
            600,
            TextAlign::Left,
            "Media & Lectures",
            pal.text_primary,
            lay.hdr_y as i32,
            (lay.hdr_y + lay.hdr_h) as i32,
        );

        let tabs = crate::study_modules_ui::MediaTab::ALL;
        let tab_labels: [&str; 4] = [
            tabs[0].label(),
            tabs[1].label(),
            tabs[2].label(),
            tabs[3].label(),
        ];
        let active_tab_idx = tabs.iter().position(|t| *t == media_lib.tab).unwrap_or(0);
        let _ = render_tab_strip_on_fb(fb, tt, &lay, &tab_labels, active_tab_idx, false, pal);

        if let Some(a) = media_lib.active.as_ref() {
            let panel = DirtyRect {
                x: lay.margin_x,
                y: lay.content_y,
                w: lay.avail_w,
                h: lay.content_h,
            };
            fb.fill_rounded_rect(panel, lay.panel_radius, pal.bg_surface);
            fb.stroke_rounded_rect_inset(panel, lay.panel_radius, 1.0, pal.border_subtle);

            let inner_x = panel.x + lay.panel_pad_x;
            let inner_w = panel
                .w
                .saturating_sub(lay.panel_pad_x.saturating_mul(2))
                .max(16);
            let inner_bottom = (panel.y + panel.h).saturating_sub(lay.panel_pad_y);
            let mut cur_y = panel.y + lay.panel_pad_y;

            let transcript_only = a.is_transcript_only();
            let hdr_row_h = lay.row_lh.ceil() as u32;
            let hdr_clip_b = (cur_y + hdr_row_h).min(inner_bottom);
            if cur_y < inner_bottom {
                if transcript_only {
                    let count_lbl = if a.transcript.cues.is_empty() {
                        if w < 480 {
                            "0 cues".to_string()
                        } else {
                            "Transcript · 0 cues".to_string()
                        }
                    } else {
                        let pos = a.cue_idx.min(a.transcript.cues.len() - 1) + 1;
                        if w < 480 {
                            format!("{}/{}", pos, a.transcript.cues.len())
                        } else {
                            format!("Transcript · {}/{} cues", pos, a.transcript.cues.len())
                        }
                    };
                    let count_w = (tt
                        .measure_text_width(lay.meta_px, 400, &count_lbl)
                        .ceil() as u32
                        + 2)
                    .min((inner_w / 2).max(40));
                    let count_x = inner_x + inner_w.saturating_sub(count_w);
                    let count_y = cur_y + hdr_row_h.saturating_sub(lay.meta_lh.round() as u32) / 2;
                    let _ = tt.draw_text_single_line(
                        fb,
                        count_x as i32,
                        count_y as i32,
                        count_w as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        400,
                        TextAlign::Right,
                        &count_lbl,
                        pal.text_secondary,
                        cur_y as i32,
                        hdr_clip_b as i32,
                    );
                    let title_w = count_x.saturating_sub(inner_x + lay.col_gap).max(16);
                    let _ = tt.draw_text_single_line(
                        fb,
                        inner_x as i32,
                        cur_y as i32,
                        title_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        600,
                        TextAlign::Left,
                        &a.entry.title,
                        pal.text_primary,
                        cur_y as i32,
                        hdr_clip_b as i32,
                    );
                } else {
                    let hdr = media_lib.player.status_banner_text(true);
                    let _ = tt.draw_text_single_line(
                        fb,
                        inner_x as i32,
                        cur_y as i32,
                        inner_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        600,
                        TextAlign::Left,
                        &hdr,
                        pal.text_primary,
                        cur_y as i32,
                        hdr_clip_b as i32,
                    );
                }
                cur_y = (hdr_clip_b + lay.inner_gap).min(inner_bottom);
            }

            if !transcript_only {
                if let Some(note) = media_lib.player.snapshot.diag_note.as_deref() {
                    let note_h = lay.meta_lh.ceil() as u32;
                    if cur_y + note_h <= inner_bottom {
                        let note_col = match media_lib.player.snapshot.diag_state {
                            crate::mpv_ipc::PlaybackDiagState::Error
                            | crate::mpv_ipc::PlaybackDiagState::EarlyExit => pal.status_error,
                            crate::mpv_ipc::PlaybackDiagState::BufferingOrStalled => pal.anki_learn,
                            _ => pal.focus_ring,
                        };
                        let _ = tt.draw_text_single_line(
                            fb,
                            inner_x as i32,
                            cur_y as i32,
                            inner_w as f32,
                            lay.meta_px,
                            lay.meta_lh,
                            600,
                            TextAlign::Left,
                            note,
                            note_col,
                            cur_y as i32,
                            (cur_y + note_h).min(inner_bottom) as i32,
                        );
                        cur_y = (cur_y + note_h + lay.inner_gap).min(inner_bottom);
                    }
                }
            }

            let cue_avail_h = inner_bottom.saturating_sub(cur_y);
            if a.transcript.cues.is_empty() {
                if cue_avail_h >= lay.meta_lh.ceil() as u32 {
                    let empty_msg = if transcript_only {
                        "No readable cues found in this transcript file."
                    } else if lay.tiny {
                        "No matching .srt / .vtt / .json transcript found."
                    } else {
                        "No .srt / .vtt / .json transcript alongside this file. Place a matching filename.srt or .json to view synchronized captions."
                    };
                    let _ = tt.draw_text_styled(
                        fb,
                        inner_x as i32,
                        cur_y as i32,
                        inner_w as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        400,
                        false,
                        TextAlign::Left,
                        empty_msg,
                        pal.text_secondary,
                        cur_y as i32,
                        inner_bottom as i32,
                    );
                }
            } else if cue_avail_h > 0 {
                let focused_idx = a.cue_idx.min(a.transcript.cues.len() - 1);
                let cue_line_h = lay.meta_lh.ceil() as u32;
                let unfocused_h = (cue_line_h + lay.cue_pad_y.saturating_mul(2)).min(cue_avail_h);
                let cue_text_w = inner_w
                    .saturating_sub(lay.cue_pad_x.saturating_mul(2))
                    .max(16) as f32;
                let max_focus_lines = (cue_avail_h.saturating_sub(lay.cue_pad_y.saturating_mul(2))
                    / cue_line_h.max(1))
                .clamp(1, if lay.tiny { 3 } else { 4 }) as usize;
                let focused_raw = format_transcript_cue_line(&a.transcript.cues[focused_idx]);
                let focused_lines = wrap_toast_lines(&focused_raw, cue_text_w, max_focus_lines, |s| {
                    tt.measure_text_width(lay.meta_px, 600, s)
                });
                let focus_line_count = focused_lines.len().max(1) as u32;
                let focused_h = (focus_line_count
                    .saturating_mul(cue_line_h)
                    .saturating_add(lay.cue_pad_y.saturating_mul(2)))
                .min(cue_avail_h);

                let (start, end) = compute_cue_window(
                    a.transcript.cues.len(),
                    focused_idx,
                    cue_avail_h,
                    focused_h,
                    unfocused_h,
                    lay.cue_gap,
                );
                let mut y = cur_y;
                for (ci, cue) in a.transcript.cues[start..end].iter().enumerate() {
                    let abs_idx = start + ci;
                    let focused = abs_idx == focused_idx;
                    let row_h = if focused { focused_h } else { unfocused_h };
                    if y + row_h > inner_bottom {
                        break;
                    }
                    let r = DirtyRect {
                        x: inner_x,
                        y,
                        w: inner_w,
                        h: row_h,
                    };
                    draw_focus_box_on_fb(fb, r, lay.radius, focused, pal.bg_canvas, pal);
                    if focused {
                        let mut ly = y + lay.cue_pad_y;
                        for line_txt in &focused_lines {
                            if ly >= y + row_h {
                                break;
                            }
                            let line_clip_b = (ly + cue_line_h).min(y + row_h);
                            let _ = tt.draw_text_single_line(
                                fb,
                                (r.x + lay.cue_pad_x) as i32,
                                ly as i32,
                                cue_text_w,
                                lay.meta_px,
                                lay.meta_lh,
                                600,
                                TextAlign::Left,
                                line_txt,
                                pal.text_primary,
                                ly as i32,
                                line_clip_b as i32,
                            );
                            ly += cue_line_h;
                        }
                    } else {
                        let line = format_transcript_cue_line(cue);
                        let ly = y + row_h.saturating_sub(cue_line_h) / 2;
                        let _ = tt.draw_text_single_line(
                            fb,
                            (r.x + lay.cue_pad_x) as i32,
                            ly as i32,
                            cue_text_w,
                            lay.meta_px,
                            lay.meta_lh,
                            400,
                            TextAlign::Left,
                            &line,
                            pal.text_primary,
                            y as i32,
                            (y + row_h) as i32,
                        );
                    }
                    y = y.saturating_add(row_h).saturating_add(lay.cue_gap);
                }
            }

            let audio_only = a.entry.kind == "Audio" || media_lib.player.audio_only;
            let player_active = !transcript_only && media_lib.player.is_active();
            let scr_state = if media_lib.keep_screen_on_video { "ON" } else { "OFF" };
            let full_hint = if transcript_only || player_active {
                media_active_hint_with_screen_on(
                    transcript_only,
                    audio_only,
                    media_lib.keep_screen_on_video,
                )
            } else if audio_only {
                "B Back".to_string()
            } else {
                format!("Y Screen On: {scr_state} · B Back")
            };
            let med_hint = if transcript_only {
                "Up/Dn Cues · L1/R1 Page · B Back".to_string()
            } else if player_active {
                if audio_only {
                    "A Play · L/R Seek · Y Actions · B Stop".to_string()
                } else {
                    format!("A Play · Y Actions (Scr:{scr_state}) · B Stop")
                }
            } else if audio_only {
                "B Back".to_string()
            } else {
                format!("Y Scr:{scr_state} · B Back")
            };
            let short_hint = if transcript_only {
                "L1/R1 Page · B Back"
            } else if player_active {
                "A Play · Y Actions · B Stop"
            } else {
                "B Back"
            };
            draw_footer_on_fb(fb, tt, &lay, &[&full_hint, &med_hint, short_hint], pal);
            return;
        }

        if media_lib.entries.is_empty() {
            let empty_px = if lay.tiny { lay.meta_px } else { lay.row_px * 0.9 };
            let empty_lh = if lay.tiny { lay.meta_lh } else { lay.row_lh };
            let empty_msg = if lay.tiny {
                "No media yet. Add audio, video, or .srt/.json in /data/study/Lectures or Media (or Inbox)."
            } else {
                "No media found yet. Place audio, video, or .srt/.json transcripts in /data/study/Lectures or /data/study/Media (or send via Inbox -> Receive)."
            };
            let _ = tt.draw_text_styled(
                fb,
                lay.margin_x as i32,
                lay.content_y as i32,
                lay.avail_w as f32,
                empty_px,
                empty_lh,
                400,
                false,
                TextAlign::Left,
                empty_msg,
                pal.text_secondary,
                lay.content_y as i32,
                lay.content_bottom as i32,
            );
        } else {
            let max_rows = fit_row_count(lay.content_h, lay.single_row_h, lay.row_gap).max(1);
            let row_h = lay.single_row_h.min(lay.content_h);
            let focused_idx = media_lib.selected_idx.min(media_lib.entries.len() - 1);
            let (start, end) =
                compute_visible_window(media_lib.entries.len(), focused_idx, max_rows);
            let mut y = lay.content_y;
            for (off, ent) in media_lib.entries[start..end].iter().enumerate() {
                if y + row_h > lay.content_bottom {
                    break;
                }
                let focused = start + off == focused_idx;
                let ic = if ent.kind == "Video" {
                    "play"
                } else if ent.kind == "Transcript" {
                    "captions"
                } else {
                    "audio"
                };
                let meta_owned;
                let meta: &str = if ent.kind == "Transcript" {
                    "Transcript"
                } else if ent.transcript_path.is_some() {
                    meta_owned = format!("{} + CC", ent.kind);
                    &meta_owned
                } else {
                    ent.kind
                };
                draw_single_line_row_on_fb(
                    fb,
                    tt,
                    icons,
                    &lay,
                    y,
                    row_h,
                    focused,
                    pal.bg_surface,
                    Some(ic),
                    &ent.title,
                    pal.text_primary,
                    500,
                    Some((meta, pal.text_secondary, 35)),
                    true,
                    pal,
                );
                y = y.saturating_add(row_h).saturating_add(lay.row_gap);
            }
        }

        let scr_state = if media_lib.keep_screen_on_video { "ON" } else { "OFF" };
        let foot_full = format!("L1/R1 Switch Tab · A Open · Y Screen On: {scr_state} · B Home");
        let foot_med = format!("A Open · Y Scr:{scr_state} · L1/R1 · B Home");
        let foot_short = format!("A Open · Y Scr:{scr_state} · B Home");
        draw_footer_on_fb(fb, tt, &lay, &[&foot_full, &foot_med, &foot_short], pal);
    }

    fn render_notebooks(&mut self, pal: &ThemePalette) {
        self.draw_top_status_strip(pal);
        let w = self.fb.width();
        let h = self.fb.height();
        let text_scale = self.text_scale;
        let fb = &mut self.fb;
        let tt = &mut self.tt;
        let icons = &mut self.icon_cache;
        let notebooks_lib = &self.notebooks_lib;

        if let Some(active) = notebooks_lib.active.as_ref() {
            match active {
                crate::study_modules_ui::ActiveNotebook::Flashcards {
                    title,
                    cards,
                    idx,
                    revealed,
                    got_it,
                    missed,
                    import_warning,
                } => {
                    let lay = compute_notebook_quiz_layout(w, h, text_scale, false);
                    if lay.show_screen_title {
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.margin_x as i32,
                            lay.screen_title_y as i32,
                            lay.avail_w as f32,
                            lay.screen_title_px,
                            lay.screen_title_lh,
                            600,
                            false,
                            TextAlign::Left,
                            "Notebooks & Quizzes",
                            pal.text_primary,
                            lay.screen_title_y as i32,
                            lay.panel.y as i32,
                        );
                    }
                    fb.fill_rounded_rect(lay.panel, RADIUS_LG, pal.bg_surface);
                    fb.stroke_rounded_rect_inset(lay.panel, RADIUS_LG, 1.0, pal.border_subtle);

                    let hdr = format!(
                        "{title} · Card {}/{} · Got it: {got_it} · Missed: {missed}",
                        *idx + 1,
                        cards.len()
                    );
                    let _ = tt.draw_text_single_line(
                        fb,
                        lay.inner_x as i32,
                        lay.meta_y as i32,
                        lay.inner_w as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        600,
                        TextAlign::Left,
                        &hdr,
                        pal.focus_ring,
                        lay.meta_y as i32,
                        (lay.meta_y + lay.meta_h + 4) as i32,
                    );

                    let mut body_y = lay.prompt_y;
                    let inner_bottom = lay.panel.y + lay.panel.h.saturating_sub(lay.pad_y);
                    if let Some(warn) = import_warning.as_deref() {
                        let warn_lines = if w <= 360 { 2u32 } else { 1u32 };
                        let warn_h = (lay.meta_lh as u32).saturating_mul(warn_lines);
                        let warn_clip_b = (body_y + warn_h).min(inner_bottom);
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.inner_x as i32,
                            body_y as i32,
                            lay.inner_w as f32,
                            lay.meta_px,
                            lay.meta_lh,
                            600,
                            false,
                            TextAlign::Left,
                            warn,
                            pal.status_warn,
                            body_y as i32,
                            warn_clip_b as i32,
                        );
                        body_y = warn_clip_b.saturating_add(4);
                    }

                    if let Some(c) = cards.get(*idx) {
                        let body_h = inner_bottom.saturating_sub(body_y);
                        if *revealed {
                            let front_h = (body_h * 45 / 100).max(lay.prompt_lh as u32).min(body_h);
                            let front_clip_b = body_y + front_h;
                            let _ = tt.draw_text_styled(
                                fb,
                                lay.inner_x as i32,
                                body_y as i32,
                                lay.inner_w as f32,
                                lay.prompt_px,
                                lay.prompt_lh,
                                600,
                                false,
                                TextAlign::Left,
                                &c.front,
                                pal.text_primary,
                                body_y as i32,
                                front_clip_b as i32,
                            );
                            let back_y = front_clip_b.saturating_add(6).min(inner_bottom);
                            let ans_owned;
                            let ans: &str = match &c.explanation {
                                Some(ex) => {
                                    ans_owned = format!("{}\n\nNote: {ex}", c.back);
                                    &ans_owned
                                }
                                None => &c.back,
                            };
                            let _ = tt.draw_text_styled(
                                fb,
                                lay.inner_x as i32,
                                back_y as i32,
                                lay.inner_w as f32,
                                lay.choice_px,
                                lay.choice_lh,
                                400,
                                false,
                                TextAlign::Left,
                                ans,
                                pal.text_secondary,
                                back_y as i32,
                                inner_bottom as i32,
                            );
                        } else {
                            let _ = tt.draw_text_styled(
                                fb,
                                lay.inner_x as i32,
                                body_y as i32,
                                lay.inner_w as f32,
                                lay.prompt_px,
                                lay.prompt_lh,
                                600,
                                false,
                                TextAlign::Left,
                                &c.front,
                                pal.text_primary,
                                body_y as i32,
                                inner_bottom as i32,
                            );
                        }
                    }

                    let hint = if *revealed {
                        "L1 Missed · R1 Got it · A Next · B Back"
                    } else {
                        "A Reveal Answer · B Back"
                    };
                    let _ = tt.draw_text_single_line(
                        fb,
                        lay.margin_x as i32,
                        lay.foot_y as i32,
                        lay.avail_w as f32,
                        lay.foot_px,
                        lay.foot_lh,
                        400,
                        TextAlign::Center,
                        hint,
                        pal.text_secondary,
                        lay.foot_y.saturating_sub(2) as i32,
                        h as i32,
                    );
                }
                crate::study_modules_ui::ActiveNotebook::Quiz {
                    quiz,
                    item_idx,
                    choice_idx,
                    selected_ids,
                    submitted,
                    last_correct,
                    state,
                    ..
                } => {
                    let lay = compute_notebook_quiz_layout(w, h, text_scale, *submitted);
                    if lay.show_screen_title {
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.margin_x as i32,
                            lay.screen_title_y as i32,
                            lay.avail_w as f32,
                            lay.screen_title_px,
                            lay.screen_title_lh,
                            600,
                            false,
                            TextAlign::Left,
                            "Notebooks & Quizzes",
                            pal.text_primary,
                            lay.screen_title_y as i32,
                            lay.panel.y as i32,
                        );
                    }
                    fb.fill_rounded_rect(lay.panel, RADIUS_LG, pal.bg_surface);
                    fb.stroke_rounded_rect_inset(lay.panel, RADIUS_LG, 1.0, pal.border_subtle);

                    let item = quiz.items.get(*item_idx);
                    let total_choices = item.map(|it| it.choices.len()).unwrap_or(0);
                    let (start_ci, end_ci) =
                        compute_visible_window(total_choices, *choice_idx, lay.visible_choices);
                    let hdr = if total_choices > lay.visible_choices && lay.visible_choices > 0 {
                        format!(
                            "{} · Q{}/{} · Missed: {} · {}/{}",
                            quiz.title,
                            *item_idx + 1,
                            quiz.items.len(),
                            state.missed_ids.len(),
                            (*choice_idx).min(total_choices.saturating_sub(1)) + 1,
                            total_choices
                        )
                    } else {
                        format!(
                            "{} · Q{}/{} · Missed: {}",
                            quiz.title,
                            *item_idx + 1,
                            quiz.items.len(),
                            state.missed_ids.len()
                        )
                    };
                    let _ = tt.draw_text_single_line(
                        fb,
                        lay.inner_x as i32,
                        lay.meta_y as i32,
                        lay.inner_w as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        600,
                        TextAlign::Left,
                        &hdr,
                        pal.focus_ring,
                        lay.meta_y as i32,
                        (lay.meta_y + lay.meta_h + 4) as i32,
                    );

                    if let Some(item) = item {
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.inner_x as i32,
                            lay.prompt_y as i32,
                            lay.inner_w as f32,
                            lay.prompt_px,
                            lay.prompt_lh,
                            600,
                            false,
                            TextAlign::Left,
                            &item.prompt,
                            pal.text_primary,
                            lay.prompt_y as i32,
                            (lay.prompt_y + lay.prompt_h) as i32,
                        );

                        let multi = item.correct_ids.len() > 1;
                        let choice_pad_x = if lay.choice_h <= 28 { 8u32 } else { 14u32 };
                        let choice_text_w =
                            lay.inner_w.saturating_sub(choice_pad_x.saturating_mul(2)).max(1) as f32;
                        let choice_text_off_y =
                            lay.choice_h.saturating_sub(lay.choice_lh as u32) / 2;

                        for (slot, ci) in (start_ci..end_ci).enumerate() {
                            let ch = &item.choices[ci];
                            let y = lay.choices_y + (slot as u32).saturating_mul(lay.choice_step);
                            let focused = ci == *choice_idx;
                            let r = DirtyRect {
                                x: lay.inner_x,
                                y,
                                w: lay.inner_w,
                                h: lay.choice_h,
                            };
                            draw_focus_box_on_fb(fb, r, RADIUS_MD, focused, pal.bg_canvas, pal);
                            let lbl_owned;
                            let ch_lbl: &str = if multi {
                                let mark = if selected_ids.iter().any(|s| s == &ch.id) {
                                    "[x]"
                                } else {
                                    "[ ]"
                                };
                                lbl_owned = format!("{mark} {}", ch.text);
                                &lbl_owned
                            } else {
                                &ch.text
                            };
                            let _ = tt.draw_text_single_line(
                                fb,
                                (lay.inner_x + choice_pad_x) as i32,
                                (y + choice_text_off_y) as i32,
                                choice_text_w,
                                lay.choice_px,
                                lay.choice_lh,
                                500,
                                TextAlign::Left,
                                ch_lbl,
                                pal.text_primary,
                                y as i32,
                                (y + lay.choice_h) as i32,
                            );
                        }

                        if *submitted && lay.feedback_h > 0 {
                            let ok = *last_correct == Some(true);
                            let col = if ok { pal.status_ok } else { pal.anki_learn };
                            let fb_rect = DirtyRect {
                                x: lay.inner_x,
                                y: lay.feedback_y,
                                w: lay.inner_w,
                                h: lay.feedback_h,
                            };
                            fb.fill_rounded_rect(fb_rect, RADIUS_SM, pal.bg_canvas);
                            fb.stroke_rounded_rect_inset(fb_rect, RADIUS_SM, 1.0, col);
                            let prefix = if ok { "Correct!" } else { "Incorrect." };
                            let expl = item
                                .explanation
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let res_owned;
                            let res_txt: &str = if let Some(ex) = expl {
                                res_owned = format!("{prefix}  {ex}");
                                &res_owned
                            } else {
                                prefix
                            };
                            let _ = tt.draw_text_styled(
                                fb,
                                (lay.inner_x + lay.feedback_pad_x) as i32,
                                (lay.feedback_y + lay.feedback_pad_y) as i32,
                                lay.inner_w
                                    .saturating_sub(lay.feedback_pad_x.saturating_mul(2))
                                    .max(1) as f32,
                                lay.feedback_px,
                                lay.feedback_lh,
                                600,
                                false,
                                TextAlign::Left,
                                res_txt,
                                col,
                                lay.feedback_y as i32,
                                (lay.feedback_y + lay.feedback_h) as i32,
                            );
                        }
                    }

                    let multi_answer = item.map(|it| it.correct_ids.len() > 1).unwrap_or(false);
                    let hint = quiz_press_hint(multi_answer, *submitted);
                    let _ = tt.draw_text_single_line(
                        fb,
                        lay.margin_x as i32,
                        lay.foot_y as i32,
                        lay.avail_w as f32,
                        lay.foot_px,
                        lay.foot_lh,
                        400,
                        TextAlign::Center,
                        hint,
                        pal.text_secondary,
                        lay.foot_y.saturating_sub(2) as i32,
                        h as i32,
                    );
                }
            }
            return;
        }

        let lay = compute_notebook_quiz_layout(w, h, text_scale, false);
        if lay.show_screen_title {
            let _ = tt.draw_text_styled(
                fb,
                lay.margin_x as i32,
                lay.screen_title_y as i32,
                lay.avail_w as f32,
                lay.screen_title_px,
                lay.screen_title_lh,
                600,
                false,
                TextAlign::Left,
                "Notebooks & Quizzes",
                pal.text_primary,
                lay.screen_title_y as i32,
                lay.panel.y as i32,
            );
        }
        if notebooks_lib.entries.is_empty() {
            let _ = tt.draw_text_styled(
                fb,
                lay.margin_x as i32,
                lay.panel.y as i32,
                lay.avail_w as f32,
                lay.prompt_px,
                lay.prompt_lh,
                400,
                false,
                TextAlign::Left,
                "No offline notebooks yet. Export NotebookLM or Quizlet flashcards as .csv/.tsv or quizzes as .json into /data/study/Notebooks (or send via Inbox -> Receive).",
                pal.text_secondary,
                lay.panel.y as i32,
                (lay.panel.y + lay.panel.h) as i32,
            );
        } else {
            let list_y = lay.panel.y;
            let list_h = lay.panel.h;
            let row_h = if lay.choice_h <= 28 {
                30u32
            } else if lay.choice_h <= 38 {
                44u32
            } else {
                58u32
            };
            let row_gap = if lay.choice_h <= 28 { 4u32 } else { 6u32 };
            let row_step = row_h + row_gap;
            let max_vis = if list_h >= row_h {
                ((list_h + row_gap) / row_step) as usize
            } else {
                0
            };
            let (start_i, end_i) = compute_visible_window(
                notebooks_lib.entries.len(),
                notebooks_lib.selected_idx,
                max_vis,
            );
            let icon_sz = if lay.choice_h <= 28 {
                16u32
            } else if lay.choice_h <= 38 {
                20u32
            } else {
                24u32
            };
            let row_pad_x = if lay.choice_h <= 28 { 8u32 } else { 16u32 };
            let kind_w = if lay.choice_h <= 28 {
                68u32
            } else if lay.choice_h <= 38 {
                92u32
            } else {
                116u32
            };
            let title_off_y = row_h.saturating_sub(lay.choice_lh as u32) / 2;
            let kind_off_y = row_h.saturating_sub(lay.meta_lh as u32) / 2;
            let icon_off_y = row_h.saturating_sub(icon_sz) / 2;

            for (slot, i) in (start_i..end_i).enumerate() {
                let ent = &notebooks_lib.entries[i];
                let y = list_y + (slot as u32).saturating_mul(row_step);
                let focused = i == notebooks_lib.selected_idx;
                let rect = DirtyRect {
                    x: lay.margin_x,
                    y,
                    w: lay.avail_w,
                    h: row_h,
                };
                draw_focus_box_on_fb(fb, rect, RADIUS_MD, focused, pal.bg_surface, pal);
                let ic = if ent.kind == "Quiz" { "check" } else { "book" };
                fb.draw_icon(
                    icons,
                    ic,
                    (rect.x + row_pad_x) as i32,
                    (y + icon_off_y) as i32,
                    icon_sz,
                    Some(if focused { pal.focus_ring } else { pal.text_secondary }),
                );
                let title_x = rect.x + row_pad_x + icon_sz + 8;
                let kind_x = rect.x + rect.w.saturating_sub(row_pad_x + kind_w);
                let title_w = kind_x.saturating_sub(title_x + 6).max(20);
                let _ = tt.draw_text_single_line(
                    fb,
                    title_x as i32,
                    (y + title_off_y) as i32,
                    title_w as f32,
                    lay.choice_px,
                    lay.choice_lh,
                    500,
                    TextAlign::Left,
                    &ent.title,
                    pal.text_primary,
                    y as i32,
                    (y + row_h) as i32,
                );
                let _ = tt.draw_text_single_line(
                    fb,
                    kind_x as i32,
                    (y + kind_off_y) as i32,
                    kind_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    400,
                    TextAlign::Right,
                    ent.kind,
                    pal.text_secondary,
                    y as i32,
                    (y + row_h) as i32,
                );
            }
        }
        let _ = tt.draw_text_single_line(
            fb,
            lay.margin_x as i32,
            lay.foot_y as i32,
            lay.avail_w as f32,
            lay.foot_px,
            lay.foot_lh,
            400,
            TextAlign::Center,
            "A Open · B Home · FN Help",
            pal.text_secondary,
            lay.foot_y.saturating_sub(2) as i32,
            h as i32,
        );
    }

    fn reader_layout(&self) -> ReaderLayout {
        compute_reader_layout(self.fb.width(), self.fb.height(), self.text_scale)
    }

    fn ensure_reader_text_wrap_cache(&mut self) -> (usize, usize) {
        let lay = self.reader_layout();
        let wrap_w = ((lay.inner_w as f32) * 0.96).max(lay.body_px).max(16.0);
        let wrap_w_tenths = (wrap_w * 10.0).round() as u32;
        let font_px_tenths = (lay.body_px * 10.0).round() as u32;
        let weight = 400u16;

        let Some(crate::study_modules_ui::ActiveReaderDoc::Text { lines, .. }) = self.reader_lib.active.as_ref() else {
            return (0, lay.visible_text_lines);
        };
        let key = crate::reader::ReaderWrapKey {
            sig: crate::reader::ReaderTextDocSig::from_lines(self.reader_lib.doc_gen, lines),
            wrap_w_tenths,
            font_px_tenths,
            weight,
        };
        if let Some(cache) = self.reader_lib.text_wrap_cache.as_ref() {
            if cache.key == key {
                return (cache.spans.len(), lay.visible_text_lines);
            }
        }

        let body_px = lay.body_px;
        let tt = &mut self.tt;
        let glyph_cache = &mut self.reader_lib.glyph_width_cache;
        glyph_cache.prepare(body_px, weight, |s| tt.measure_text_width(body_px, weight, s));
        let spans = crate::reader::wrap_logical_lines(lines, wrap_w, |ch| {
            glyph_cache.width_of(ch, body_px, |s| tt.measure_text_width(body_px, weight, s))
        });
        let total = spans.len();
        self.reader_lib.text_wrap_cache = Some(crate::reader::ReaderTextWrapCache { key, spans });
        self.reader_lib.text_wrap_rebuilds = self.reader_lib.text_wrap_rebuilds.saturating_add(1);
        (total, lay.visible_text_lines)
    }

    fn reader_nav_vertical(&mut self, dir: i32) -> Result<String, String> {
        let lay = self.reader_layout();
        if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Text { .. })
        ) {
            let (total_vis, vis_lines) = self.ensure_reader_text_wrap_cache();
            let max_scroll = total_vis.saturating_sub(vis_lines);
            let step = if vis_lines <= 6 {
                1usize
            } else if vis_lines <= 10 {
                2usize
            } else {
                3usize
            };
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { scroll_line, .. }) =
                self.reader_lib.active.as_mut()
            {
                if dir < 0 {
                    *scroll_line = scroll_line.saturating_sub(step);
                } else {
                    *scroll_line = scroll_line.saturating_add(step).min(max_scroll);
                }
            }
        } else if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Table { .. })
        ) {
            let total_cols = self.reader_lib.active_table_col_count();
            let cols_vis = total_cols.clamp(1, lay.max_visible_table_cols);
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, .. }) =
                self.reader_lib.active.as_mut()
            {
                if dir < 0 {
                    *row_idx = row_idx.saturating_sub(1);
                } else if !doc.rows.is_empty() {
                    *row_idx = (*row_idx + 1).min(doc.rows.len() - 1);
                }
            }
            self.reader_lib.clamp_table_scroll(lay.visible_table_rows, cols_vis);
        } else {
            if dir < 0 {
                self.reader_lib.selected_idx = self.reader_lib.selected_idx.saturating_sub(1);
            } else if !self.reader_lib.entries.is_empty() {
                self.reader_lib.selected_idx =
                    (self.reader_lib.selected_idx + 1).min(self.reader_lib.entries.len() - 1);
            }
            self.reader_lib.clamp_list_scroll(lay.visible_list_rows);
        }
        Ok(if dir < 0 { "Reader up".into() } else { "Reader down".into() })
    }

    fn reader_nav_horizontal(&mut self, dir: i32) -> Result<String, String> {
        let lay = self.reader_layout();
        if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Table { .. })
        ) {
            let total_cols = self.reader_lib.active_table_col_count();
            let cols_vis = total_cols.clamp(1, lay.max_visible_table_cols);
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { col_idx, .. }) =
                self.reader_lib.active.as_mut()
            {
                if dir < 0 {
                    *col_idx = col_idx.saturating_sub(1);
                } else if total_cols > 0 {
                    *col_idx = (*col_idx + 1).min(total_cols - 1);
                }
            }
            self.reader_lib.clamp_table_scroll(lay.visible_table_rows, cols_vis);
        }
        Ok(if dir < 0 { "Reader left".into() } else { "Reader right".into() })
    }

    fn reader_page(&mut self, dir: i32) -> Result<String, String> {
        let lay = self.reader_layout();
        if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Text { .. })
        ) {
            let (total_vis, vis_lines) = self.ensure_reader_text_wrap_cache();
            let max_scroll = total_vis.saturating_sub(vis_lines);
            let page = vis_lines.saturating_sub(1).max(1);
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { scroll_line, .. }) =
                self.reader_lib.active.as_mut()
            {
                if dir < 0 {
                    *scroll_line = scroll_line.saturating_sub(page);
                } else {
                    *scroll_line = scroll_line.saturating_add(page).min(max_scroll);
                }
            }
        } else if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Table { .. })
        ) {
            let total_cols = self.reader_lib.active_table_col_count();
            let cols_vis = total_cols.clamp(1, lay.max_visible_table_cols);
            let page = lay.visible_table_rows.max(1);
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, .. }) =
                self.reader_lib.active.as_mut()
            {
                if dir < 0 {
                    *row_idx = row_idx.saturating_sub(page);
                } else if !doc.rows.is_empty() {
                    *row_idx = row_idx.saturating_add(page).min(doc.rows.len() - 1);
                }
            }
            self.reader_lib.clamp_table_scroll(lay.visible_table_rows, cols_vis);
        } else {
            let page = lay.visible_list_rows.max(1);
            if dir < 0 {
                self.reader_lib.selected_idx = self.reader_lib.selected_idx.saturating_sub(page);
            } else if !self.reader_lib.entries.is_empty() {
                self.reader_lib.selected_idx = self
                    .reader_lib
                    .selected_idx
                    .saturating_add(page)
                    .min(self.reader_lib.entries.len() - 1);
            }
            self.reader_lib.clamp_list_scroll(lay.visible_list_rows);
        }
        Ok("Reader page".into())
    }

    #[cfg(test)]
    fn reader_visible_text_lines(&mut self) -> Vec<String> {
        let (_, vis_lines) = self.ensure_reader_text_wrap_cache();
        let Some(crate::study_modules_ui::ActiveReaderDoc::Text { lines, scroll_line, .. }) =
            self.reader_lib.active.as_ref()
        else {
            return Vec::new();
        };
        let Some(cache) = self.reader_lib.text_wrap_cache.as_ref() else {
            return Vec::new();
        };
        cache
            .spans
            .iter()
            .skip(*scroll_line)
            .take(vis_lines)
            .map(|sp| sp.slice(lines).to_string())
            .collect()
    }

    fn render_reader(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let lay = compute_reader_layout(w, h, self.text_scale);
        let panel_radius = if lay.tiny { RADIUS_MD } else { RADIUS_LG };
        let panel_content_bottom = (lay.panel.y + lay.panel.h).saturating_sub(lay.pad_y);
        let foot_clip_b = (lay.foot_y + lay.foot_h).min(h) as i32;

        let hdr_right = match self.reader_lib.active.as_ref() {
            Some(crate::study_modules_ui::ActiveReaderDoc::Text { .. }) => "Text".to_string(),
            Some(crate::study_modules_ui::ActiveReaderDoc::Table { .. }) => "Table".to_string(),
            None if !self.reader_lib.entries.is_empty() => format!(
                "{}/{}",
                self.reader_lib.selected_idx.min(self.reader_lib.entries.len() - 1) + 1,
                self.reader_lib.entries.len()
            ),
            None => String::new(),
        };
        let hdr_right_w = if hdr_right.is_empty() {
            0
        } else {
            (self.tt.measure_text_width(lay.meta_px, 600, &hdr_right).ceil() as u32 + 6)
                .min(lay.avail_w / 3)
        };
        let hdr_title_w = lay.avail_w.saturating_sub(hdr_right_w + if hdr_right_w > 0 { 8 } else { 0 });
        let hdr_clip_b = (lay.hdr_y + lay.hdr_h + 2).min(lay.panel.y) as i32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.hdr_y as i32,
            hdr_title_w as f32,
            lay.hdr_px,
            lay.hdr_lh,
            600,
            TextAlign::Left,
            "Reader & Tables",
            pal.text_primary,
            lay.hdr_y as i32,
            hdr_clip_b,
        );
        if hdr_right_w > 0 {
            let rx = lay.margin_x + lay.avail_w.saturating_sub(hdr_right_w);
            let ry = lay.hdr_y + (lay.hdr_h.saturating_sub(lay.meta_lh as u32)) / 2;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                rx as i32,
                ry as i32,
                hdr_right_w as f32,
                lay.meta_px,
                lay.meta_lh,
                600,
                TextAlign::Right,
                &hdr_right,
                pal.text_secondary,
                lay.hdr_y as i32,
                hdr_clip_b,
            );
        }

        if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Text { .. })
        ) {
            let (total_vis, vis_lines) = self.ensure_reader_text_wrap_cache();
            let max_scroll = total_vis.saturating_sub(vis_lines);
            let scroll_line = if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { scroll_line, .. }) =
                self.reader_lib.active.as_mut()
            {
                if *scroll_line > max_scroll {
                    *scroll_line = max_scroll;
                }
                *scroll_line
            } else {
                0
            };

            self.fb.fill_rounded_rect(lay.panel, panel_radius, pal.bg_surface);
            self.fb.stroke_rounded_rect_inset(lay.panel, panel_radius, 1.0, pal.border_subtle);

            if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { title, lines, .. }) =
                self.reader_lib.active.as_ref()
            {
                let pos_text = if total_vis == 0 {
                    "0/0".to_string()
                } else {
                    let first_1 = scroll_line + 1;
                    let last_1 = (scroll_line + vis_lines).min(total_vis);
                    if first_1 == last_1 {
                        format!("{first_1}/{total_vis}")
                    } else {
                        format!("{first_1}-{last_1}/{total_vis}")
                    }
                };
                let pos_w = (self.tt.measure_text_width(lay.meta_px, 600, &pos_text).ceil() as u32 + 6)
                    .min(lay.inner_w / 2);
                let title_w = lay.inner_w.saturating_sub(pos_w + 8);
                let doc_hdr_clip_b = (lay.doc_hdr_y + lay.doc_hdr_h).min(panel_content_bottom) as i32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.inner_x as i32,
                    lay.doc_hdr_y as i32,
                    title_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Left,
                    title,
                    pal.focus_ring,
                    lay.doc_hdr_y as i32,
                    doc_hdr_clip_b,
                );
                let pos_x = lay.inner_x + lay.inner_w.saturating_sub(pos_w);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    pos_x as i32,
                    lay.doc_hdr_y as i32,
                    pos_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Right,
                    &pos_text,
                    pal.text_secondary,
                    lay.doc_hdr_y as i32,
                    doc_hdr_clip_b,
                );
                let div_y = lay.doc_hdr_y + lay.doc_hdr_h + 1;
                if div_y < lay.body_y {
                    self.fb.draw_hline(lay.inner_x, div_y, lay.inner_w, pal.border_subtle);
                }

                if total_vis == 0 {
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lay.inner_x as i32,
                        lay.body_y as i32,
                        lay.inner_w as f32,
                        lay.body_px,
                        lay.body_lh,
                        400,
                        TextAlign::Left,
                        "Empty document",
                        pal.text_secondary,
                        lay.body_y as i32,
                        panel_content_bottom as i32,
                    );
                } else if let Some(cache) = self.reader_lib.text_wrap_cache.as_ref() {
                    let mut y = lay.body_y;
                    for span in cache.spans.iter().skip(scroll_line).take(vis_lines) {
                        if y + lay.body_line_step > panel_content_bottom {
                            break;
                        }
                        let slice = span.slice(lines);
                        if !slice.is_empty() {
                            let clip_b = (y + lay.body_line_step).min(panel_content_bottom) as i32;
                            if slice.contains('\t') {
                                let expanded = slice.replace('\t', "    ");
                                let _ = self.tt.draw_text_styled(
                                    &mut self.fb,
                                    lay.inner_x as i32,
                                    y as i32,
                                    lay.inner_w as f32,
                                    lay.body_px,
                                    lay.body_lh,
                                    400,
                                    false,
                                    TextAlign::Left,
                                    &expanded,
                                    pal.text_primary,
                                    y as i32,
                                    clip_b,
                                );
                            } else {
                                let _ = self.tt.draw_text_styled(
                                    &mut self.fb,
                                    lay.inner_x as i32,
                                    y as i32,
                                    lay.inner_w as f32,
                                    lay.body_px,
                                    lay.body_lh,
                                    400,
                                    false,
                                    TextAlign::Left,
                                    slice,
                                    pal.text_primary,
                                    y as i32,
                                    clip_b,
                                );
                            }
                        }
                        y += lay.body_line_step;
                    }
                }
            }

            if total_vis > vis_lines {
                draw_vertical_scrollbar(
                    &mut self.fb,
                    DirtyRect {
                        x: lay.panel.x + lay.panel.w.saturating_sub(lay.pad_x / 2 + 5),
                        y: lay.body_y,
                        w: 4,
                        h: lay.body_h,
                    },
                    scroll_line,
                    vis_lines,
                    total_vis,
                    pal,
                );
            }
            let footer = if lay.tiny {
                "Up/Dn Scroll · L1/R1 Page · B Back"
            } else if total_vis > vis_lines && scroll_line >= max_scroll {
                "Up/Down Scroll · L1/R1 Page · End of document · B Back"
            } else {
                "Up/Down Scroll · L1/R1 Page · B Back"
            };
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.margin_x as i32,
                lay.foot_y as i32,
                lay.avail_w as f32,
                lay.foot_px,
                lay.foot_lh,
                400,
                TextAlign::Center,
                footer,
                pal.text_secondary,
                lay.foot_y as i32,
                foot_clip_b,
            );
            return;
        }

        if matches!(
            self.reader_lib.active,
            Some(crate::study_modules_ui::ActiveReaderDoc::Table { .. })
        ) {
            let total_cols = self.reader_lib.active_table_col_count();
            let cols_vis = total_cols.clamp(1, lay.max_visible_table_cols);
            self.reader_lib.clamp_table_scroll(lay.visible_table_rows, cols_vis);
            let row_start = self.reader_lib.table_row_scroll;
            let col_start = self.reader_lib.table_col_scroll;

            self.fb.fill_rounded_rect(lay.panel, panel_radius, pal.bg_surface);
            self.fb.stroke_rounded_rect_inset(lay.panel, panel_radius, 1.0, pal.border_subtle);

            let mut total_rows_for_sb = 0usize;
            if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { title, doc, row_idx, col_idx }) =
                self.reader_lib.active.as_ref()
            {
                let row_idx = *row_idx;
                let col_idx = *col_idx;
                let total_rows = doc.rows.len();
                total_rows_for_sb = total_rows;
                let pos_text = if total_rows == 0 {
                    format!("0 rows · C{}/{}", if total_cols == 0 { 0 } else { col_idx + 1 }, total_cols)
                } else if total_cols > cols_vis {
                    let c_end = (col_start + cols_vis).min(total_cols);
                    format!(
                        "R{}/{} C{}/{} ({}-{})",
                        row_idx + 1,
                        total_rows,
                        col_idx + 1,
                        total_cols,
                        col_start + 1,
                        c_end
                    )
                } else {
                    format!("R{}/{} C{}/{}", row_idx + 1, total_rows, col_idx + 1, total_cols.max(1))
                };
                let pos_w = (self.tt.measure_text_width(lay.meta_px, 600, &pos_text).ceil() as u32 + 6)
                    .min((lay.inner_w * 2) / 3);
                let title_w = lay.inner_w.saturating_sub(pos_w + 8);
                let doc_hdr_clip_b = (lay.doc_hdr_y + lay.doc_hdr_h).min(panel_content_bottom) as i32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.inner_x as i32,
                    lay.doc_hdr_y as i32,
                    title_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Left,
                    title,
                    pal.focus_ring,
                    lay.doc_hdr_y as i32,
                    doc_hdr_clip_b,
                );
                let pos_x = lay.inner_x + lay.inner_w.saturating_sub(pos_w);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    pos_x as i32,
                    lay.doc_hdr_y as i32,
                    pos_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Right,
                    &pos_text,
                    pal.text_secondary,
                    lay.doc_hdr_y as i32,
                    doc_hdr_clip_b,
                );

                let col_w = (lay.inner_w / cols_vis as u32).max(1);
                let cell_pad = if lay.tiny { 4u32 } else { 6u32 };
                let hdr_band = DirtyRect {
                    x: lay.inner_x,
                    y: lay.table_hdr_y,
                    w: lay.inner_w,
                    h: lay.table_hdr_h,
                };
                self.fb.fill_rounded_rect(hdr_band, RADIUS_SM, pal.bg_canvas);
                let hdr_text_y = lay.table_hdr_y + (lay.table_hdr_h.saturating_sub(lay.meta_lh as u32)) / 2;
                for vis_ci in 0..cols_vis {
                    let ci = col_start + vis_ci;
                    let cx = lay.inner_x + (vis_ci as u32) * col_w;
                    let cw = col_w.saturating_sub(4).max(1);
                    let htxt = doc.header_label(ci);
                    let hcolor = if ci == col_idx { pal.focus_ring } else { pal.text_primary };
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        (cx + cell_pad) as i32,
                        hdr_text_y as i32,
                        cw.saturating_sub(cell_pad.saturating_mul(2)) as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        600,
                        TextAlign::Left,
                        &htxt,
                        hcolor,
                        lay.table_hdr_y as i32,
                        (lay.table_hdr_y + lay.table_hdr_h) as i32,
                    );
                }
                let sep_y = lay.table_hdr_y + lay.table_hdr_h + 1;
                if sep_y < lay.table_rows_y {
                    self.fb.draw_hline(lay.inner_x, sep_y, lay.inner_w, pal.border_subtle);
                }

                if total_rows == 0 {
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lay.inner_x as i32,
                        lay.table_rows_y as i32,
                        lay.inner_w as f32,
                        lay.body_px,
                        lay.body_lh,
                        400,
                        TextAlign::Left,
                        "No data rows in table",
                        pal.text_secondary,
                        lay.table_rows_y as i32,
                        panel_content_bottom as i32,
                    );
                } else {
                    let cell_text_off = (lay.table_row_h.saturating_sub(lay.meta_lh as u32)) / 2;
                    for vis_ri in 0..lay.visible_table_rows {
                        let ri = row_start + vis_ri;
                        if ri >= total_rows {
                            break;
                        }
                        let y = lay.table_rows_y + (vis_ri as u32) * lay.table_row_step;
                        if y + lay.table_row_h > panel_content_bottom {
                            break;
                        }
                        if ri == row_idx {
                            self.fb.fill_rounded_rect(
                                DirtyRect {
                                    x: lay.inner_x,
                                    y,
                                    w: lay.inner_w,
                                    h: lay.table_row_h,
                                },
                                RADIUS_SM,
                                pal.bg_canvas,
                            );
                        }
                        for vis_ci in 0..cols_vis {
                            let ci = col_start + vis_ci;
                            let focused = ri == row_idx && ci == col_idx;
                            let r = DirtyRect {
                                x: lay.inner_x + (vis_ci as u32) * col_w,
                                y,
                                w: col_w.saturating_sub(4).max(1),
                                h: lay.table_row_h,
                            };
                            if focused {
                                draw_focus_box_on(&mut self.fb, r, RADIUS_SM, true, pal.bg_canvas, pal);
                            }
                            let cell = doc.cell(ri, ci);
                            let _ = self.tt.draw_text_single_line(
                                &mut self.fb,
                                (r.x + cell_pad) as i32,
                                (y + cell_text_off) as i32,
                                r.w.saturating_sub(cell_pad.saturating_mul(2)) as f32,
                                lay.meta_px,
                                lay.meta_lh,
                                if focused { 600 } else { 400 },
                                TextAlign::Left,
                                cell,
                                pal.text_primary,
                                y as i32,
                                (y + lay.table_row_h) as i32,
                            );
                        }
                    }
                }
            }

            if total_rows_for_sb > lay.visible_table_rows {
                draw_vertical_scrollbar(
                    &mut self.fb,
                    DirtyRect {
                        x: lay.panel.x + lay.panel.w.saturating_sub(lay.pad_x / 2 + 5),
                        y: lay.table_rows_y,
                        w: 4,
                        h: panel_content_bottom.saturating_sub(lay.table_rows_y),
                    },
                    row_start,
                    lay.visible_table_rows,
                    total_rows_for_sb,
                    pal,
                );
            }
            let footer = if lay.tiny {
                "D-Pad Cell · A Expand · B Back"
            } else {
                "D-Pad Move Cell · L1/R1 Page · A Expand · B Back"
            };
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.margin_x as i32,
                lay.foot_y as i32,
                lay.avail_w as f32,
                lay.foot_px,
                lay.foot_lh,
                400,
                TextAlign::Center,
                footer,
                pal.text_secondary,
                lay.foot_y as i32,
                foot_clip_b,
            );
            return;
        }

        if self.reader_lib.entries.is_empty() {
            let _ = self.tt.draw_text_styled(
                &mut self.fb,
                lay.panel.x as i32,
                (lay.panel.y + 8) as i32,
                lay.panel.w as f32,
                lay.body_px,
                lay.body_lh,
                400,
                false,
                TextAlign::Left,
                "No documents yet. Place .md, .txt, .csv, or .tsv files in /data/study/Books or /data/study/Notes (or send via Inbox -> Receive).",
                pal.text_secondary,
                lay.panel.y as i32,
                (lay.panel.y + lay.panel.h) as i32,
            );
        } else {
            self.reader_lib.clamp_list_scroll(lay.visible_list_rows);
            let selected_idx = self.reader_lib.selected_idx;
            let list_scroll = self.reader_lib.list_scroll_idx;
            let total_entries = self.reader_lib.entries.len();
            let show_scroll = total_entries > lay.visible_list_rows;
            let row_w = lay.panel.w.saturating_sub(if show_scroll { lay.scrollbar_w } else { 0 }).max(1);
            let icon_pad = if lay.tiny { 8u32 } else if lay.compact { 12u32 } else { 18u32 };
            let icon_gap = if lay.tiny { 6u32 } else { 12u32 };
            let title_x = lay.panel.x + icon_pad + lay.list_icon_sz + icon_gap;
            let badge_x = lay.panel.x + row_w.saturating_sub(icon_pad + lay.list_badge_w);
            let title_w = badge_x.saturating_sub(title_x + 8);
            let row_radius = if lay.tiny { RADIUS_SM } else { RADIUS_MD };

            for (vis_i, ent) in self
                .reader_lib
                .entries
                .iter()
                .skip(list_scroll)
                .take(lay.visible_list_rows)
                .enumerate()
            {
                let actual_idx = list_scroll + vis_i;
                let row_y = lay.panel.y + (vis_i as u32) * lay.list_row_step;
                if row_y + lay.list_row_h > lay.panel.y + lay.panel.h {
                    break;
                }
                let focused = actual_idx == selected_idx;
                let rect = DirtyRect {
                    x: lay.panel.x,
                    y: row_y,
                    w: row_w,
                    h: lay.list_row_h,
                };
                draw_focus_box_on(&mut self.fb, rect, row_radius, focused, pal.bg_surface, pal);
                let ic = if ent.kind == "Table" { "grid" } else { "bookmark" };
                let ic_y = row_y + (lay.list_row_h.saturating_sub(lay.list_icon_sz)) / 2;
                self.fb.draw_icon(
                    &mut self.icon_cache,
                    ic,
                    (lay.panel.x + icon_pad) as i32,
                    ic_y as i32,
                    lay.list_icon_sz,
                    Some(if focused { pal.focus_ring } else { pal.text_secondary }),
                );
                let title_y = row_y + (lay.list_row_h.saturating_sub(lay.list_row_lh as u32)) / 2;
                let badge_y = row_y + (lay.list_row_h.saturating_sub(lay.meta_lh as u32)) / 2;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    title_x as i32,
                    title_y as i32,
                    title_w as f32,
                    lay.list_row_px,
                    lay.list_row_lh,
                    if focused { 600 } else { 500 },
                    TextAlign::Left,
                    &ent.title,
                    pal.text_primary,
                    row_y as i32,
                    (row_y + lay.list_row_h) as i32,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    badge_x as i32,
                    badge_y as i32,
                    lay.list_badge_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    400,
                    TextAlign::Right,
                    ent.kind,
                    pal.text_secondary,
                    row_y as i32,
                    (row_y + lay.list_row_h) as i32,
                );
            }

            if show_scroll {
                draw_vertical_scrollbar(
                    &mut self.fb,
                    DirtyRect {
                        x: lay.panel.x + lay.panel.w.saturating_sub(4),
                        y: lay.panel.y,
                        w: 4,
                        h: lay.panel.h,
                    },
                    list_scroll,
                    lay.visible_list_rows,
                    total_entries,
                    pal,
                );
            }
        }
        let footer = if lay.tiny {
            "D-Pad Select · A Open · B Home"
        } else {
            "Up/Down Select · A Open · L1/R1 Page · B Home"
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.foot_y as i32,
            lay.avail_w as f32,
            lay.foot_px,
            lay.foot_lh,
            400,
            TextAlign::Center,
            footer,
            pal.text_secondary,
            lay.foot_y as i32,
            foot_clip_b,
        );
    }

    fn render_inbox(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let text_scale = self.text_scale;
        let lay = compute_browse_screen_layout(w, h, text_scale, false);
        let fb = &mut self.fb;
        let tt = &mut self.tt;
        let icons = &mut self.icon_cache;
        let inbox_ui = &self.inbox_ui;

        let _ = tt.draw_text_single_line(
            fb,
            lay.margin_x as i32,
            lay.hdr_y as i32,
            lay.avail_w as f32,
            lay.hdr_px,
            lay.hdr_lh,
            600,
            TextAlign::Left,
            "Inbox & Receive",
            pal.text_primary,
            lay.hdr_y as i32,
            (lay.hdr_y + lay.hdr_h) as i32,
        );

        // Row 0: Receive Session control
        let sel = inbox_ui.selected_idx.min(inbox_ui.staged.len());
        let rx_h = lay.two_line_row_h.min(lay.content_h);
        let (rx_title, rx_sub) = if let Some(sess) = inbox_ui.receive_session.as_ref() {
            if w < 380 {
                (
                    format!("Receive · Code: {}", sess.pairing_code),
                    format!("{} · A Stop (2m)", sess.bind_addr),
                )
            } else {
                (
                    format!("Receive Active · Pairing Code: {}", sess.pairing_code),
                    format!("Send to {} (A to Stop · auto-closes in 2m)", sess.bind_addr),
                )
            }
        } else if w < 380 {
            (
                "Start Receive Session (2m)".to_string(),
                "6-digit code to receive files into Inbox".to_string(),
            )
        } else {
            (
                "Start Local Receive Session (2 min)".to_string(),
                "Generate a 6-digit pairing code to receive files into Inbox".to_string(),
            )
        };
        draw_two_line_row_on_fb(
            fb,
            tt,
            icons,
            &lay,
            lay.content_y,
            rx_h,
            sel == 0,
            Some(("download", pal.focus_ring)),
            &rx_title,
            600,
            &rx_sub,
            None,
            pal,
        );

        let staged_y = (lay.content_y + rx_h + lay.section_gap).min(lay.content_bottom);
        let staged_avail_h = lay.content_bottom.saturating_sub(staged_y);
        if inbox_ui.staged.is_empty() {
            if staged_avail_h >= lay.meta_lh.ceil() as u32 {
                let empty_msg = if lay.tiny {
                    "No pending imports. Add files to /data/study/Inbox or receive over Wi-Fi/USB."
                } else {
                    "No pending imports in Inbox. Files placed in /data/study/Inbox or received over Wi-Fi/USB appear here for review before importing."
                };
                let _ = tt.draw_text_styled(
                    fb,
                    lay.margin_x as i32,
                    staged_y as i32,
                    lay.avail_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    400,
                    false,
                    TextAlign::Left,
                    empty_msg,
                    pal.text_secondary,
                    staged_y as i32,
                    lay.content_bottom as i32,
                );
            }
        } else if staged_avail_h > 0 {
            let max_rows = fit_row_count(staged_avail_h, lay.single_row_h, lay.row_gap).max(1);
            let row_h = lay.single_row_h.min(staged_avail_h);
            let focus_staged = if sel == 0 {
                0
            } else {
                (sel - 1).min(inbox_ui.staged.len() - 1)
            };
            let (start, end) = compute_visible_window(inbox_ui.staged.len(), focus_staged, max_rows);
            let mut y = staged_y;
            for (off, item) in inbox_ui.staged[start..end].iter().enumerate() {
                if y + row_h > lay.content_bottom {
                    break;
                }
                let focused = sel == start + off + 1;
                let route_lbl = if w < 560 {
                    compact_inbox_route_label(item.route)
                } else {
                    item.route.label()
                };
                draw_single_line_row_on_fb(
                    fb,
                    tt,
                    icons,
                    &lay,
                    y,
                    row_h,
                    focused,
                    pal.bg_surface,
                    None,
                    &item.file_name,
                    pal.text_primary,
                    500,
                    Some((route_lbl, pal.focus_ring, 42)),
                    true,
                    pal,
                );
                y = y.saturating_add(row_h).saturating_add(lay.row_gap);
            }
        }

        draw_footer_on_fb(
            fb,
            tt,
            &lay,
            &[
                "A Accept / Toggle Receive · B Home · FN Help",
                "A Accept/Receive · B Home · FN Help",
                "A Accept/Recv · B Home",
            ],
            pal,
        );
    }

    fn render_youtube(&mut self, pal: &ThemePalette) {
        if self.youtube.tab == crate::youtube::YouTubeTab::Account {
            self.render_youtube_account(pal);
            return;
        }
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let text_scale = self.text_scale;
        let lay = compute_browse_screen_layout(w, h, text_scale, true);
        let fb = &mut self.fb;
        let tt = &mut self.tt;
        let icons = &mut self.icon_cache;
        let youtube = &mut self.youtube;

        let has_cookies = youtube.has_local_cookies();
        let hdr = if has_cookies {
            "YouTube · Local Cookies"
        } else {
            "YouTube"
        };
        let _ = tt.draw_text_single_line(
            fb,
            lay.margin_x as i32,
            lay.hdr_y as i32,
            lay.avail_w as f32,
            lay.hdr_px,
            lay.hdr_lh,
            600,
            TextAlign::Left,
            hdr,
            pal.text_primary,
            lay.hdr_y as i32,
            (lay.hdr_y + lay.hdr_h) as i32,
        );

        let tabs = crate::youtube::YouTubeTab::ALL;
        let tab_labels: [&str; 5] = [
            tabs[0].label(),
            tabs[1].label(),
            tabs[2].label(),
            tabs[3].label(),
            tabs[4].label(),
        ];
        let active_tab_idx = tabs.iter().position(|t| *t == youtube.tab).unwrap_or(0);
        let _ = render_tab_strip_on_fb(fb, tt, &lay, &tab_labels, active_tab_idx, true, pal);

        let mut y = lay.content_y;

        // Async loading or active/diagnostic playback banner (never blocks input — B cancels)
        if let Some(busy) = youtube.busy_status.as_deref() {
            let banner_h = lay.banner_h.min(lay.content_bottom.saturating_sub(y));
            if banner_h >= lay.meta_lh.ceil() as u32 {
                let banner = DirtyRect {
                    x: lay.margin_x,
                    y,
                    w: lay.avail_w,
                    h: banner_h,
                };
                fb.fill_rounded_rect(banner, lay.radius, pal.bg_elevated);
                let cancel_lbl = "B Cancel";
                let cancel_w = (tt
                    .measure_text_width(lay.meta_px, 600, cancel_lbl)
                    .ceil() as u32
                    + 2)
                .min(banner.w / 3);
                let right_edge = banner.x + banner.w.saturating_sub(lay.row_pad_x);
                let cancel_x = right_edge.saturating_sub(cancel_w);
                let ty = (y + banner_h.saturating_sub(lay.meta_lh.round() as u32) / 2) as i32;
                let _ = tt.draw_text_single_line(
                    fb,
                    cancel_x as i32,
                    ty,
                    cancel_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Right,
                    cancel_lbl,
                    pal.text_secondary,
                    y as i32,
                    (y + banner_h) as i32,
                );
                let left_x = banner.x + lay.row_pad_x;
                let left_w = cancel_x.saturating_sub(left_x + lay.col_gap).max(16);
                let _ = tt.draw_text_single_line(
                    fb,
                    left_x as i32,
                    ty,
                    left_w as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Left,
                    busy,
                    pal.focus_ring,
                    y as i32,
                    (y + banner_h) as i32,
                );
                y = (y + banner_h + lay.section_gap).min(lay.content_bottom);
            }
        } else if youtube.player.snapshot.running || youtube.player.snapshot.diag_note.is_some() {
            let banner_h = lay.banner_h.min(lay.content_bottom.saturating_sub(y));
            if banner_h >= lay.meta_lh.ceil() as u32 {
                let sp = &youtube.player.snapshot;
                let banner = DirtyRect {
                    x: lay.margin_x,
                    y,
                    w: lay.avail_w,
                    h: banner_h,
                };
                fb.fill_rounded_rect(banner, lay.radius, pal.bg_elevated);
                let txt = if lay.tiny {
                    youtube.player.status_banner_text(true)
                } else {
                    youtube_player_banner_text(&youtube.player, youtube.keep_screen_on_video)
                };
                let banner_col = match sp.diag_state {
                    crate::mpv_ipc::PlaybackDiagState::Error
                    | crate::mpv_ipc::PlaybackDiagState::EarlyExit => pal.status_error,
                    crate::mpv_ipc::PlaybackDiagState::BufferingOrStalled => pal.anki_learn,
                    _ => pal.focus_ring,
                };
                let ty = (y + banner_h.saturating_sub(lay.meta_lh.round() as u32) / 2) as i32;
                let _ = tt.draw_text_single_line(
                    fb,
                    (banner.x + lay.row_pad_x) as i32,
                    ty,
                    banner.w.saturating_sub(lay.row_pad_x.saturating_mul(2)) as f32,
                    lay.meta_px,
                    lay.meta_lh,
                    600,
                    TextAlign::Left,
                    &txt,
                    banner_col,
                    y as i32,
                    (y + banner_h) as i32,
                );
                y = (y + banner_h + lay.section_gap).min(lay.content_bottom);
            }
        }

        let body_avail_h = lay.content_bottom.saturating_sub(y);
        match youtube.tab {
            crate::youtube::YouTubeTab::Downloads => {
                if youtube.downloads.is_empty() {
                    if body_avail_h >= lay.meta_lh.ceil() as u32 {
                        let msg = youtube_empty_downloads_message(lay.tiny);
                        let px = if lay.tiny { lay.meta_px } else { lay.row_px * 0.9 };
                        let lh = if lay.tiny { lay.meta_lh } else { lay.row_lh };
                        let top_pad = if lay.tiny {
                            lay.section_gap
                        } else {
                            lay.section_gap.saturating_mul(2)
                        };
                        let msg_y = (y + top_pad).min(lay.content_bottom);
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.margin_x as i32,
                            msg_y as i32,
                            lay.avail_w as f32,
                            px,
                            lh,
                            400,
                            false,
                            TextAlign::Center,
                            msg,
                            pal.text_secondary,
                            y as i32,
                            lay.content_bottom as i32,
                        );
                    }
                } else if body_avail_h > 0 {
                    let max_rows = fit_row_count(body_avail_h, lay.single_row_h, lay.row_gap).max(1);
                    let row_h = lay.single_row_h.min(body_avail_h);
                    let focused_idx = youtube.selected_idx.min(youtube.downloads.len() - 1);
                    let (start, end) =
                        compute_visible_window(youtube.downloads.len(), focused_idx, max_rows);
                    for (off, vid) in youtube.downloads[start..end].iter().enumerate() {
                        if y + row_h > lay.content_bottom {
                            break;
                        }
                        let focused = start + off == focused_idx;
                        let sz = crate::sys_tools::format_bytes(vid.size_bytes);
                        draw_single_line_row_on_fb(
                            fb,
                            tt,
                            icons,
                            &lay,
                            y,
                            row_h,
                            focused,
                            pal.bg_surface,
                            Some("play"),
                            &vid.title,
                            pal.text_primary,
                            500,
                            Some((&sz, pal.text_secondary, 32)),
                            true,
                            pal,
                        );
                        y = y.saturating_add(row_h).saturating_add(lay.row_gap);
                    }
                }
            }
            crate::youtube::YouTubeTab::Search => {
                // Row 0 is ALWAYS "New Search..."
                let r0_h = lay.compact_row_h.min(body_avail_h);
                if r0_h > 0 {
                    let new_lbl = if youtube.search_query.is_empty() {
                        if w < 380 {
                            "New Search... (A)".to_string()
                        } else {
                            "New Search... (press A to type query)".to_string()
                        }
                    } else if w < 380 {
                        format!("New Search ('{}')", youtube.search_query)
                    } else {
                        format!("New Search... (last: '{}')", youtube.search_query)
                    };
                    draw_single_line_row_on_fb(
                        fb,
                        tt,
                        icons,
                        &lay,
                        y,
                        r0_h,
                        youtube.selected_idx == 0,
                        pal.bg_elevated,
                        None,
                        &new_lbl,
                        pal.focus_ring,
                        600,
                        None,
                        false,
                        pal,
                    );
                    y = (y + r0_h + lay.row_gap).min(lay.content_bottom);
                }

                let results_avail_h = lay.content_bottom.saturating_sub(y);
                if !youtube.search_results.is_empty() && results_avail_h > 0 {
                    let max_rows =
                        fit_row_count(results_avail_h, lay.two_line_row_h, lay.row_gap).max(1);
                    let row_h = lay.two_line_row_h.min(results_avail_h);
                    let sel = youtube.selected_idx.min(youtube.search_results.len());
                    let focus_list = if sel == 0 {
                        0
                    } else {
                        (sel - 1).min(youtube.search_results.len() - 1)
                    };
                    let (start, end) =
                        compute_visible_window(youtube.search_results.len(), focus_list, max_rows);
                    for (off, item) in youtube.search_results[start..end].iter().enumerate() {
                        if y + row_h > lay.content_bottom {
                            break;
                        }
                        let row_idx = 1 + start + off;
                        let dur = format!(
                            "{:02}:{:02}",
                            item.duration_secs / 60,
                            item.duration_secs % 60
                        );
                        draw_two_line_row_on_fb(
                            fb,
                            tt,
                            icons,
                            &lay,
                            y,
                            row_h,
                            sel == row_idx,
                            None,
                            &item.title,
                            500,
                            &item.channel,
                            Some(&dur),
                            pal,
                        );
                        y = y.saturating_add(row_h).saturating_add(lay.row_gap);
                    }
                } else if !youtube.search_history.is_empty() && results_avail_h > 0 {
                    let lbl_h = lay.meta_lh.ceil() as u32;
                    if y + lbl_h <= lay.content_bottom {
                        let hist_hdr = youtube_search_history_heading(w);
                        let _ = tt.draw_text_single_line(
                            fb,
                            lay.margin_x as i32,
                            y as i32,
                            lay.avail_w as f32,
                            lay.meta_px,
                            lay.meta_lh,
                            600,
                            TextAlign::Left,
                            hist_hdr,
                            pal.text_secondary,
                            y as i32,
                            (y + lbl_h) as i32,
                        );
                        y = (y + lbl_h + lay.inner_gap).min(lay.content_bottom);
                    }
                    let hist_avail_h = lay.content_bottom.saturating_sub(y);
                    if hist_avail_h > 0 {
                        let max_rows =
                            fit_row_count(hist_avail_h, lay.compact_row_h, lay.row_gap).max(1);
                        let row_h = lay.compact_row_h.min(hist_avail_h);
                        let sel = youtube.selected_idx.min(youtube.search_history.len());
                        let focus_list = if sel == 0 {
                            0
                        } else {
                            (sel - 1).min(youtube.search_history.len() - 1)
                        };
                        let (start, end) = compute_visible_window(
                            youtube.search_history.len(),
                            focus_list,
                            max_rows,
                        );
                        for (off, q) in youtube.search_history[start..end].iter().enumerate() {
                            if y + row_h > lay.content_bottom {
                                break;
                            }
                            let row_idx = 1 + start + off;
                            draw_single_line_row_on_fb(
                                fb,
                                tt,
                                icons,
                                &lay,
                                y,
                                row_h,
                                sel == row_idx,
                                pal.bg_surface,
                                None,
                                q,
                                pal.text_primary,
                                500,
                                None,
                                false,
                                pal,
                            );
                            y = y.saturating_add(row_h).saturating_add(lay.row_gap);
                        }
                    }
                } else if results_avail_h >= lay.meta_lh.ceil() as u32 {
                    let msg = if lay.tiny {
                        "No search history yet.\nPress A on New Search above."
                    } else {
                        "No search history yet.\nSelect New Search... above and press A to search YouTube."
                    };
                    let px = if lay.tiny { lay.meta_px } else { lay.row_px * 0.9 };
                    let lh = if lay.tiny { lay.meta_lh } else { lay.row_lh };
                    let msg_y = (y + lay.section_gap).min(lay.content_bottom);
                    let _ = tt.draw_text_styled(
                        fb,
                        lay.margin_x as i32,
                        msg_y as i32,
                        lay.avail_w as f32,
                        px,
                        lh,
                        400,
                        false,
                        TextAlign::Center,
                        msg,
                        pal.text_secondary,
                        y as i32,
                        lay.content_bottom as i32,
                    );
                }
            }
            crate::youtube::YouTubeTab::Home | crate::youtube::YouTubeTab::Subscriptions => {
                let items = if youtube.tab == crate::youtube::YouTubeTab::Home {
                    &youtube.home_results
                } else {
                    &youtube.subs_results
                };
                if items.is_empty() {
                    if body_avail_h >= lay.meta_lh.ceil() as u32 {
                        let msg = if has_cookies {
                            if lay.tiny {
                                format!(
                                    "Local cookies saved (unverified).\nPress A to load {} over Wi-Fi.",
                                    youtube.tab.label()
                                )
                            } else {
                                format!(
                                    "YouTube {} · Local cookies saved (unverified)\nPress A to try loading your personal {} feed over Wi-Fi.",
                                    youtube.tab.label(),
                                    youtube.tab.label()
                                )
                            }
                        } else if lay.tiny {
                            format!(
                                "No local cookies (import on Account).\nSearch & Downloads work without cookies.\nmpv: {} · yt-dlp: {}",
                                if crate::mpv_ipc::MpvController::is_available() { "ready" } else { "missing" },
                                if crate::youtube::YouTubeState::ytdlp_available() { "ready" } else { "missing" }
                            )
                        } else {
                            format!(
                                "YouTube {} · No local cookies\nImport a locally staged cookies.txt on Account for Home & Subs.\nSearch & Downloads work without cookies. (mpv: {} · yt-dlp: {})",
                                youtube.tab.label(),
                                if crate::mpv_ipc::MpvController::is_available() { "ready" } else { "missing" },
                                if crate::youtube::YouTubeState::ytdlp_available() { "ready" } else { "missing" }
                            )
                        };
                        let px = if lay.tiny { lay.meta_px } else { lay.row_px * 0.88 };
                        let lh = if lay.tiny { lay.meta_lh } else { lay.row_lh };
                        let top_pad = if lay.tiny {
                            lay.section_gap
                        } else {
                            lay.section_gap.saturating_mul(2)
                        };
                        let msg_y = (y + top_pad).min(lay.content_bottom);
                        let _ = tt.draw_text_styled(
                            fb,
                            lay.margin_x as i32,
                            msg_y as i32,
                            lay.avail_w as f32,
                            px,
                            lh,
                            400,
                            false,
                            TextAlign::Center,
                            &msg,
                            pal.text_secondary,
                            y as i32,
                            lay.content_bottom as i32,
                        );
                    }
                } else if body_avail_h > 0 {
                    let max_rows =
                        fit_row_count(body_avail_h, lay.two_line_row_h, lay.row_gap).max(1);
                    let row_h = lay.two_line_row_h.min(body_avail_h);
                    let focused_idx = youtube.selected_idx.min(items.len() - 1);
                    let (start, end) = compute_visible_window(items.len(), focused_idx, max_rows);
                    for (off, item) in items[start..end].iter().enumerate() {
                        if y + row_h > lay.content_bottom {
                            break;
                        }
                        let dur = format!(
                            "{:02}:{:02}",
                            item.duration_secs / 60,
                            item.duration_secs % 60
                        );
                        draw_two_line_row_on_fb(
                            fb,
                            tt,
                            icons,
                            &lay,
                            y,
                            row_h,
                            start + off == focused_idx,
                            None,
                            &item.title,
                            500,
                            &item.channel,
                            Some(&dur),
                            pal,
                        );
                        y = y.saturating_add(row_h).saturating_add(lay.row_gap);
                    }
                }
            }
            crate::youtube::YouTubeTab::Account => {}
        }

        if youtube.player.is_active() {
            let scr_state = if youtube.keep_screen_on_video { "ON" } else { "OFF" };
            let foot_full = media_active_hint_with_screen_on(
                false,
                youtube.player.audio_only,
                youtube.keep_screen_on_video,
            );
            let foot_med = if youtube.player.audio_only {
                "A Play · L/R Seek · Y Actions · B Stop".to_string()
            } else {
                format!("A Play · Y Actions (Scr:{scr_state}) · B Stop")
            };
            draw_footer_on_fb(
                fb,
                tt,
                &lay,
                &[&foot_full, &foot_med, "A Play · Y Actions · B Stop"],
                pal,
            );
        } else {
            let foot = youtube_idle_footer_candidates(youtube);
            draw_footer_on_fb(fb, tt, &lay, &foot, pal);
        }
    }

    fn render_youtube_account(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let has_cookies = self.youtube.has_local_cookies();
        let rows = self.youtube.account_rows();
        self.youtube.clamp_selection();
        let lay = compute_youtube_account_layout(w, h, self.text_scale, rows.len());
        let tiny = w <= 360 || h <= 260;

        let hdr = if has_cookies {
            "YouTube · Local cookies"
        } else {
            "YouTube · Account"
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.hdr_y as i32,
            lay.avail_w as f32,
            lay.hdr_px,
            lay.hdr_lh,
            600,
            TextAlign::Left,
            hdr,
            pal.text_primary,
            lay.hdr_y as i32,
            (lay.hdr_y + lay.hdr_lh.ceil() as u32 + 2) as i32,
        );

        let tab_w = (lay.avail_w.saturating_sub(lay.tabs_gap.saturating_mul(4))) / 5;
        for (i, tab) in crate::youtube::YouTubeTab::ALL.iter().enumerate() {
            let active = *tab == self.youtube.tab;
            let rect = DirtyRect {
                x: lay.margin_x + (i as u32) * (tab_w + lay.tabs_gap),
                y: lay.tabs_y,
                w: tab_w,
                h: lay.tabs_h,
            };
            self.fb.fill_rounded_rect(
                rect,
                if tiny { RADIUS_SM } else { RADIUS_MD },
                if active { pal.focus_ring } else { pal.bg_surface },
            );
            let col = if active { pal.bg_canvas } else { pal.text_primary };
            let lbl_y = (rect.y + rect.h.saturating_sub(lay.tabs_lh.round() as u32) / 2) as i32;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                rect.x as i32,
                lbl_y,
                rect.w as f32,
                lay.tabs_px,
                lay.tabs_lh,
                600,
                TextAlign::Center,
                tab.label(),
                col,
                rect.y as i32,
                (rect.y + rect.h) as i32,
            );
        }

        let status_txt = if has_cookies {
            if tiny {
                "Local 0600 cookies (unverified)"
            } else {
                "Status: Local cookies saved (0600, unverified until used online)"
            }
        } else if tiny {
            "No local cookies saved"
        } else {
            "Status: No local cookies (Search & Downloads work without cookies)"
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.status_y as i32,
            lay.avail_w as f32,
            lay.meta_px,
            lay.meta_lh,
            600,
            TextAlign::Left,
            status_txt,
            if has_cookies { pal.focus_ring } else { pal.text_secondary },
            lay.status_y as i32,
            (lay.status_y + lay.status_h) as i32,
        );

        let source_txt = match crate::inbox::resolve_staged_youtube_cookie_file(&self.col_dir) {
            crate::inbox::StagedCookieLookup::Unique(p) => {
                format!(
                    "Source: {}",
                    crate::inbox::format_staged_cookie_source(&self.col_dir, &p)
                )
            }
            crate::inbox::StagedCookieLookup::None => {
                if tiny {
                    "Source: None (stage Inbox/cookies.txt)".to_string()
                } else {
                    "Staged source: None (stage /data/study/Inbox/cookies.txt)".to_string()
                }
            }
            crate::inbox::StagedCookieLookup::Ambiguous(names) => {
                if tiny {
                    format!("Source: {} files found (keep 1)", names.len())
                } else {
                    let preview = names.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
                    format!("Ambiguous staged files ({}): keep only one", preview)
                }
            }
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.source_y as i32,
            lay.avail_w as f32,
            lay.meta_px,
            lay.meta_lh,
            400,
            TextAlign::Left,
            &source_txt,
            pal.text_secondary,
            lay.source_y as i32,
            (lay.source_y + lay.source_h) as i32,
        );

        let mut ry = lay.rows_y;
        let row_pad_x = if tiny { 10u32 } else { 18u32 };
        for (i, row) in rows.iter().enumerate() {
            let focused = i == self.youtube.selected_idx;
            let rect = DirtyRect {
                x: lay.margin_x,
                y: ry,
                w: lay.avail_w,
                h: lay.row_h,
            };
            self.draw_focus_box(
                rect,
                if tiny { RADIUS_SM } else { RADIUS_MD },
                focused,
                pal.bg_surface,
                pal,
            );
            let col = if row.destructive { pal.anki_learn } else { pal.text_primary };
            let text_y = (ry + lay.row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                (rect.x + row_pad_x) as i32,
                text_y,
                rect.w.saturating_sub(row_pad_x.saturating_mul(2)) as f32,
                lay.row_px,
                lay.row_lh,
                500,
                TextAlign::Left,
                row.label,
                col,
                ry as i32,
                (ry + lay.row_h) as i32,
            );
            ry += lay.row_step;
        }

        let guide = if tiny {
            "USB/SD or SCP -> Inbox/cookies.txt\nImport here only (no Wi-Fi HTTP/Inbox)."
        } else {
            "Private local cookie import (no plaintext Wi-Fi HTTP upload):\n\
1. On a computer, export Netscape cookies.txt from a Private tab, then close it.\n\
2. Copy via USB/SD or SCP to /data/study/Inbox/cookies.txt (leave only one file).\n\
3. Select Import/Replace above (hidden in Files/Reader; never Inbox Accept)."
        };
        if lay.guide_h >= lay.guide_lh.ceil() as u32 {
            let _ = self.tt.draw_text_styled(
                &mut self.fb,
                lay.margin_x as i32,
                lay.guide_y as i32,
                lay.avail_w as f32,
                lay.guide_px,
                lay.guide_lh,
                400,
                false,
                TextAlign::Left,
                guide,
                pal.text_secondary,
                lay.guide_y as i32,
                (lay.guide_y + lay.guide_h) as i32,
            );
        }

        let hint = "A Select · B Back · L1/R1 Tabs";
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.foot_y as i32,
            lay.avail_w as f32,
            lay.foot_px,
            lay.foot_lh,
            400,
            TextAlign::Center,
            hint,
            pal.text_secondary,
            lay.foot_y as i32,
            (lay.foot_y + lay.foot_h).min(h) as i32,
        );
    }

    fn render_settings(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        if self.settings_page == SettingsPage::SavedWifi {
            self.render_saved_wifi_settings(pal);
            return;
        }
        let compact = w < 640 || h < 520;
        let m = if compact { if w <= 360 { 12u32 } else { 16u32 } } else { 48u32 };
        let avail_w = w.saturating_sub(m.saturating_mul(2)).max(w.min(120)).max(1);
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);
        let title_y = if compact { 32u32 } else { 52u32 };
        let title_px = if compact { (hd.px * 0.58).clamp(18.0, 26.0) } else { hd.px * 0.9 };
        let title_lh = if compact { (title_px * 1.25).ceil() } else { hd.line_h };
        let content_top = if compact { title_y + title_lh.ceil() as u32 + 6 } else { 132u32 };
        let row_px = if compact { (rw.px * 0.72).clamp(14.0, 20.0) } else { rw.px * 0.92 };
        let row_lh = if compact { (row_px * 1.25).ceil() } else { rw.line_h };
        let meta_px = if compact { (mt.px * 0.78).clamp(13.0, 18.0) } else { mt.px };
        let meta_lh = if compact { (meta_px * 1.25).ceil() } else { mt.line_h };

        let title = if self.settings_page == SettingsPage::Root {
            "Settings".to_string()
        } else {
            format!("< Settings  ·  {}", self.settings_page.title())
        };
        let _ = self.tt.draw_text_single_line(&mut self.fb, m as i32, title_y as i32, avail_w as f32, title_px, title_lh, 600, TextAlign::Left, &title, pal.text_primary, 0, content_top as i32);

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
            if compact {
                let mut flat: Vec<(usize, &str, &str, &str)> = Vec::with_capacity(8);
                for grp in groups {
                    for (idx, ic, name, val) in *grp {
                        flat.push((*idx, *ic, *name, val.as_str()));
                    }
                }
                let row_h = if h <= 280 { 36u32 } else { 46u32 };
                let row_step = row_h + 4;
                let max_vis = ((h.saturating_sub(content_top + 6)) / row_step).max(1) as usize;
                let clamped = self.settings_idx.min(flat.len().saturating_sub(1));
                let start = if clamped >= max_vis { clamped + 1 - max_vis } else { 0 };
                let ic_sz = if row_h <= 38 { 18u32 } else { 22u32 };
                let val_w = (avail_w * 40 / 100).clamp(64, 200);
                let mut ry = content_top;
                for i in start..(start + max_vis).min(flat.len()) {
                    let (idx, ic, name, val) = flat[i];
                    let focused = idx == clamped;
                    let rect = DirtyRect { x: m, y: ry, w: avail_w, h: row_h };
                    self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (m + 10) as i32, (ry + row_h.saturating_sub(ic_sz) / 2) as i32, ic_sz, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + row_h).min(h) as i32;
                    let lbl_x = m + 10 + ic_sz + 8;
                    let val_x = m + avail_w.saturating_sub(val_w + 10);
                    let lbl_w = val_x.saturating_sub(lbl_x + 6).max(48) as f32;
                    let name_y = (ry + row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
                    let val_y = (ry + row_h.saturating_sub(meta_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, name_y, lbl_w, row_px, row_lh, 400, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, val_y, val_w as f32, meta_px, meta_lh, 400, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
                    ry += row_step;
                }
            } else {
                let mut gy = content_top;
                let row_h = ((h.saturating_sub(content_top + 16 + 3 * 8 + 2 * 16 + 8 * 4)) / 8).clamp(44, 66);
                let val_w = (avail_w * 42 / 100).clamp(120, 420);
                let val_x = m + avail_w.saturating_sub(val_w + 14);
                let lbl_x = m + 62;
                let lbl_w = val_x.saturating_sub(lbl_x + 12).max(120) as f32;
                for grp in groups {
                    let gh = (grp.len() as u32) * (row_h + 4) + 8;
                    let gpanel = DirtyRect { x: m, y: gy, w: avail_w, h: gh };
                    self.fb.fill_rounded_rect(gpanel, RADIUS_LG, pal.bg_surface);
                    self.fb.stroke_rounded_rect_inset(gpanel, RADIUS_LG, 1.0, pal.border_subtle);
                    let mut ry = gy + 6;
                    for (idx, ic, name, val) in *grp {
                        let focused = *idx == self.settings_idx;
                        let rect = DirtyRect { x: m + 6, y: ry, w: avail_w.saturating_sub(12), h: row_h };
                        self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_surface, pal);
                        self.fb.draw_icon(&mut self.icon_cache, ic, (m + 24) as i32, (ry + row_h.saturating_sub(24) / 2) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                        let clip_y0 = ry as i32;
                        let clip_y1 = (ry + row_h).min(h) as i32;
                        let name_y = (ry + row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
                        let val_y = (ry + row_h.saturating_sub(meta_lh.round() as u32) / 2) as i32;
                        let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, name_y, lbl_w, row_px, row_lh, 400, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, val_y, val_w as f32, meta_px, meta_lh, 400, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
                        ry += row_h + 4;
                    }
                    gy += gh + 16;
                }
            }
            return;
        }

        // Submenus
        let mut rows: Vec<(&str, String, String)> = Vec::new();
        match self.settings_page {
            SettingsPage::Display => {
                for item in self.display_settings_items() {
                    rows.push((item.icon, item.label.to_string(), item.value));
                }
            }
            SettingsPage::Network => {
                let conn = match (crate::sys_tools::current_wifi_ssid(), crate::sys_tools::current_wifi_ipv4()) {
                    (Some(ssid), Some(ip)) => format!("{ssid} · {ip}"),
                    (Some(ssid), None) => format!("{ssid} (no IP)"),
                    (None, _) => "Not connected".into(),
                };
                let saved_n = self.load_saved_wifi_ssids().len();
                let saved_lbl = if saved_n == 0 { "None · Inspect >".into() } else { format!("{saved_n} saved · Inspect >") };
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
                    for net in &self.wifi_networks {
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
                for item in self.study_settings_items() {
                    rows.push((item.icon, item.label.to_string(), item.value));
                }
            }
            SettingsPage::Storage => {
                let st = self.storage_cache.clone().unwrap_or_else(|| crate::sys_tools::StorageBreakdown::scan(&self.files.root_dir));
                let bar_y = content_top;
                let bar_h = if compact { 38u32 } else { 52u32 };
                let bar = DirtyRect { x: m, y: bar_y, w: avail_w, h: bar_h };
                self.fb.fill_rounded_rect(bar, RADIUS_MD, pal.bg_surface);
                let frac = if st.data_total > 0 { (st.data_used as f32 / st.data_total as f32).clamp(0.0, 1.0) } else { 0.0 };
                let track_w = avail_w.saturating_sub(24).max(40);
                let track_h = if compact { 8u32 } else { 10u32 };
                let track = DirtyRect { x: m + 12, y: bar_y + bar_h.saturating_sub(track_h + 6), w: track_w, h: track_h };
                self.fb.fill_rounded_rect(track, 4.0, pal.border_subtle);
                let fw = ((track.w as f32) * frac).round().max(6.0) as u32;
                self.fb.fill_rounded_rect(DirtyRect { x: track.x, y: track.y, w: fw.min(track.w), h: track_h }, 4.0, pal.accent_solid);
                let cap_s = format!(
                    "Study Data (/data): {} used / {} total ({} free)",
                    crate::sys_tools::format_bytes(st.data_used),
                    crate::sys_tools::format_bytes(st.data_total),
                    crate::sys_tools::format_bytes(st.data_avail)
                );
                let _ = self.tt.draw_text_single_line(&mut self.fb, (m + 12) as i32, (bar_y + 4) as i32, track_w as f32, meta_px * 0.9, meta_lh, 600, TextAlign::Left, &cap_s, pal.text_primary, bar_y as i32, track.y as i32);

                let act_h = if compact { 32u32 } else { 64u32 };
                let act_gap = if compact { 4u32 } else { 6u32 };
                let acts_total_h = act_h * 2 + act_gap + if compact { 6 } else { 16 };
                let acts_y = h.saturating_sub(acts_total_h).max(bar_y + bar_h + 8);
                let cat_step = if compact { 26u32 } else { 48u32 };
                let val_w = (avail_w * 36 / 100).clamp(72, 240);
                let val_x = m + avail_w.saturating_sub(val_w + 10);
                let lbl_x = m + 10;
                let lbl_w = val_x.saturating_sub(lbl_x + 8).max(48) as f32;

                let mut cy = bar_y + bar_h + if compact { 6 } else { 12 };
                for (name, bytes) in &st.categories {
                    if cy + cat_step > acts_y.saturating_sub(4) {
                        break;
                    }
                    self.fb.draw_hline(m, cy + cat_step.saturating_sub(4), avail_w, pal.border_subtle);
                    let ty = (cy + cat_step.saturating_sub(meta_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, ty, lbl_w, meta_px, meta_lh, 400, TextAlign::Left, name, pal.text_primary, cy as i32, (cy + cat_step) as i32);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, ty, val_w as f32, meta_px, meta_lh, 600, TextAlign::Right, &crate::sys_tools::format_bytes(*bytes), pal.text_secondary, cy as i32, (cy + cat_step) as i32);
                    cy += cat_step;
                }
                if cy + cat_step <= acts_y.saturating_sub(4) {
                    let root_s = format!("{} / {}", crate::sys_tools::format_bytes(st.root_used), crate::sys_tools::format_bytes(st.root_total));
                    let ty = (cy + cat_step.saturating_sub(meta_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, ty, lbl_w, meta_px, meta_lh, 400, TextAlign::Left, "System OS (/)", pal.text_secondary, cy as i32, (cy + cat_step) as i32);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, ty, val_w as f32, meta_px, meta_lh, 400, TextAlign::Right, &root_s, pal.text_secondary, cy as i32, (cy + cat_step) as i32);
                }

                // Two action buttons anchored cleanly at bottom
                let acts = [("Refresh storage", 0usize), ("Clear memory caches", 1usize)];
                let mut ay = acts_y;
                for (lbl, i) in acts {
                    if ay + act_h > h {
                        break;
                    }
                    let focused = i == self.settings_sub_idx;
                    let rect = DirtyRect { x: m, y: ay, w: avail_w, h: act_h };
                    self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
                    let ty = (ay + act_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (m + 16) as i32, ty, avail_w.saturating_sub(32) as f32, row_px, row_lh, 500, TextAlign::Left, lbl, pal.text_primary, ay as i32, (ay + act_h) as i32);
                    ay += act_h + act_gap;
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
                let tiny_batt = compact && h <= 260;
                let rbtn_h = if compact { 34u32 } else { 64u32 };
                let rbtn_y_max = h.saturating_sub(rbtn_h + if compact { 6 } else { 20 });
                let stat_step = if compact { if h <= 260 { 26u32 } else { 34u32 } } else { 58u32 };
                let stat_h = stat_step.saturating_sub(if tiny_batt { 2 } else { 4 });
                let k_px = if tiny_batt { (row_px * 0.72).clamp(12.5, 14.5) } else { row_px * 0.95 };
                let k_lh = if tiny_batt { (k_px * 1.25).ceil() } else { row_lh };
                let v_px = if tiny_batt { (meta_px * 0.78).clamp(12.0, 14.0) } else { meta_px };
                let v_lh = if tiny_batt { (v_px * 1.25).ceil() } else { meta_lh };
                let k_w = (avail_w * 44 / 100).clamp(80, 340);
                let v_w = avail_w.saturating_sub(k_w + 18).max(60);
                let v_x = m + avail_w.saturating_sub(v_w + 8);
                let mut by = content_top;
                for (k, v) in stats_rows {
                    if by + stat_h > rbtn_y_max.saturating_sub(4) {
                        break;
                    }
                    self.fb.draw_hline(m, by + stat_h, avail_w, pal.border_subtle);
                    let ky = (by + stat_h.saturating_sub(k_lh.round() as u32) / 2) as i32;
                    let vy = (by + stat_h.saturating_sub(v_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (m + 8) as i32, ky, k_w as f32, k_px, k_lh, 400, TextAlign::Left, k, pal.text_secondary, by as i32, (by + stat_h) as i32);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, v_x as i32, vy, v_w as f32, v_px, v_lh, 600, TextAlign::Right, &v, pal.text_primary, by as i32, (by + stat_h) as i32);
                    by += stat_step;
                }
                // Battery % history sparkline box (sized strictly between stats and lifetime footer)
                let chart_gap = if compact { 6u32 } else { 16u32 };
                let chart_y = by + if compact { 4u32 } else { 14u32 };
                let chart_h = rbtn_y_max.saturating_sub(chart_y + chart_gap).min(220);
                if chart_h >= 28 {
                    let chart = DirtyRect { x: m, y: chart_y, w: avail_w, h: chart_h };
                    self.fb.fill_rounded_rect(chart, RADIUS_MD, pal.bg_surface);
                    self.fb.stroke_rounded_rect_inset(chart, RADIUS_MD, 1.0, pal.border_subtle);
                    let hdr_h = if chart.h >= 54 {
                        let _ = self.tt.draw_text_single_line(&mut self.fb, (chart.x + 16) as i32, (chart.y + 8) as i32, chart.w.saturating_sub(32) as f32, meta_px * 0.9, meta_lh, 600, TextAlign::Left, "Battery level over time (%)", pal.text_secondary, chart.y as i32, (chart.y + 38).min(h) as i32);
                        34u32
                    } else {
                        6u32
                    };
                    let plot_h = chart.h.saturating_sub(hdr_h + 12).max(4);
                    let n = self.battery_history.samples.len().min(48);
                    if n > 0 {
                        let slice = &self.battery_history.samples[self.battery_history.samples.len() - n..];
                        let inner_w = chart.w.saturating_sub(32).max(n as u32);
                        let bar_w = (inner_w / (n as u32).max(1)).clamp(3, 24);
                        for (i, smp) in slice.iter().enumerate() {
                            let bh = (((smp.pct as f32) / 100.0) * (plot_h as f32)).round().clamp(2.0, plot_h as f32) as u32;
                            let bx = chart.x + 16 + (i as u32) * bar_w;
                            if bx >= chart.x + chart.w.saturating_sub(12) {
                                break;
                            }
                            let by_bar = (chart.y + chart.h).saturating_sub(8 + bh);
                            self.fb.fill_rounded_rect(DirtyRect { x: bx, y: by_bar, w: bar_w.saturating_sub(2).max(2), h: bh }, 2.0, pal.accent_solid);
                        }
                    }
                }
                let rbtn_y = if chart_h >= 28 {
                    (chart_y + chart_h + chart_gap).min(rbtn_y_max)
                } else {
                    rbtn_y_max
                };
                let rbtn = DirtyRect { x: m, y: rbtn_y, w: avail_w, h: rbtn_h };
                self.draw_focus_box(rbtn, RADIUS_MD, true, pal.bg_canvas, pal);
                let cyc_s = format!(
                    "Lifetime: {:.2} cycles · {:.1}h logged · {} boots (auto-recorded)",
                    self.battery_history.lifetime.charge_cycles(),
                    self.battery_history.lifetime.total_uptime_secs as f64 / 3600.0,
                    self.battery_history.lifetime.boot_count
                );
                let cyc_y = (rbtn.y + rbtn.h.saturating_sub(meta_lh.round() as u32) / 2) as i32;
                let _ = self.tt.draw_text_single_line(&mut self.fb, (rbtn.x + 16) as i32, cyc_y, rbtn.w.saturating_sub(32) as f32, meta_px * 0.92, meta_lh, 500, TextAlign::Left, &cyc_s, pal.text_secondary, rbtn.y as i32, (rbtn.y + rbtn.h).min(h) as i32);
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
            SettingsPage::Root | SettingsPage::SavedWifi => {}
        }

        let row_h = if compact { if h <= 280 { 36u32 } else { 46u32 } } else { 68u32 };
        let row_step = row_h + 4;
        let max_vis = ((h.saturating_sub(content_top + 8)) / row_step).max(1) as usize;
        let clamped_sub_idx = if rows.is_empty() {
            0
        } else {
            self.settings_sub_idx.min(rows.len() - 1)
        };
        let start = if clamped_sub_idx >= max_vis {
            clamped_sub_idx + 1 - max_vis
        } else {
            0
        };
        let ic_sz = if compact && row_h <= 38 { 18u32 } else { 24u32 };
        let val_w = (avail_w * 42 / 100).clamp(72, 320);
        let lbl_x = m + if compact { 10 + ic_sz + 8 } else { 60 };
        let val_x = m + avail_w.saturating_sub(val_w + if compact { 10 } else { 20 });
        let lbl_w = val_x.saturating_sub(lbl_x + 8).max(56) as f32;
        let mut y = content_top;
        for i in start..(start + max_vis).min(rows.len()) {
            let (ic, name, val) = &rows[i];
            let focused = i == clamped_sub_idx;
            let rect = DirtyRect { x: m, y, w: avail_w, h: row_h };
            self.draw_focus_box(rect, RADIUS_MD, focused, pal.bg_canvas, pal);
            let ic_x = m + if compact { 10 } else { 20 };
            self.fb.draw_icon(&mut self.icon_cache, ic, ic_x as i32, (y + row_h.saturating_sub(ic_sz) / 2) as i32, ic_sz, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
            let clip_y0 = y as i32;
            let clip_y1 = (y + row_h).min(h) as i32;
            let name_y = (y + row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
            let val_y = (y + row_h.saturating_sub(meta_lh.round() as u32) / 2) as i32;
            let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, name_y, lbl_w, row_px, row_lh, 400, TextAlign::Left, name, pal.text_primary, clip_y0, clip_y1);
            let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, val_y, val_w as f32, meta_px, meta_lh, 400, TextAlign::Right, val, pal.text_secondary, clip_y0, clip_y1);
            y += row_step;
        }
    }

    fn render_saved_wifi_settings(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        let lay = compute_saved_wifi_layout(w, h, self.text_scale);
        let n_ssids = self.saved_wifi_ssids.len();
        let total_rows = self.settings_sub_row_count();
        let clamped_sub_idx = self.settings_sub_idx.min(total_rows.saturating_sub(1));
        let (start, end) = compute_visible_window(total_rows, clamped_sub_idx, lay.max_vis);

        let title = if lay.tiny {
            "< Saved Wi-Fi"
        } else if lay.compact {
            "< Saved Wi-Fi Networks"
        } else {
            "< Settings  ·  Saved Wi-Fi Networks"
        };
        let pos_lbl = if n_ssids > 0 {
            format!("{}/{}", clamped_sub_idx + 1, total_rows)
        } else {
            String::new()
        };
        let counter_w = if pos_lbl.is_empty() {
            0
        } else {
            (self.tt.measure_text_width(lay.meta_px, 500, &pos_lbl).ceil() as u32 + 4)
                .min(lay.avail_w / 3)
        };
        let title_w = if counter_w > 0 {
            lay.avail_w.saturating_sub(counter_w + 8)
        } else {
            lay.avail_w
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.title_y as i32,
            title_w as f32,
            lay.title_px,
            lay.title_lh,
            600,
            TextAlign::Left,
            title,
            pal.text_primary,
            0,
            lay.content_top as i32,
        );
        if counter_w > 0 {
            let pos_y = (lay.title_y
                + (lay.title_lh.ceil() as u32).saturating_sub(lay.meta_lh.round() as u32) / 2)
                as i32;
            let pos_x = lay.margin_x + lay.avail_w.saturating_sub(counter_w);
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                pos_x as i32,
                pos_y,
                counter_w as f32,
                lay.meta_px,
                lay.meta_lh,
                500,
                TextAlign::Right,
                &pos_lbl,
                pal.text_secondary,
                0,
                lay.content_top as i32,
            );
        }

        let right_edge = lay.margin_x + lay.avail_w.saturating_sub(lay.ic_pad);
        let lbl_x = lay.margin_x + lay.ic_pad + lay.icon_sz + lay.ic_gap;
        let avail_text = right_edge.saturating_sub(lbl_x).max(48);
        let mut y = lay.content_top;
        for i in start..end {
            let focused = i == clamped_sub_idx;
            let lbl_wt = if focused { 500 } else { 400 };
            let (ic, disp_name, val_str, is_forget_all) = if n_ssids == 0 {
                let cands = [
                    ("No saved Wi-Fi networks", "Press B to go back"),
                    ("No saved Wi-Fi networks", "B: Back"),
                    ("No saved Wi-Fi", "B: Back"),
                ];
                let (l, v) = fit_saved_wifi_pair(
                    avail_text,
                    lay.col_gap,
                    lay.row_px,
                    lay.meta_px,
                    &cands,
                    |px, wt, s| self.tt.measure_text_width(px, wt, s),
                );
                ("wifi", l.to_string(), v.to_string(), false)
            } else if i < n_ssids {
                let ssid = self.saved_wifi_ssids[i].clone();
                let action = "Forget >";
                let act_w = (self.tt.measure_text_width(lay.meta_px, 400, action).ceil() as u32 + 2)
                    .min(avail_text.saturating_sub(lay.col_gap + 48));
                let name_w = avail_text.saturating_sub(act_w + lay.col_gap).max(48);
                let fitted = format_framed_middle_ellipsis(
                    "",
                    &ssid,
                    "",
                    name_w as f32,
                    &mut |s| self.tt.measure_text_width(lay.row_px, lbl_wt, s),
                );
                ("wifi_lock", fitted, action.to_string(), false)
            } else {
                let n_net = format!("{n_ssids} networks >");
                let n_short = format!("{n_ssids} >");
                let cands = [
                    ("Forget all saved networks", n_net.as_str()),
                    ("Forget all saved", n_net.as_str()),
                    ("Forget all", n_net.as_str()),
                    ("Forget all", n_short.as_str()),
                ];
                let (l, v) = fit_saved_wifi_pair(
                    avail_text,
                    lay.col_gap,
                    lay.row_px,
                    lay.meta_px,
                    &cands,
                    |px, wt, s| self.tt.measure_text_width(px, wt, s),
                );
                ("trash", l.to_string(), v.to_string(), true)
            };

            let rect = DirtyRect { x: lay.margin_x, y, w: lay.avail_w, h: lay.row_h };
            self.draw_focus_box(rect, lay.row_radius, focused, pal.bg_canvas, pal);
            let ic_x = lay.margin_x + lay.ic_pad;
            let ic_col = if focused {
                pal.focus_ring
            } else if is_forget_all {
                pal.status_error
            } else {
                pal.text_secondary
            };
            self.fb.draw_icon(
                &mut self.icon_cache,
                ic,
                ic_x as i32,
                (y + lay.row_h.saturating_sub(lay.icon_sz) / 2) as i32,
                lay.icon_sz,
                Some(ic_col),
            );
            let val_w = (self.tt.measure_text_width(lay.meta_px, 400, &val_str).ceil() as u32 + 2)
                .min(avail_text.saturating_sub(lay.col_gap + 48));
            let val_x = right_edge.saturating_sub(val_w);
            let lbl_w = val_x.saturating_sub(lbl_x + lay.col_gap).max(48);
            let clip_y0 = y as i32;
            let clip_y1 = (y + lay.row_h).min(h) as i32;
            let name_y = (y + lay.row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
            let val_y = (y + lay.row_h.saturating_sub(lay.meta_lh.round() as u32) / 2) as i32;
            let lbl_col = if is_forget_all { pal.status_error } else { pal.text_primary };
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lbl_x as i32,
                name_y,
                lbl_w as f32,
                lay.row_px,
                lay.row_lh,
                lbl_wt,
                TextAlign::Left,
                &disp_name,
                lbl_col,
                clip_y0,
                clip_y1,
            );
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                val_x as i32,
                val_y,
                val_w as f32,
                lay.meta_px,
                lay.meta_lh,
                400,
                TextAlign::Right,
                &val_str,
                pal.text_secondary,
                clip_y0,
                clip_y1,
            );
            y += lay.row_step;
        }
    }

    fn render_power_hud(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.draw_top_status_strip(pal);
        let lay = compute_power_hud_layout(w, h, self.text_scale, 7);

        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            lay.margin_x as i32,
            lay.title_y as i32,
            lay.title_w as f32,
            lay.title_px,
            lay.title_lh,
            600,
            TextAlign::Left,
            "Power & diagnostics",
            pal.text_primary,
            lay.title_y as i32,
            (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
        );
        let t = &self.last_telemetry;
        let rows = if lay.compact_labels {
            let pss = t.proc.pss_kib as f64 / 1024.0;
            let hwm = t.proc.vm_hwm_kib as f64 / 1024.0;
            let pct_s = t.battery_capacity_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "--".into());
            let pwr_s = t
                .battery_power_mw
                .map(|mw| format!("{:.2}W", mw as f64 / 1000.0))
                .unwrap_or_else(|| "--W".into());
            [
                ("Process", format!("PSS {pss:.1}M · Pk {hwm:.1}M")),
                ("Memory", format!("{:.0}/{:.0} MiB free", t.mem_available_kib as f64 / 1024.0, t.mem_total_kib as f64 / 1024.0)),
                ("Threads", format!("{} thr · {} wakes", t.proc.threads, t.proc.voluntary_ctxt_switches)),
                ("Governor", t.cpu_governor.clone().unwrap_or_else(|| "n/a".into())),
                ("Battery", format!("{pct_s} · {pwr_s}")),
                ("Display", format!("{} · {}×{}", self.platform.profile().model_id, w, h)),
                ("Caches", format!("{}K med · {}K ico", self.media_cache.used_bytes() / 1024, self.icon_cache.used_bytes() / 1024)),
            ]
        } else {
            [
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
            ]
        };
        let mut y = lay.rows_y;
        for (name, val) in rows {
            if y >= h {
                break;
            }
            if y + lay.divider_offset < h {
                self.fb.draw_hline(lay.margin_x, y + lay.divider_offset, lay.title_w, pal.border_subtle);
            }
            let clip_y0 = y as i32;
            let clip_y1 = (y + lay.row_h).min(h) as i32;
            let key_y = (y + lay.row_h.saturating_sub(lay.key_lh.round() as u32) / 2) as i32;
            let val_y = (y + lay.row_h.saturating_sub(lay.val_lh.round() as u32) / 2) as i32;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.key_x as i32,
                key_y,
                lay.key_w as f32,
                lay.key_px,
                lay.key_lh,
                400,
                TextAlign::Left,
                name,
                pal.text_secondary,
                clip_y0,
                clip_y1,
            );
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                lay.val_x as i32,
                val_y,
                lay.val_w as f32,
                lay.val_px,
                lay.val_lh,
                600,
                TextAlign::Right,
                &val,
                pal.text_primary,
                clip_y0,
                clip_y1,
            );
            y += lay.row_step;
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
        let max_vis = ((bh.saturating_sub(68)) / 50).max(1) as usize;
        let clamped_idx = if items.is_empty() { 0 } else { self.overlay_idx.min(items.len() - 1) };
        let start = if clamped_idx >= max_vis { clamped_idx + 1 - max_vis } else { 0 };
        let mut y = by + 58;
        for i in start..(start + max_vis).min(items.len()) {
            let label = items[i];
            let focused = i == clamped_idx;
            let r = DirtyRect { x: bx + 16, y, w: bw.saturating_sub(32), h: 46 };
            self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_surface, pal);
            let _ = self.tt.draw_text_single_line(&mut self.fb, (bx + 32) as i32, (y + 11) as i32, (bw.saturating_sub(64)) as f32, mt.px, mt.line_h, 500, TextAlign::Left, label, pal.text_primary, y as i32, (y + 46) as i32);
            y += 50;
        }
    }

    fn render_help_modal(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        let active_player = self.active_foreground_player_owner().is_some();
        let lines = controls_help_lines(active_player);
        let title = if active_player {
            "Controls Help (Player Active)"
        } else {
            "Controls Help (Current Layout)"
        };
        let lay = {
            let tt = &mut self.tt;
            compute_help_modal_layout(w, h, self.text_scale, title, lines, |px, wt, s| {
                tt.measure_text_width(px, wt, s)
            })
        };
        self.fb.fill_rounded_rect(lay.panel, RADIUS_LG, pal.bg_elevated);
        self.fb.stroke_rounded_rect_inset(lay.panel, RADIUS_LG, 2.0, pal.focus_ring);
        let tx = (lay.panel.x + lay.pad_x) as i32;
        let tw = lay.text_w as f32;
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            tx,
            lay.title_y as i32,
            tw,
            lay.title_px,
            lay.title_lh,
            600,
            TextAlign::Left,
            title,
            pal.text_primary,
            lay.title_y as i32,
            (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
        );
        let max_start = lines.len().saturating_sub(lay.max_vis);
        let start = self.overlay_idx.min(max_start);
        let mut y = lay.body_y;
        for line in lines.iter().skip(start).take(lay.max_vis) {
            if y + lay.line_step > lay.foot_y {
                break;
            }
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                tx,
                y as i32,
                tw,
                lay.line_px,
                lay.line_lh,
                400,
                TextAlign::Left,
                line,
                pal.text_secondary,
                y as i32,
                (y + lay.line_step).min(h) as i32,
            );
            y += lay.line_step;
        }
        let foot = if max_start > 0 {
            "Up/Down Scroll · B or FN Close"
        } else {
            "B or FN to close"
        };
        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            tx,
            lay.foot_y as i32,
            tw,
            lay.foot_px,
            lay.foot_lh,
            600,
            TextAlign::Center,
            foot,
            pal.focus_ring,
            lay.foot_y as i32,
            (lay.panel.y + lay.panel.h).min(h) as i32,
        );
    }

    fn render_overlay(&mut self, pal: &ThemePalette) {
        let w = self.fb.width();
        let h = self.fb.height();
        // Single-pass translucent scrim (zero per-frame blur!)
        self.fb.fill_rect_alpha(DirtyRect::full(w, h), pal.bg_scrim);

        let pad_x = if w < 400 { 16u32 } else { 48u32 };
        let pw = 760u32.min(w.saturating_sub(pad_x)).max(w.min(200));
        let px = w.saturating_sub(pw) / 2;
        let hd = TypeMetrics::for_role(TypeRole::Heading, self.text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, self.text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, self.text_scale);

        match self.overlay {
            Overlay::CardActions => {
                let items = self.card_actions_items();
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 760, 58, 4, items.len(), false, false, false,
                );
                self.fb.fill_rounded_rect(lay.panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, lay.panel_radius, 1.0, pal.border_subtle);
                let clamped_idx = if items.is_empty() { 0 } else { self.overlay_idx.min(items.len() - 1) };
                let (start, end) = compute_visible_window(items.len(), clamped_idx, lay.max_vis);
                let hdr_inset = if lay.compact { 2u32 } else { 8u32 };
                let title_x = lay.panel.x + lay.pad_x + hdr_inset;
                let title_clip_b = (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32;
                let pos_lbl = if items.is_empty() {
                    String::new()
                } else {
                    format!("{}/{}", clamped_idx + 1, items.len())
                };
                let counter_w = if pos_lbl.is_empty() {
                    0
                } else {
                    (self.tt.measure_text_width(lay.sub_px, 500, &pos_lbl).ceil() as u32 + 4)
                        .min(lay.inner_w / 3)
                };
                let pos_x = lay.panel.x + lay.pad_x + lay.inner_w.saturating_sub(counter_w + hdr_inset);
                let title_w = if counter_w > 0 {
                    pos_x.saturating_sub(title_x + 6)
                } else {
                    lay.inner_w.saturating_sub(hdr_inset * 2)
                };
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    title_x as i32,
                    lay.title_y as i32,
                    title_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Card actions",
                    pal.text_primary,
                    lay.title_y as i32,
                    title_clip_b,
                );
                if counter_w > 0 {
                    let pos_y = (lay.title_y
                        + (lay.title_lh.ceil() as u32).saturating_sub(lay.sub_lh.round() as u32) / 2)
                        as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        pos_x as i32,
                        pos_y,
                        counter_w as f32,
                        lay.sub_px,
                        lay.sub_lh,
                        500,
                        TextAlign::Right,
                        &pos_lbl,
                        pal.text_secondary,
                        lay.title_y as i32,
                        title_clip_b,
                    );
                }
                let ic_pad = if lay.tiny { 8u32 } else if lay.compact { 12u32 } else { 18u32 };
                let ic_gap = if lay.tiny { 6u32 } else if lay.compact { 10u32 } else { 14u32 };
                let lbl_w = lay.inner_w.saturating_sub(ic_pad * 2 + lay.icon_sz + ic_gap).max(48);
                let row_px = if lay.compact {
                    let labels: Vec<&str> = items.iter().map(|r| r.label.as_str()).collect();
                    let tt = &mut self.tt;
                    fit_modal_labels_px(
                        lay.row_px,
                        if lay.tiny { 11.5 } else { 13.0 },
                        lbl_w as f32,
                        500,
                        &labels,
                        |px, wt, s| tt.measure_text_width(px, wt, s),
                    )
                } else {
                    lay.row_px
                };
                let row_lh = (row_px * 1.22).ceil().min(lay.row_h as f32);
                let mut ry = lay.list_y;
                for i in start..end {
                    let row = &items[i];
                    let focused = i == clamped_idx;
                    let r = DirtyRect { x: lay.panel.x + lay.pad_x, y: ry, w: lay.inner_w, h: lay.row_h };
                    self.draw_focus_box(r, lay.row_radius, focused, pal.bg_elevated, pal);
                    let ic_x = r.x + ic_pad;
                    let ic_y = ry + lay.row_h.saturating_sub(lay.icon_sz) / 2;
                    self.fb.draw_icon(
                        &mut self.icon_cache,
                        row.icon,
                        ic_x as i32,
                        ic_y as i32,
                        lay.icon_sz,
                        Some(if focused { pal.focus_ring } else { pal.text_secondary }),
                    );
                    let lbl_x = ic_x + lay.icon_sz + ic_gap;
                    let lbl_y = (ry + lay.row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lbl_x as i32,
                        lbl_y,
                        lbl_w as f32,
                        row_px,
                        row_lh,
                        if focused { 500 } else { 400 },
                        TextAlign::Left,
                        &row.label,
                        pal.text_primary,
                        ry as i32,
                        (ry + lay.row_h).min(h) as i32,
                    );
                    ry += lay.row_step;
                }
            }
            Overlay::FlagPicker => {
                let lay = compute_flag_picker_layout(w, h, self.text_scale, self.overlay_idx);
                self.fb.fill_rounded_rect(lay.panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.title_x as i32,
                    lay.title_y as i32,
                    lay.title_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Flag card",
                    pal.text_primary,
                    lay.panel.y as i32,
                    lay.header_clip_bot,
                );
                if lay.counter_w > 0 {
                    let pos_lbl = format!("{}/{}", lay.focused_idx + 1, FLAG_PICKER_COUNT);
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lay.counter_x as i32,
                        lay.counter_y as i32,
                        lay.counter_w as f32,
                        lay.meta_px,
                        lay.meta_lh,
                        400,
                        TextAlign::Right,
                        &pos_lbl,
                        pal.text_secondary,
                        lay.panel.y as i32,
                        lay.header_clip_bot,
                    );
                }
                let mut ry = lay.rows_start_y;
                let end_idx = (lay.start_idx + lay.max_vis).min(FLAG_PICKER_COUNT);
                for i in lay.start_idx..end_idx {
                    let focused = i == lay.focused_idx;
                    let r = DirtyRect { x: lay.row_x, y: ry, w: lay.row_w, h: lay.row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    if i < FLAG_NAMES.len() {
                        self.fb.fill_circle(
                            lay.dot_cx,
                            (ry + lay.row_h / 2) as f32,
                            lay.dot_r,
                            pal.flags[i],
                        );
                    }
                    let name = flag_picker_label(i);
                    let text_y = ry + lay.row_h.saturating_sub(lay.row_lh as u32) / 2;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lay.text_x as i32,
                        text_y as i32,
                        lay.text_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        400,
                        TextAlign::Left,
                        name,
                        pal.text_primary,
                        ry as i32,
                        (ry + lay.row_h).min(h) as i32,
                    );
                    ry += lay.row_step;
                }
            }
            Overlay::QuickSwitcher => {
                let items = self.switcher_items();
                let ph = 596u32.min(h.saturating_sub(32));
                let py = (h.saturating_sub(ph)) / 2;
                let panel = DirtyRect { x: px, y: py, w: pw, h: ph };
                self.fb.fill_rounded_rect(panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, RADIUS_LG, 1.0, pal.border_subtle);
                let _ = self.tt.draw_text_styled(&mut self.fb, (px + 32) as i32, (py + 24) as i32, (pw - 64) as f32, hd.px * 0.85, hd.line_h, 600, false, TextAlign::Left, "Quick switcher", pal.text_primary, 0, h as i32);
                let row_h = 62u32;
                let row_step = 66u32;
                let max_vis = ((ph.saturating_sub(164)) / row_step).clamp(1, 6) as usize;
                let clamped_idx = if items.is_empty() { 0 } else { self.overlay_idx.min(items.len() - 1) };
                let start = if clamped_idx >= max_vis { clamped_idx + 1 - max_vis } else { 0 };
                let mut ry = py + 92;
                for i in start..(start + max_vis).min(items.len()) {
                    let (act, status) = &items[i];
                    let focused = i == clamped_idx;
                    let r = DirtyRect { x: px + 24, y: ry, w: pw - 48, h: row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_elevated, pal);
                    let ic = activity_icon(*act);
                    self.fb.draw_icon(&mut self.icon_cache, ic, (px + 42) as i32, (ry + 19) as i32, 24, Some(if focused { pal.focus_ring } else { pal.text_secondary }));
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 80) as i32, (ry + 14) as i32, (pw.saturating_sub(260)) as f32, rw.px * 0.92, rw.line_h, 400, TextAlign::Left, act.label(), pal.text_primary, ry as i32, (ry + row_h) as i32);
                    let _ = self.tt.draw_text_single_line(&mut self.fb, (px + pw.saturating_sub(176)) as i32, (ry + 17) as i32, 140.0, mt.px, mt.line_h, 400, TextAlign::Right, status, pal.text_secondary, ry as i32, (ry + row_h) as i32);
                    ry += row_step;
                }
                // Background audio mini-player footer reflecting real active player state
                let foot_y = py + ph.saturating_sub(68);
                self.fb.draw_hline(px + 32, foot_y, pw - 64, pal.border_subtle);
                self.fb.draw_icon(&mut self.icon_cache, "audio", (px + 36) as i32, (foot_y + 18) as i32, 22, Some(pal.text_secondary));
                let audio_lbl = if self.youtube.player.snapshot.running {
                    let st = self.youtube.player.snapshot.status_label();
                    format!("YouTube ({st}): {}", self.youtube.player.title)
                } else if self.media_lib.player.snapshot.running {
                    let st = self.media_lib.player.snapshot.status_label();
                    format!("Media ({st}): {}", self.media_lib.player.title)
                } else {
                    "Background audio - Idle".into()
                };
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + 70) as i32, (foot_y + 16) as i32, (pw.saturating_sub(290)) as f32, mt.px, mt.line_h, 600, TextAlign::Left, &audio_lbl, pal.text_primary, foot_y as i32, (py + ph) as i32);
                let vol_s = format!("Volume {}%", self.volume_pct);
                let _ = self.tt.draw_text_single_line(&mut self.fb, (px + pw.saturating_sub(210)) as i32, (foot_y + 16) as i32, 174.0, mt.px, mt.line_h, 400, TextAlign::Right, &vol_s, pal.text_secondary, foot_y as i32, (py + ph) as i32);
            }
            Overlay::QuickControls => {
                let items = self.quick_controls_items();
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 760, 54, 4, items.len(), false, false, false,
                );
                let clamped_idx = if items.is_empty() { 0 } else { self.overlay_idx.min(items.len() - 1) };
                let focused_kind = items.get(clamped_idx).map(|r| r.kind).unwrap_or(QuickControlKind::Brightness);
                let qfoot = compute_quick_controls_footer_layout(
                    h,
                    &lay,
                    focused_kind,
                    |px, wt, s| self.tt.measure_text_width(px, wt, s),
                );
                let panel = qfoot.panel;
                let title_y = qfoot.title_y;
                let list_y = qfoot.list_y;
                self.fb.fill_rounded_rect(panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, lay.panel_radius, 1.0, pal.border_subtle);
                let (start, end) = compute_visible_window(items.len(), clamped_idx, lay.max_vis);
                let hdr_inset = if lay.compact { 2u32 } else { 8u32 };
                let title_x = panel.x + lay.pad_x + hdr_inset;
                let title_clip_b = (title_y + lay.title_lh.ceil() as u32).min(h) as i32;
                let pos_lbl = if items.is_empty() {
                    String::new()
                } else {
                    format!("{}/{}", clamped_idx + 1, items.len())
                };
                let counter_w = if pos_lbl.is_empty() {
                    0
                } else {
                    (self.tt.measure_text_width(lay.sub_px, 500, &pos_lbl).ceil() as u32 + 4)
                        .min(lay.inner_w / 3)
                };
                let pos_x = panel.x + lay.pad_x + lay.inner_w.saturating_sub(counter_w + hdr_inset);
                let title_w = if counter_w > 0 {
                    pos_x.saturating_sub(title_x + 6)
                } else {
                    lay.inner_w.saturating_sub(hdr_inset * 2)
                };
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    title_x as i32,
                    title_y as i32,
                    title_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Quick controls",
                    pal.text_primary,
                    title_y as i32,
                    title_clip_b,
                );
                if counter_w > 0 {
                    let pos_y = (title_y
                        + (lay.title_lh.ceil() as u32).saturating_sub(lay.sub_lh.round() as u32) / 2)
                        as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        pos_x as i32,
                        pos_y,
                        counter_w as f32,
                        lay.sub_px,
                        lay.sub_lh,
                        500,
                        TextAlign::Right,
                        &pos_lbl,
                        pal.text_secondary,
                        title_y as i32,
                        title_clip_b,
                    );
                }
                let narrow = lay.tiny && w < 280;
                let row_px = if narrow { lay.row_px.min(12.5) } else { lay.row_px };
                let row_lh = (row_px * 1.22).ceil().min(lay.row_h as f32);
                let val_px = if narrow { lay.sub_px.min(11.0) } else { lay.sub_px };
                let val_lh = (val_px * 1.22).ceil().min(lay.row_h as f32);
                let ic_pad = if lay.tiny { 8u32 } else if lay.compact { 12u32 } else { 18u32 };
                let ic_gap = if lay.tiny { 6u32 } else if lay.compact { 10u32 } else { 14u32 };
                let col_gap = if lay.tiny { 6u32 } else { 10u32 };
                let slider_lbl_w = if lay.compact {
                    items
                        .iter()
                        .filter(|r| r.slider_pct.is_some())
                        .map(|r| self.tt.measure_text_width(row_px, 500, r.label).ceil() as u32 + 4)
                        .max()
                        .unwrap_or(64)
                        .min(lay.inner_w * 46 / 100)
                } else {
                    (lay.inner_w * 34 / 100).clamp(64, 220)
                };
                let mut ry = list_y;
                for i in start..end {
                    let row = &items[i];
                    let focused = i == clamped_idx;
                    let rx = panel.x + lay.pad_x;
                    let r = DirtyRect { x: rx, y: ry, w: lay.inner_w, h: lay.row_h };
                    self.draw_focus_box(r, lay.row_radius, focused, pal.bg_elevated, pal);
                    let ic_x = rx + ic_pad;
                    self.fb.draw_icon(
                        &mut self.icon_cache,
                        row.icon,
                        ic_x as i32,
                        (ry + lay.row_h.saturating_sub(lay.icon_sz) / 2) as i32,
                        lay.icon_sz,
                        Some(if focused { pal.focus_ring } else { pal.text_secondary }),
                    );
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + lay.row_h).min(h) as i32;
                    let lbl_y = (ry + lay.row_h.saturating_sub(row_lh.round() as u32) / 2) as i32;
                    let val_y = (ry + lay.row_h.saturating_sub(val_lh.round() as u32) / 2) as i32;
                    let lbl_x = ic_x + lay.icon_sz + ic_gap;
                    let right_edge = rx + lay.inner_w.saturating_sub(ic_pad);
                    let avail = right_edge.saturating_sub(lbl_x).max(48);
                    let lbl_wt = if focused { 500 } else { 400 };
                    if let Some(pct) = row.slider_pct {
                        let val_w = (self.tt.measure_text_width(val_px, 400, &row.value).ceil() as u32 + 4)
                            .clamp(36, if lay.compact { 64 } else { 104 });
                        let val_x = right_edge.saturating_sub(val_w);
                        let tx = lbl_x + slider_lbl_w + col_gap;
                        let tw = val_x.saturating_sub(tx + col_gap);
                        if tw >= 28 {
                            let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, lbl_y, slider_lbl_w as f32, row_px, row_lh, lbl_wt, TextAlign::Left, row.label, pal.text_primary, clip_y0, clip_y1);
                            self.fb.fill_rounded_rect(DirtyRect { x: tx, y: ry + lay.row_h.saturating_sub(8) / 2, w: tw, h: 8 }, 4.0, pal.border_subtle);
                            let fw = ((tw as f32) * (pct as f32 / 100.0)).round() as u32;
                            if fw > 0 {
                                self.fb.fill_rounded_rect(DirtyRect { x: tx, y: ry + lay.row_h.saturating_sub(8) / 2, w: fw.min(tw), h: 8 }, 4.0, pal.accent_solid);
                            }
                        } else {
                            let lbl_w = val_x.saturating_sub(lbl_x + col_gap).max(48);
                            let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, lbl_y, lbl_w as f32, row_px, row_lh, lbl_wt, TextAlign::Left, row.label, pal.text_primary, clip_y0, clip_y1);
                        }
                        let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, val_y, val_w as f32, val_px, val_lh, 400, TextAlign::Right, &row.value, pal.text_secondary, clip_y0, clip_y1);
                    } else {
                        let lbl_need = self.tt.measure_text_width(row_px, lbl_wt, row.label).ceil() as u32 + 2;
                        let val_need = self.tt.measure_text_width(val_px, 400, &row.value).ceil() as u32 + 2;
                        let (lbl_w, val_w) = if lbl_need + col_gap + val_need <= avail {
                            (avail.saturating_sub(val_need + col_gap), val_need)
                        } else {
                            let keep_lbl = lbl_need.min(avail * 62 / 100).max(48.min(avail));
                            let min_val = 24u32.min(avail / 3);
                            let vw = val_need.min(avail.saturating_sub(keep_lbl + col_gap)).max(min_val);
                            (avail.saturating_sub(vw + col_gap).max(24), vw)
                        };
                        let val_x = right_edge.saturating_sub(val_w);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, lbl_x as i32, lbl_y, lbl_w as f32, row_px, row_lh, lbl_wt, TextAlign::Left, row.label, pal.text_primary, clip_y0, clip_y1);
                        let _ = self.tt.draw_text_single_line(&mut self.fb, val_x as i32, val_y, val_w as f32, val_px, val_lh, 400, TextAlign::Right, &row.value, pal.text_secondary, clip_y0, clip_y1);
                    }
                    ry += lay.row_step;
                }
                self.fb.draw_hline(panel.x + lay.pad_x, qfoot.divider_y, lay.inner_w, pal.border_subtle);
                let foot_x = (panel.x + lay.pad_x) as i32;
                let foot_clip_b = (panel.y + panel.h).min(h) as i32;
                for (i, line) in qfoot.lines.iter().enumerate() {
                    let ly = (qfoot.foot_y + (i as u32) * qfoot.line_step) as i32;
                    let clip_b = (ly + qfoot.foot_lh.ceil() as i32 + 1).min(foot_clip_b);
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        foot_x,
                        ly,
                        lay.inner_w as f32,
                        qfoot.foot_px,
                        qfoot.foot_lh,
                        400,
                        TextAlign::Center,
                        *line,
                        pal.text_secondary,
                        ly,
                        clip_b,
                    );
                }
            }
            Overlay::PowerConfirm => {
                let opts = [
                    ("close", "Cancel"),
                    ("restart", "Restart"),
                    ("power", "Power off"),
                ];
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 620, 68, 6, opts.len(), false, false, true,
                );
                self.fb.fill_rounded_rect(lay.panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, lay.panel_radius, 1.0, pal.border_subtle);
                let title_x = (lay.panel.x + lay.pad_x + if lay.compact { 2 } else { 8 }) as i32;
                let title_w = lay.inner_w.saturating_sub(if lay.compact { 4 } else { 16 }) as f32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    title_x,
                    lay.title_y as i32,
                    title_w,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Power",
                    pal.text_primary,
                    lay.title_y as i32,
                    (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
                );
                let clamped_idx = self.overlay_idx.min(opts.len() - 1);
                let (start, end) = compute_visible_window(opts.len(), clamped_idx, lay.max_vis);
                let ic_pad = if lay.tiny { 10u32 } else if lay.compact { 12u32 } else { 18u32 };
                let ic_gap = if lay.tiny { 8u32 } else if lay.compact { 10u32 } else { 14u32 };
                let mut ry = lay.list_y;
                for i in start..end {
                    let (ic, lbl) = opts[i];
                    let focused = i == clamped_idx;
                    let r = DirtyRect { x: lay.panel.x + lay.pad_x, y: ry, w: lay.inner_w, h: lay.row_h };
                    self.draw_focus_box(r, lay.row_radius, focused, pal.bg_elevated, pal);
                    let fg = if i == 2 { pal.status_error } else { pal.text_primary };
                    let ic_x = r.x + ic_pad;
                    let ic_y = ry + lay.row_h.saturating_sub(lay.icon_sz) / 2;
                    self.fb.draw_icon(
                        &mut self.icon_cache,
                        ic,
                        ic_x as i32,
                        ic_y as i32,
                        lay.icon_sz,
                        Some(if focused { pal.focus_ring } else { fg }),
                    );
                    let lbl_x = ic_x + lay.icon_sz + ic_gap;
                    let lbl_w = (r.x + r.w).saturating_sub(lbl_x + ic_pad).max(48);
                    let lbl_y = (ry + lay.row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lbl_x as i32,
                        lbl_y,
                        lbl_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        500,
                        TextAlign::Left,
                        lbl,
                        fg,
                        ry as i32,
                        (ry + lay.row_h).min(h) as i32,
                    );
                    ry += lay.row_step;
                }
            }
            Overlay::ClockRecovery => {
                let lb = TypeMetrics::for_role(TypeRole::Label, self.text_scale);
                let tiny = w <= 360 || h <= 260;
                let compact = w < 640 || h < 520;
                let outer_x = if tiny { 10u32 } else if compact { 16u32 } else { 24u32 };
                let outer_y = if tiny { 10u32 } else if compact { 16u32 } else { 24u32 };
                let bw = w.saturating_sub(outer_x.saturating_mul(2)).min(600).max(w.min(200));
                let max_bh = h.saturating_sub(outer_y.saturating_mul(2)).max(h.min(140));
                let bh = max_bh.min(if tiny { 196u32 } else if compact { 256u32 } else { 296u32 });
                let bx = w.saturating_sub(bw) / 2;
                let by = h.saturating_sub(bh) / 2;
                let panel = DirtyRect { x: bx, y: by, w: bw, h: bh };
                let radius = if tiny { RADIUS_MD } else { RADIUS_LG };
                self.fb.fill_rounded_rect(panel, radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(panel, radius, 1.0, pal.border_subtle);

                let pad_x = if tiny { 14u32 } else if compact { 20u32 } else { 28u32 };
                let pad_y = if tiny { 12u32 } else if compact { 18u32 } else { 24u32 };
                let inner_w = bw.saturating_sub(pad_x.saturating_mul(2)).max(80) as f32;
                let tx = (bx + pad_x) as i32;
                let clip_top = by as i32;
                let clip_bot = (by + bh).min(h) as i32;

                let title_px = if tiny {
                    (lb.px * 0.58).clamp(14.5, 16.5)
                } else if compact {
                    (lb.px * 0.78).clamp(18.0, 22.0)
                } else {
                    lb.px
                };
                let title_lh = if compact { (title_px * 1.24).ceil() } else { lb.line_h };
                let val_px = if tiny {
                    (mt.px * 0.60).clamp(13.0, 15.0)
                } else if compact {
                    (mt.px * 0.80).clamp(16.0, 19.5)
                } else {
                    mt.px
                };
                let val_lh = if compact { (val_px * 1.25).ceil() } else { mt.line_h };
                let hint_px = if tiny {
                    (mt.px * 0.54).clamp(11.5, 13.5)
                } else if compact {
                    (mt.px * 0.72).clamp(14.5, 17.5)
                } else {
                    (mt.px * 0.90).clamp(18.0, 23.0)
                };
                let hint_lh = (hint_px * 1.25).ceil();

                let tz = TIMEZONES.get(self.timezone_idx).copied().unwrap_or(TIMEZONES[0]);
                let (_, local_dt) = format_local_clock(self.clock_recovery_unix, tz.2);
                let tz_short = tz.1.split_whitespace().next().unwrap_or("UTC");
                let dt_line = format!("{local_dt} {tz_short}");
                let epoch_line = format!("Target UNIX time: {}", self.clock_recovery_unix);
                let hint_line = "Left/Right: +-1h\nConfirm: Apply · Back: Cancel";

                let mut cy = (by + pad_y) as i32;
                let (_, th) = self.tt.draw_text_styled(
                    &mut self.fb, tx, cy, inner_w, title_px, title_lh, 600, false, TextAlign::Left,
                    "Offline clock recovery required", pal.text_primary, clip_top, clip_bot,
                );
                cy += th + if tiny { 8 } else { 12 };
                let (_, dh) = self.tt.draw_text_styled(
                    &mut self.fb, tx, cy, inner_w, val_px, val_lh, 600, false, TextAlign::Left,
                    &dt_line, pal.text_primary, clip_top, clip_bot,
                );
                cy += dh + if tiny { 4 } else { 6 };
                let (_, eh) = self.tt.draw_text_styled(
                    &mut self.fb, tx, cy, inner_w, val_px, val_lh, 400, false, TextAlign::Left,
                    &epoch_line, pal.text_secondary, clip_top, clip_bot,
                );
                cy += eh + if tiny { 10 } else { 14 };
                let _ = self.tt.draw_text_styled(
                    &mut self.fb, tx, cy, inner_w, hint_px, hint_lh, 400, false, TextAlign::Left,
                    hint_line, pal.text_secondary, clip_top, clip_bot,
                );
            }
            Overlay::Osk => {
                if let Some(osk) = self.osk.as_ref() {
                    let lay = crate::osk::compute_osk_layout(w, h, self.text_scale);
                    render_osk_fullscreen(&mut self.fb, &mut self.tt, osk, &lay, pal);
                }
            }
            Overlay::FileActions => {
                let acts = [
                    ("copy", "Copy"),
                    ("cut", "Cut"),
                    ("paste", "Paste here"),
                    ("rename", "Rename"),
                    ("folder", "New folder"),
                    ("trash", "Delete"),
                ];
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 560, 58, 4, acts.len(), false, false, false,
                );
                self.fb.fill_rounded_rect(lay.panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, lay.panel_radius, 1.0, pal.border_subtle);
                let clamped_idx = self.overlay_idx.min(acts.len() - 1);
                let (start, end) = compute_visible_window(acts.len(), clamped_idx, lay.max_vis);
                let title_x = lay.panel.x + lay.pad_x + if lay.compact { 2 } else { 4 };
                let title_clip_b = (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32;
                let show_counter = acts.len() > lay.max_vis;
                let counter_w = if show_counter { 52u32 } else { 0u32 };
                let title_w = lay.inner_w.saturating_sub(counter_w + if lay.compact { 4 } else { 8 });
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    title_x as i32,
                    lay.title_y as i32,
                    title_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "File actions",
                    pal.text_primary,
                    lay.title_y as i32,
                    title_clip_b,
                );
                if show_counter {
                    let pos_lbl = format!("{}/{}", clamped_idx + 1, acts.len());
                    let pos_y = (lay.title_y
                        + (lay.title_lh.ceil() as u32).saturating_sub(lay.sub_lh.round() as u32) / 2)
                        as i32;
                    let pos_x = lay.panel.x + lay.pad_x + lay.inner_w.saturating_sub(counter_w);
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        pos_x as i32,
                        pos_y,
                        counter_w as f32,
                        lay.sub_px,
                        lay.sub_lh,
                        500,
                        TextAlign::Right,
                        &pos_lbl,
                        pal.text_secondary,
                        lay.title_y as i32,
                        title_clip_b,
                    );
                }
                let ic_pad = if lay.tiny { 10u32 } else if lay.compact { 12u32 } else { 18u32 };
                let ic_gap = if lay.tiny { 8u32 } else if lay.compact { 10u32 } else { 14u32 };
                let mut ry = lay.list_y;
                for i in start..end {
                    let (ic, lbl) = acts[i];
                    let focused = i == clamped_idx;
                    let r = DirtyRect { x: lay.panel.x + lay.pad_x, y: ry, w: lay.inner_w, h: lay.row_h };
                    self.draw_focus_box(r, lay.row_radius, focused, pal.bg_elevated, pal);
                    let fg = if i == 5 { pal.status_error } else { pal.text_primary };
                    let ic_x = r.x + ic_pad;
                    let ic_y = ry + lay.row_h.saturating_sub(lay.icon_sz) / 2;
                    self.fb.draw_icon(
                        &mut self.icon_cache,
                        ic,
                        ic_x as i32,
                        ic_y as i32,
                        lay.icon_sz,
                        Some(if focused { pal.focus_ring } else { fg }),
                    );
                    let lbl_x = ic_x + lay.icon_sz + ic_gap;
                    let lbl_w = (r.x + r.w).saturating_sub(lbl_x + ic_pad).max(48);
                    let lbl_y = (ry + lay.row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lbl_x as i32,
                        lbl_y,
                        lbl_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        500,
                        TextAlign::Left,
                        lbl,
                        fg,
                        ry as i32,
                        (ry + lay.row_h).min(h) as i32,
                    );
                    ry += lay.row_step;
                }
            }
            Overlay::DeleteConfirm => self.render_destructive_confirm_modal(pal),
            Overlay::CardInfo => {
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 760, 44, 8, 6, false, true, true,
                );
                self.fb.fill_rounded_rect(lay.panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, lay.panel_radius, 1.0, pal.border_subtle);
                let tx = lay.panel.x + lay.pad_x + if lay.compact { 0 } else { 8 };
                let tw = lay.inner_w.saturating_sub(if lay.compact { 0 } else { 16 });
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    tx as i32,
                    lay.title_y as i32,
                    tw as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Card info",
                    pal.text_primary,
                    lay.title_y as i32,
                    (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
                );
                let val_px = lay.sub_px.min(lay.row_px);
                let val_lh = (val_px * 1.22).ceil().min(lay.row_h as f32);
                let compact_keys = tw < 380;
                if let Some(info) = &self.card_info_cache {
                    let stab = info.fsrs_stability.map(|v| format!("{v:.1} d")).unwrap_or_else(|| "--".into());
                    let diff = info.fsrs_difficulty.map(|v| format!("{v:.2}")).unwrap_or_else(|| "--".into());
                    let rows = [
                        ("Deck", normalize_deck_name_display(&info.deck_name)),
                        ("Note type", info.notetype_name.clone()),
                        ("State", info.queue_label.clone()),
                        (
                            if compact_keys { "Reviews" } else { "Reviews / Lapses" },
                            format!("{} reps · {} lapses", info.reps, info.lapses),
                        ),
                        ("Interval", format!("{} days", info.interval_days)),
                        (
                            if compact_keys { "FSRS" } else { "FSRS Stability / Difficulty" },
                            if compact_keys {
                                format!("S={stab} · D={diff}")
                            } else {
                                format!("{stab} · D={diff}")
                            },
                        ),
                    ];
                    let col_gap = if lay.tiny { 6u32 } else { 12u32 };
                    let key_w = if compact_keys {
                        (tw * 36 / 100).clamp(64, 120)
                    } else {
                        (tw * 46 / 100).clamp(160, 320)
                    };
                    let val_x = tx + key_w + col_gap;
                    let val_w = (tx + tw).saturating_sub(val_x).max(60);
                    let mut ry = lay.list_y;
                    for (k, v) in rows.iter().take(lay.max_vis) {
                        let row_ty = (ry + lay.row_h.saturating_sub(val_lh.round() as u32) / 2) as i32;
                        let clip_y0 = ry as i32;
                        let clip_y1 = (ry + lay.row_h).min(lay.foot_y).min(h) as i32;
                        let _ = self.tt.draw_text_single_line(
                            &mut self.fb,
                            tx as i32,
                            row_ty,
                            key_w as f32,
                            val_px,
                            val_lh,
                            400,
                            TextAlign::Left,
                            k,
                            pal.text_secondary,
                            clip_y0,
                            clip_y1,
                        );
                        let _ = self.tt.draw_text_single_line(
                            &mut self.fb,
                            val_x as i32,
                            row_ty,
                            val_w as f32,
                            val_px,
                            val_lh,
                            600,
                            TextAlign::Right,
                            v,
                            pal.text_primary,
                            clip_y0,
                            clip_y1,
                        );
                        ry += lay.row_step;
                    }
                } else {
                    let fallback = if let Some(card) = &self.current_card {
                        format!(
                            "Deck: {} (card metadata unavailable)",
                            normalize_deck_name_display(&card.deck_name)
                        )
                    } else {
                        "No card metadata available".to_string()
                    };
                    let _ = self.tt.draw_text_styled(
                        &mut self.fb,
                        tx as i32,
                        lay.list_y as i32,
                        tw as f32,
                        val_px,
                        val_lh,
                        400,
                        false,
                        TextAlign::Left,
                        &fallback,
                        pal.text_secondary,
                        lay.list_y as i32,
                        lay.foot_y.min(h) as i32,
                    );
                }
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    tx as i32,
                    lay.foot_y as i32,
                    tw as f32,
                    lay.foot_px,
                    lay.foot_lh,
                    400,
                    TextAlign::Center,
                    "Press A or B to close",
                    pal.text_secondary,
                    lay.foot_y as i32,
                    (lay.panel.y + lay.panel.h).min(h) as i32,
                );
            }
            Overlay::SyncConflict => {
                let lay = compute_modal_viewport_layout(
                    w, h, self.text_scale, 760, 58, 8, 3, true, false, true,
                );
                self.fb.fill_rounded_rect(lay.panel, lay.panel_radius, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, lay.panel_radius, 1.0, pal.border_subtle);
                let hdr_x = lay.panel.x + lay.pad_x + if lay.compact { 0 } else { 8 };
                let hdr_w = lay.inner_w.saturating_sub(if lay.compact { 0 } else { 16 }).max(80) as f32;
                let (sub_txt, opts, sub_px, opt_px, row_pad_x) = {
                    let tt = &mut self.tt;
                    resolve_sync_conflict_display(&lay, |px, wt, s| tt.measure_text_width(px, wt, s))
                };
                let sub_lh = (sub_px * 1.22).ceil().min(lay.sub_lh);
                let opt_lh = (opt_px * 1.22).ceil().min(lay.row_h as f32);
                let row_text_w = lay.inner_w.saturating_sub(row_pad_x.saturating_mul(2)).max(80) as f32;

                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    hdr_x as i32,
                    lay.title_y as i32,
                    hdr_w,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Full sync required",
                    pal.text_primary,
                    lay.title_y as i32,
                    (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    hdr_x as i32,
                    lay.sub_y as i32,
                    hdr_w,
                    sub_px,
                    sub_lh,
                    400,
                    TextAlign::Left,
                    sub_txt,
                    pal.text_secondary,
                    lay.sub_y as i32,
                    (lay.sub_y + lay.sub_lh.ceil() as u32).min(h) as i32,
                );
                let clamped_idx = self.overlay_idx.min(opts.len() - 1);
                let (start, end) = compute_visible_window(opts.len(), clamped_idx, lay.max_vis);
                let mut ry = lay.list_y;
                for i in start..end {
                    let lbl = opts[i];
                    let focused = i == clamped_idx;
                    let r = DirtyRect { x: lay.panel.x + lay.pad_x, y: ry, w: lay.inner_w, h: lay.row_h };
                    self.draw_focus_box(r, lay.row_radius, focused, pal.bg_elevated, pal);
                    let ly = (ry + lay.row_h.saturating_sub(opt_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        (r.x + row_pad_x) as i32,
                        ly,
                        row_text_w,
                        opt_px,
                        opt_lh,
                        500,
                        TextAlign::Left,
                        lbl,
                        pal.text_primary,
                        ry as i32,
                        (ry + lay.row_h).min(h) as i32,
                    );
                    ry += lay.row_step;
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
            Overlay::ResetDeckConfirm => self.render_destructive_confirm_modal(pal),
            Overlay::ForgetWifiConfirm => self.render_destructive_confirm_modal(pal),
            Overlay::YouTubeAccountConfirm => {
                let lay = compute_account_confirm_layout(w, h, self.text_scale);
                let tiny = w <= 360 || h <= 260;
                self.fb.fill_rounded_rect(lay.panel, if tiny { RADIUS_MD } else { RADIUS_LG }, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, if tiny { RADIUS_MD } else { RADIUS_LG }, 1.0, pal.border_subtle);

                let (title, source_line, consequence, cancel_lbl, confirm_lbl, confirm_col) =
                    match &self.pending_youtube_account_confirm {
                        Some(YouTubeAccountConfirm::Replace(fp)) => (
                            "Replace local cookies?",
                            format!("Source: {}", fp.display_name),
                            "Overwrites saved 0600 cookies and removes the staged file.",
                            "Cancel (keep current)",
                            "Replace local cookies",
                            pal.anki_learn,
                        ),
                        Some(YouTubeAccountConfirm::Delete) | None => (
                            "Delete local cookies?",
                            "Target: Private local cookies (0600)".to_string(),
                            "Deletes saved 0600 cookies and clears personal feeds.",
                            "Cancel (keep cookies)",
                            "Delete local cookies",
                            pal.status_error,
                        ),
                    };

                let tx = (lay.panel.x + lay.pad) as i32;
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    tx,
                    lay.title_y as i32,
                    lay.inner_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    title,
                    confirm_col,
                    lay.title_y as i32,
                    (lay.title_y + lay.title_h) as i32,
                );
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    tx,
                    lay.source_y as i32,
                    lay.inner_w as f32,
                    lay.body_px,
                    lay.body_lh,
                    600,
                    TextAlign::Left,
                    &source_line,
                    pal.text_primary,
                    lay.source_y as i32,
                    (lay.source_y + lay.source_h) as i32,
                );
                let _ = self.tt.draw_text_styled(
                    &mut self.fb,
                    tx,
                    lay.conseq_y as i32,
                    lay.inner_w as f32,
                    lay.body_px,
                    lay.body_lh,
                    400,
                    false,
                    TextAlign::Left,
                    consequence,
                    pal.text_secondary,
                    lay.conseq_y as i32,
                    (lay.conseq_y + lay.conseq_h) as i32,
                );

                let opts = [
                    (lay.row0_rect, cancel_lbl, pal.text_primary),
                    (lay.row1_rect, confirm_lbl, confirm_col),
                ];
                let row_pad_x = if tiny { 10u32 } else { 16u32 };
                for (i, (r, lbl, col)) in opts.iter().enumerate() {
                    let focused = i == self.overlay_idx;
                    self.draw_focus_box(
                        *r,
                        if tiny { RADIUS_SM } else { RADIUS_MD },
                        focused,
                        pal.bg_elevated,
                        pal,
                    );
                    let ly = (r.y + r.h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        (r.x + row_pad_x) as i32,
                        ly,
                        r.w.saturating_sub(row_pad_x.saturating_mul(2)) as f32,
                        lay.row_px,
                        lay.row_lh,
                        500,
                        TextAlign::Left,
                        lbl,
                        *col,
                        r.y as i32,
                        (r.y + r.h) as i32,
                    );
                }

                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    tx,
                    lay.foot_y as i32,
                    lay.inner_w as f32,
                    lay.foot_px,
                    lay.foot_lh,
                    400,
                    TextAlign::Center,
                    "A Confirm · B Back (cancel)",
                    pal.text_secondary,
                    lay.foot_y as i32,
                    (lay.foot_y + lay.foot_h) as i32,
                );
            }
            Overlay::Help => self.render_help_modal(pal),
            Overlay::DeckActions => {
                let rows = self.deck_actions_items();
                let labels: Vec<&str> = rows.iter().map(|r| r.label).collect();
                self.render_simple_list_modal(pal, "Deck Actions", &labels);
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
            Overlay::PlayerActions => {
                let items = self.player_actions_items();
                let status_line = match self.activity {
                    Activity::Media => self.media_lib.player.format_osd_status(None),
                    Activity::YouTube => self.youtube.player.format_osd_status(None),
                    _ => String::new(),
                };
                let lay = compute_player_actions_layout(
                    w,
                    h,
                    self.text_scale,
                    items.len(),
                    !status_line.is_empty(),
                );
                self.fb.fill_rounded_rect(lay.panel, RADIUS_LG, pal.bg_elevated);
                self.fb.stroke_rounded_rect_inset(lay.panel, RADIUS_LG, 2.0, pal.focus_ring);

                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.hdr_x as i32,
                    lay.title_y as i32,
                    lay.hdr_w as f32,
                    lay.title_px,
                    lay.title_lh,
                    600,
                    TextAlign::Left,
                    "Player Actions",
                    pal.text_primary,
                    lay.title_y as i32,
                    (lay.title_y + lay.title_lh.ceil() as u32).min(h) as i32,
                );
                if !status_line.is_empty() {
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lay.hdr_x as i32,
                        lay.sub_y as i32,
                        lay.hdr_w as f32,
                        lay.sub_px,
                        lay.sub_lh,
                        400,
                        TextAlign::Left,
                        &status_line,
                        pal.text_secondary,
                        lay.sub_y as i32,
                        (lay.sub_y + lay.sub_lh.ceil() as u32).min(h) as i32,
                    );
                }

                let clamped_idx = if items.is_empty() {
                    0
                } else {
                    self.overlay_idx.min(items.len() - 1)
                };
                let start = if clamped_idx >= lay.max_vis {
                    clamped_idx + 1 - lay.max_vis
                } else {
                    0
                };
                let row_w = lay.panel.w.saturating_sub(lay.inner_pad * 2).max(80);
                let mut ry = lay.list_y;
                for i in start..(start + lay.max_vis).min(items.len()) {
                    let row = &items[i];
                    let focused = i == clamped_idx;
                    let rx = lay.panel.x + lay.inner_pad;
                    let r = DirtyRect { x: rx, y: ry, w: row_w, h: lay.row_h };
                    self.draw_focus_box(r, RADIUS_MD, focused, pal.bg_surface, pal);
                    let clip_y0 = ry as i32;
                    let clip_y1 = (ry + lay.row_h).min(h) as i32;
                    let lbl_y = (ry + lay.row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
                    let val_y = (ry + lay.row_h.saturating_sub(lay.val_lh.round() as u32) / 2) as i32;
                    let val_w = (row_w * 42 / 100).clamp(68, 170);
                    let val_x = rx + row_w.saturating_sub(val_w + 10);
                    let lbl_x = rx + if lay.compact { 10 } else { 14 };
                    let lbl_w = val_x.saturating_sub(lbl_x + 6).max(48);
                    let lbl_col = if row.kind == PlayerActionKind::Stop {
                        pal.status_error
                    } else {
                        pal.text_primary
                    };
                    let val_col = if focused && row.kind == PlayerActionKind::Speed {
                        pal.focus_ring
                    } else {
                        pal.text_secondary
                    };
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        lbl_x as i32,
                        lbl_y,
                        lbl_w as f32,
                        lay.row_px,
                        lay.row_lh,
                        if focused { 600 } else { 500 },
                        TextAlign::Left,
                        row.label,
                        lbl_col,
                        clip_y0,
                        clip_y1,
                    );
                    let _ = self.tt.draw_text_single_line(
                        &mut self.fb,
                        val_x as i32,
                        val_y,
                        val_w as f32,
                        lay.val_px,
                        lay.val_lh,
                        if row.kind == PlayerActionKind::Speed { 600 } else { 400 },
                        TextAlign::Right,
                        &row.value,
                        val_col,
                        clip_y0,
                        clip_y1,
                    );
                    ry += lay.row_step;
                }

                let foot_txt = player_actions_footer_text(lay.compact);
                let _ = self.tt.draw_text_single_line(
                    &mut self.fb,
                    lay.hdr_x as i32,
                    lay.foot_y as i32,
                    lay.hdr_w as f32,
                    lay.val_px,
                    lay.val_lh,
                    500,
                    TextAlign::Center,
                    foot_txt,
                    pal.text_secondary,
                    lay.foot_y as i32,
                    (lay.panel.y + lay.panel.h).min(h) as i32,
                );
            }
            Overlay::None => {}
        }
    }

    fn destructive_confirm_spec(&self) -> Option<DestructiveConfirmSpec> {
        match self.overlay {
            Overlay::ResetDeckConfirm => {
                let dname = self
                    .pending_reset_deck
                    .as_ref()
                    .map(|(_, n)| normalize_deck_name_display(n))
                    .unwrap_or_else(|| "Selected deck".into());
                Some(DestructiveConfirmSpec {
                    title: "Reset deck progress?".into(),
                    target_prefix: "Deck: ".into(),
                    target_value: dname,
                    consequence: "Resets this deck & subdecks to New. Clears FSRS memory, intervals, and reps.".into(),
                    cancel_label: "Cancel (keep progress)".into(),
                    confirm_prefix: "Reset progress to New".into(),
                    confirm_value: None,
                    confirm_suffix: String::new(),
                    cancel_icon: None,
                    confirm_icon: None,
                    destructive_error: false,
                })
            }
            Overlay::ForgetWifiConfirm => Some(match &self.pending_forget_wifi {
                Some(WifiForgetTarget::Single(ssid)) => DestructiveConfirmSpec {
                    title: "Forget Wi-Fi network?".into(),
                    target_prefix: "Network: ".into(),
                    target_value: ssid.clone(),
                    consequence: "Removes saved password for this network only. Re-enter password to reconnect.".into(),
                    cancel_label: "Cancel (keep network)".into(),
                    confirm_prefix: "Forget '".into(),
                    confirm_value: Some(ssid.clone()),
                    confirm_suffix: "'".into(),
                    cancel_icon: Some("close"),
                    confirm_icon: Some("trash"),
                    destructive_error: true,
                },
                Some(WifiForgetTarget::All(list)) => {
                    let n = list.len();
                    let (target_prefix, target_value, consequence, confirm_prefix) = if n == 0 {
                        (
                            "Scope: ".to_string(),
                            "All saved networks".to_string(),
                            "Removes all saved Wi-Fi passwords and disconnects. Re-enter to reconnect.".to_string(),
                            "Forget all saved networks".to_string(),
                        )
                    } else if n == 1 {
                        (
                            "All 1 saved: ".to_string(),
                            list[0].clone(),
                            "Removes all 1 saved Wi-Fi password and disconnects. Re-enter to reconnect.".to_string(),
                            "Forget all 1 network".to_string(),
                        )
                    } else {
                        (
                            format!("All {n} saved: "),
                            list.join(", "),
                            format!("Removes all {n} saved Wi-Fi passwords and disconnects. Re-enter to reconnect."),
                            format!("Forget all {n} networks"),
                        )
                    };
                    DestructiveConfirmSpec {
                        title: "Forget all saved Wi-Fi?".into(),
                        target_prefix,
                        target_value,
                        consequence,
                        cancel_label: "Cancel (keep all saved)".into(),
                        confirm_prefix,
                        confirm_value: None,
                        confirm_suffix: String::new(),
                        cancel_icon: Some("close"),
                        confirm_icon: Some("trash"),
                        destructive_error: true,
                    }
                }
                None => DestructiveConfirmSpec {
                    title: "Forget Wi-Fi network?".into(),
                    target_prefix: "Network: ".into(),
                    target_value: "None selected".into(),
                    consequence: "No saved Wi-Fi network is selected. No changes will be made.".into(),
                    cancel_label: "Cancel".into(),
                    confirm_prefix: "Forget network".into(),
                    confirm_value: None,
                    confirm_suffix: String::new(),
                    cancel_icon: Some("close"),
                    confirm_icon: Some("trash"),
                    destructive_error: true,
                },
            }),
            Overlay::DeleteConfirm => Some(match self.files.selected() {
                Some(ent) if ent.is_dir => DestructiveConfirmSpec {
                    title: "Delete folder?".into(),
                    target_prefix: "Folder: ".into(),
                    target_value: ent.name.clone(),
                    consequence: "Permanently deletes this folder and all contents. Cannot be undone.".into(),
                    cancel_label: "Cancel (keep folder)".into(),
                    confirm_prefix: "Delete folder permanently".into(),
                    confirm_value: None,
                    confirm_suffix: String::new(),
                    cancel_icon: Some("close"),
                    confirm_icon: Some("trash"),
                    destructive_error: true,
                },
                Some(ent) => DestructiveConfirmSpec {
                    title: "Delete file?".into(),
                    target_prefix: "File: ".into(),
                    target_value: ent.name.clone(),
                    consequence: "Permanently deletes this file from storage. Cannot be undone.".into(),
                    cancel_label: "Cancel (keep file)".into(),
                    confirm_prefix: "Delete file permanently".into(),
                    confirm_value: None,
                    confirm_suffix: String::new(),
                    cancel_icon: Some("close"),
                    confirm_icon: Some("trash"),
                    destructive_error: true,
                },
                None => DestructiveConfirmSpec {
                    title: "Delete item?".into(),
                    target_prefix: "Target: ".into(),
                    target_value: "No item selected".into(),
                    consequence: "No file or folder is selected. Nothing will be deleted.".into(),
                    cancel_label: "Cancel".into(),
                    confirm_prefix: "Delete permanently".into(),
                    confirm_value: None,
                    confirm_suffix: String::new(),
                    cancel_icon: Some("close"),
                    confirm_icon: Some("trash"),
                    destructive_error: true,
                },
            }),
            _ => None,
        }
    }

    fn render_destructive_confirm_modal(&mut self, pal: &ThemePalette) {
        let Some(spec) = self.destructive_confirm_spec() else {
            return;
        };
        let w = self.fb.width();
        let h = self.fb.height();
        let lay = compute_destructive_confirm_layout(w, h, self.text_scale);
        let view = {
            let tt = &mut self.tt;
            build_destructive_confirm_view(&spec, &lay, |px, wt, s| tt.measure_text_width(px, wt, s))
        };

        self.fb.fill_rounded_rect(lay.panel, lay.radius, pal.bg_elevated);
        self.fb.stroke_rounded_rect_inset(lay.panel, lay.radius, 1.0, pal.border_subtle);

        let accent_col = if view.destructive_error {
            pal.status_error
        } else {
            pal.anki_learn
        };
        let tx = (lay.panel.x + lay.pad) as i32;

        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            tx,
            lay.title_y as i32,
            lay.inner_w as f32,
            lay.title_px,
            lay.title_lh,
            600,
            TextAlign::Left,
            &view.title,
            accent_col,
            lay.title_y as i32,
            (lay.title_y + lay.title_h) as i32,
        );

        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            tx,
            lay.target_y as i32,
            lay.inner_w as f32,
            lay.target_px,
            lay.target_lh,
            600,
            TextAlign::Left,
            &view.target_line,
            pal.text_primary,
            lay.target_y as i32,
            (lay.target_y + lay.target_h) as i32,
        );

        let step_y = lay.body_lh.ceil() as u32;
        let conseq_bottom = (lay.conseq_y + lay.conseq_h) as i32;
        for (i, line) in view.consequence_lines.iter().enumerate() {
            let ly = lay.conseq_y + (i as u32).saturating_mul(step_y);
            if ly as i32 >= conseq_bottom {
                break;
            }
            let _ = self.tt.draw_text_styled(
                &mut self.fb,
                tx,
                ly as i32,
                lay.inner_w as f32,
                lay.body_px,
                lay.body_lh,
                400,
                false,
                TextAlign::Left,
                line,
                pal.text_secondary,
                ly as i32,
                conseq_bottom,
            );
        }

        let rows = [
            (lay.row0_rect, view.cancel_icon, view.cancel_label.as_str(), pal.text_primary),
            (lay.row1_rect, view.confirm_icon, view.confirm_label.as_str(), accent_col),
        ];
        for (i, (r, icon, lbl, col)) in rows.iter().enumerate() {
            let focused = i == self.overlay_idx;
            self.draw_focus_box(*r, lay.row_radius, focused, pal.bg_elevated, pal);
            let text_x = if let Some(ic) = icon {
                let ix = (r.x + lay.row_pad_x) as i32;
                let iy = (r.y + r.h.saturating_sub(lay.icon_sz) / 2) as i32;
                self.fb.draw_icon(
                    &mut self.icon_cache,
                    ic,
                    ix,
                    iy,
                    lay.icon_sz,
                    Some(if focused { pal.focus_ring } else { *col }),
                );
                (r.x + lay.row_pad_x + lay.icon_sz + lay.icon_gap) as i32
            } else {
                (r.x + lay.row_pad_x) as i32
            };
            let text_w = lay.row_text_width(icon.is_some());
            let ly = (r.y + r.h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
            let _ = self.tt.draw_text_single_line(
                &mut self.fb,
                text_x,
                ly,
                text_w,
                lay.row_px,
                lay.row_lh,
                500,
                TextAlign::Left,
                lbl,
                *col,
                r.y as i32,
                (r.y + r.h) as i32,
            );
        }

        let _ = self.tt.draw_text_single_line(
            &mut self.fb,
            tx,
            lay.foot_y as i32,
            lay.inner_w as f32,
            lay.foot_px,
            lay.foot_lh,
            400,
            TextAlign::Center,
            &view.footer,
            pal.text_secondary,
            lay.foot_y as i32,
            (lay.foot_y + lay.foot_h) as i32,
        );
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
        self.media_lib.player.stop();
        self.youtube.shutdown_and_reap_all();
        crate::sys_tools::set_audio_idle();
        let mono = self.clock.mono_secs();
        self.backend.close(mono)
    }
}

/// Press hint for Notebooks Quiz mode (multi-answer requires A to toggle and Y to submit).
pub fn quiz_press_hint(multi_answer: bool, submitted: bool) -> &'static str {
    if submitted {
        "A Next Question · B Back"
    } else if multi_answer {
        "Up/Down Choose · A Toggle · Y Submit · B Back"
    } else {
        "Up/Down Choose · A Submit · B Back"
    }
}

fn draw_focus_box_on_fb(
    fb: &mut Framebuffer,
    rect: DirtyRect,
    radius: f32,
    focused: bool,
    fill: [u8; 4],
    pal: &ThemePalette,
) {
    let bg = if focused { pal.focus_fill } else { fill };
    fb.fill_rounded_rect(rect, radius, bg);
    if focused {
        fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
    }
}

/// Computes a deterministic `[start, end)` visible window that always keeps `focused` in view.
pub fn compute_visible_window(total: usize, focused: usize, max_visible: usize) -> (usize, usize) {
    if total == 0 || max_visible == 0 {
        return (0, 0);
    }
    let vis = max_visible.min(total);
    let clamped_focus = focused.min(total - 1);
    let start = if clamped_focus < vis {
        0
    } else {
        (clamped_focus + 1)
            .saturating_sub(vis)
            .min(total.saturating_sub(vis))
    };
    (start, (start + vis).min(total))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ModalViewportLayout {
    pub compact: bool,
    pub tiny: bool,
    pub panel: DirtyRect,
    pub panel_radius: f32,
    pub row_radius: f32,
    pub pad_x: u32,
    pub inner_w: u32,
    pub title_y: u32,
    pub title_px: f32,
    pub title_lh: f32,
    pub sub_y: u32,
    pub sub_px: f32,
    pub sub_lh: f32,
    pub list_y: u32,
    pub row_h: u32,
    pub row_step: u32,
    pub row_px: f32,
    pub row_lh: f32,
    pub icon_sz: u32,
    pub max_vis: usize,
    pub foot_y: u32,
    pub foot_px: f32,
    pub foot_lh: f32,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_modal_viewport_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    max_panel_w: u32,
    normal_row_h: u32,
    normal_row_gap: u32,
    row_count: usize,
    has_subtitle: bool,
    has_footer: bool,
    fit_all_rows: bool,
) -> ModalViewportLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let tiny = w <= 360 || h <= 260;
    let compact = w < 640 || h < 520;

    let outer_x = if tiny { 8u32 } else if compact { 16u32 } else { 24u32 };
    let outer_y = if tiny { 6u32 } else if compact { 12u32 } else { 16u32 };
    let bw = w
        .saturating_sub(outer_x.saturating_mul(2))
        .min(max_panel_w)
        .max(w.min(200));
    let max_bh = h.saturating_sub(outer_y.saturating_mul(2)).max(h.min(140));

    let pad_x = if tiny { 10u32 } else if compact { 16u32 } else { 24u32 };
    let top_pad = if tiny { 6u32 } else if compact { 12u32 } else { 24u32 };
    let bot_pad = if tiny { 6u32 } else if compact { 12u32 } else { 20u32 };
    let inner_w = bw.saturating_sub(pad_x.saturating_mul(2)).max(120);

    let title_px = if tiny {
        (hd.px * 0.40).clamp(14.0, 17.0)
    } else if compact {
        (hd.px * 0.56).clamp(18.0, 24.0)
    } else {
        hd.px * 0.85
    };
    let title_lh = (title_px * 1.2).ceil();

    let sub_px = if tiny {
        (mt.px * 0.58).clamp(11.0, 12.5)
    } else if compact {
        (mt.px * 0.72).clamp(13.0, 16.0)
    } else {
        mt.px
    };
    let sub_lh = (sub_px * 1.22).ceil();

    let mut row_px = if tiny {
        (rw.px * 0.52).clamp(12.0, 14.5)
    } else if compact {
        (rw.px * 0.70).clamp(15.0, 19.0)
    } else {
        rw.px * 0.90
    };
    let mut row_lh = (row_px * 1.22).ceil();

    let foot_px = if tiny {
        (mt.px * 0.55).clamp(10.5, 12.0)
    } else if compact {
        (mt.px * 0.70).clamp(12.5, 15.0)
    } else {
        mt.px
    };
    let foot_lh = (foot_px * 1.22).ceil();

    let title_gap = if tiny { 4u32 } else if compact { 6u32 } else { 10u32 };
    let sub_gap = if tiny { 4u32 } else if compact { 8u32 } else { 12u32 };
    let foot_gap = if tiny { 4u32 } else if compact { 8u32 } else { 12u32 };

    let title_h = title_lh as u32;
    let sub_h = if has_subtitle { sub_lh as u32 } else { 0 };
    let sub_rel_y = top_pad + title_h + title_gap;
    let header_h = if has_subtitle {
        sub_rel_y + sub_h + sub_gap
    } else {
        top_pad + title_h + sub_gap
    };
    let foot_h = if has_footer { foot_lh as u32 } else { 0 };
    let footer_block = if has_footer {
        foot_gap + foot_h + bot_pad
    } else {
        bot_pad
    };

    let mut row_gap = if tiny {
        3u32.min(normal_row_gap)
    } else if compact {
        4u32.min(normal_row_gap)
    } else {
        normal_row_gap
    };
    let row_pad_v = if tiny { 16u32 } else if compact { 16u32 } else { 14u32 };
    let mut row_h = if tiny || compact {
        ((row_lh as u32) + row_pad_v).min(normal_row_h)
    } else {
        normal_row_h.max((row_lh as u32) + 8)
    };

    let avail_for_rows = max_bh.saturating_sub(header_h + footer_block);
    let n = row_count.max(1) as u32;
    let gaps = n.saturating_sub(1);
    let rows_need = n * row_h + gaps * row_gap;
    if fit_all_rows && row_count > 0 && rows_need > avail_for_rows {
        row_gap = if avail_for_rows >= n * 20 + gaps * 3 {
            3.min(row_gap)
        } else if avail_for_rows >= n * 18 + gaps * 2 {
            2.min(row_gap)
        } else {
            1.min(row_gap)
        };
        let fitted_h = avail_for_rows.saturating_sub(gaps * row_gap) / n;
        row_h = fitted_h.max(16);
        let max_lh = row_h.saturating_sub(2).max(13) as f32;
        if row_lh > max_lh {
            row_px = (max_lh / 1.22).clamp(10.5, row_px.max(10.5));
            row_lh = (row_px * 1.22).ceil().min(row_h as f32);
        }
    }

    let row_step = row_h + row_gap;
    let desired_rows_h = if row_count == 0 {
        0
    } else {
        n * row_h + gaps * row_gap
    };
    let desired_bh = header_h + desired_rows_h + footer_block;
    let bh = desired_bh.min(max_bh).max(h.min(120));
    let bx = w.saturating_sub(bw) / 2;
    let by = h.saturating_sub(bh) / 2;

    let list_y = by + header_h;
    let foot_y = by + bh.saturating_sub(foot_h + bot_pad);
    let list_avail = if has_footer {
        foot_y.saturating_sub(list_y + foot_gap)
    } else {
        (by + bh).saturating_sub(list_y + bot_pad)
    };
    let max_vis = if row_count == 0 {
        0
    } else {
        ((list_avail + row_gap) / row_step.max(1)).clamp(1, row_count as u32) as usize
    };
    let icon_sz = if tiny {
        18u32.min(row_h.saturating_sub(6).max(14))
    } else if compact {
        20u32.min(row_h.saturating_sub(8).max(16))
    } else {
        24u32
    };

    ModalViewportLayout {
        compact,
        tiny,
        panel: DirtyRect { x: bx, y: by, w: bw, h: bh },
        panel_radius: if tiny { RADIUS_MD } else { RADIUS_LG },
        row_radius: if tiny { RADIUS_SM } else { RADIUS_MD },
        pad_x,
        inner_w,
        title_y: by + top_pad,
        title_px,
        title_lh,
        sub_y: by + sub_rel_y,
        sub_px,
        sub_lh,
        list_y,
        row_h,
        row_step,
        row_px,
        row_lh,
        icon_sz,
        max_vis,
        foot_y,
        foot_px,
        foot_lh,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct QuickControlsFooterLayout {
    pub panel: DirtyRect,
    pub title_y: u32,
    pub list_y: u32,
    pub divider_y: u32,
    pub foot_y: u32,
    pub foot_px: f32,
    pub foot_lh: f32,
    pub line_step: u32,
    pub lines: Vec<&'static str>,
}

pub(crate) fn quick_controls_footer_two_line(kind: QuickControlKind) -> [&'static str; 2] {
    match kind {
        QuickControlKind::Brightness => ["Left/Right Adjust brightness", "Up/Down Move · A/B/SELECT Close"],
        QuickControlKind::Volume => ["Left/Right Adjust volume", "Up/Down Move · A/B/SELECT Close"],
        QuickControlKind::AudioOutput => ["Left/Right or A Switch audio output", "Up/Down Move · B/SELECT Close"],
        QuickControlKind::Theme => ["Left/Right or A Switch theme", "Up/Down Move · B/SELECT Close"],
        QuickControlKind::Network => ["Left/Right or A Toggle Wi-Fi", "Up/Down Move · B/SELECT Close"],
        QuickControlKind::Home => ["A Return to Home", "Up/Down Move · B/SELECT Close"],
        QuickControlKind::Power => ["A Open power menu", "Up/Down Move · B/SELECT Close"],
    }
}

pub(crate) fn quick_controls_footer_one_line_candidates(kind: QuickControlKind) -> &'static [&'static str] {
    match kind {
        QuickControlKind::Brightness => &[
            "Up/Down Move · Left/Right Adjust brightness · A/B/SELECT Close",
            "Up/Dn Move · L/R Brightness · A/B/SELECT Close",
            "Up/Dn · L/R Brightness · A/B/SELECT Close",
            "Up/Dn · L/R Bright · A/B/SEL Close",
        ],
        QuickControlKind::Volume => &[
            "Up/Down Move · Left/Right Adjust volume · A/B/SELECT Close",
            "Up/Dn Move · L/R Volume · A/B/SELECT Close",
            "Up/Dn · L/R Volume · A/B/SELECT Close",
            "Up/Dn · L/R Vol · A/B/SEL Close",
        ],
        QuickControlKind::AudioOutput => &[
            "Up/Down Move · Left/Right or A Switch audio · B/SELECT Close",
            "Up/Dn Move · L/R or A Audio · B/SELECT Close",
            "Up/Dn · L/R or A Audio · B/SELECT Close",
            "Up/Dn · L/R,A Audio · B/SEL Close",
        ],
        QuickControlKind::Theme => &[
            "Up/Down Move · Left/Right or A Switch theme · B/SELECT Close",
            "Up/Dn Move · L/R or A Theme · B/SELECT Close",
            "Up/Dn · L/R or A Theme · B/SELECT Close",
            "Up/Dn · L/R,A Theme · B/SEL Close",
        ],
        QuickControlKind::Network => &[
            "Up/Down Move · Left/Right or A Toggle Wi-Fi · B/SELECT Close",
            "Up/Dn Move · L/R or A Wi-Fi · B/SELECT Close",
            "Up/Dn · L/R or A Wi-Fi · B/SELECT Close",
            "Up/Dn · L/R,A Wi-Fi · B/SEL Close",
        ],
        QuickControlKind::Home => &[
            "Up/Down Move · A Return to Home · B/SELECT Close",
            "Up/Dn Move · A Return Home · B/SELECT Close",
            "Up/Dn · A Return Home · B/SELECT Close",
            "Up/Dn · A Home · B/SEL Close",
        ],
        QuickControlKind::Power => &[
            "Up/Down Move · A Open power menu · B/SELECT Close",
            "Up/Dn Move · A Power menu · B/SELECT Close",
            "Up/Dn · A Power menu · B/SELECT Close",
            "Up/Dn · A Power · B/SEL Close",
        ],
    }
}

pub(crate) fn compute_quick_controls_footer_layout<F>(
    h: u32,
    lay: &ModalViewportLayout,
    kind: QuickControlKind,
    mut measure: F,
) -> QuickControlsFooterLayout
where
    F: FnMut(f32, u16, &str) -> f32,
{
    let title_rel_y = lay.title_y.saturating_sub(lay.panel.y);
    let list_rel_y = lay.list_y.saturating_sub(lay.panel.y);
    let vis_rows_h = if lay.max_vis == 0 {
        0
    } else {
        (lay.max_vis as u32 - 1) * lay.row_step + lay.row_h
    };
    let rows_rel_bottom = list_rel_y + vis_rows_h;

    let base_px = if !lay.compact { (lay.foot_px * 0.85).max(16.0) } else { lay.foot_px };
    let min_px = if lay.tiny { 10.5 } else if lay.compact { 12.0 } else { 15.0 };
    let avail_w = (lay.inner_w as f32 - 1.0).max(16.0);

    let (div_gap_top, div_gap_bot, line_gap, bot_pad, outer_y_min) = if lay.tiny {
        (2u32, 2u32, 1u32, 3u32, 2u32)
    } else if lay.compact {
        (6u32, 5u32, 3u32, 8u32, 8u32)
    } else {
        (10u32, 10u32, 6u32, 16u32, 16u32)
    };
    let max_panel_h = h.saturating_sub(outer_y_min * 2);

    let base_lh = (base_px * 1.22).ceil();
    let two_lines = quick_controls_footer_two_line(kind);
    let two_text_h = (base_lh as u32) * 2 + line_gap;
    let two_block_h = div_gap_top + 1 + div_gap_bot + two_text_h + bot_pad;

    let (foot_px, foot_lh, lines) = if rows_rel_bottom + two_block_h <= max_panel_h
        && measure(base_px, 400, two_lines[0]) <= avail_w
        && measure(base_px, 400, two_lines[1]) <= avail_w
    {
        (base_px, base_lh, vec![two_lines[0], two_lines[1]])
    } else {
        let cands = quick_controls_footer_one_line_candidates(kind);
        if let Some(&fit) = cands.iter().find(|&&c| measure(base_px, 400, c) <= avail_w) {
            (base_px, base_lh, vec![fit])
        } else {
            let shortest = *cands.last().unwrap_or(&"B/SELECT Close");
            let mut px = base_px;
            while px > min_px && measure(px, 400, shortest) > avail_w {
                px = (px - 0.5).max(min_px);
            }
            (px, (px * 1.22).ceil(), vec![shortest])
        }
    };

    let line_step = (foot_lh as u32) + line_gap;
    let n = lines.len() as u32;
    let text_h = n * (foot_lh as u32) + n.saturating_sub(1) * line_gap;
    let foot_block_h = div_gap_top + 1 + div_gap_bot + text_h + bot_pad;
    let ph = (rows_rel_bottom + foot_block_h).max(lay.panel.h).min(h);
    let py = h.saturating_sub(ph) / 2;
    let panel = DirtyRect { x: lay.panel.x, y: py, w: lay.panel.w, h: ph };
    let foot_y = (py + ph).saturating_sub(bot_pad + text_h);
    let divider_y = foot_y.saturating_sub(1 + div_gap_bot);

    QuickControlsFooterLayout {
        panel,
        title_y: py + title_rel_y,
        list_y: py + list_rel_y,
        divider_y,
        foot_y,
        foot_px,
        foot_lh,
        line_step,
        lines,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SavedWifiLayout {
    pub compact: bool,
    pub tiny: bool,
    pub margin_x: u32,
    pub avail_w: u32,
    pub title_y: u32,
    pub title_px: f32,
    pub title_lh: f32,
    pub content_top: u32,
    pub row_px: f32,
    pub row_lh: f32,
    pub meta_px: f32,
    pub meta_lh: f32,
    pub row_h: u32,
    pub row_step: u32,
    pub row_radius: f32,
    pub icon_sz: u32,
    pub ic_pad: u32,
    pub ic_gap: u32,
    pub col_gap: u32,
    pub max_vis: usize,
}

pub(crate) fn compute_saved_wifi_layout(w: u32, h: u32, text_scale: TextScale) -> SavedWifiLayout {
    let tiny = w <= 360 || h <= 260;
    let compact = w < 640 || h < 520;
    let narrow = tiny && w < 280;
    let margin_x = if tiny { 10u32 } else if compact { 16u32 } else { 48u32 };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let title_y = if compact { 32u32 } else { 52u32 };
    let title_px = if tiny {
        (hd.px * 0.40).clamp(14.0, 17.0)
    } else if compact {
        (hd.px * 0.56).clamp(18.0, 24.0)
    } else {
        hd.px * 0.9
    };
    let title_lh = if compact { (title_px * 1.22).ceil() } else { hd.line_h };
    let content_top = if compact {
        title_y + title_lh.ceil() as u32 + if tiny { 5 } else { 6 }
    } else {
        132u32
    };
    let row_px = if narrow {
        (rw.px * 0.46).clamp(11.5, 13.0)
    } else if tiny {
        (rw.px * 0.50).clamp(12.0, 14.0)
    } else if compact {
        (rw.px * 0.68).clamp(14.0, 18.0)
    } else {
        rw.px * 0.92
    };
    let row_lh = if compact { (row_px * 1.22).ceil() } else { rw.line_h };
    let meta_px = if narrow {
        (mt.px * 0.50).clamp(10.5, 11.5)
    } else if tiny {
        (mt.px * 0.55).clamp(11.0, 12.5)
    } else if compact {
        (mt.px * 0.72).clamp(12.5, 15.5)
    } else {
        mt.px
    };
    let meta_lh = if compact { (meta_px * 1.22).ceil() } else { mt.line_h };
    let row_h = if tiny {
        if h <= 260 { 32u32 } else { 36u32 }
    } else if compact {
        40u32
    } else {
        68u32
    };
    let row_gap = if tiny { 3u32 } else { 4u32 };
    let row_step = row_h + row_gap;
    let avail_h = h.saturating_sub(content_top + if tiny { 6 } else { 8 });
    let max_vis = ((avail_h + row_gap) / row_step).max(1) as usize;
    SavedWifiLayout {
        compact,
        tiny,
        margin_x,
        avail_w,
        title_y,
        title_px,
        title_lh,
        content_top,
        row_px,
        row_lh,
        meta_px,
        meta_lh,
        row_h,
        row_step,
        row_radius: if tiny { RADIUS_SM } else { RADIUS_MD },
        icon_sz: if tiny { 16u32 } else if compact { 20u32 } else { 24u32 },
        ic_pad: if tiny { 8u32 } else if compact { 12u32 } else { 20u32 },
        ic_gap: if tiny { 6u32 } else if compact { 8u32 } else { 16u32 },
        col_gap: if tiny { 6u32 } else if compact { 8u32 } else { 12u32 },
        max_vis,
    }
}

fn fit_saved_wifi_pair<'a>(
    avail: u32,
    col_gap: u32,
    row_px: f32,
    meta_px: f32,
    cands: &[(&'a str, &'a str)],
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> (&'a str, &'a str) {
    for &(l, v) in cands {
        let lw = measure(row_px, 500, l).ceil() as u32 + 2;
        let vw = measure(meta_px, 400, v).ceil() as u32 + 2;
        if lw + col_gap + vw <= avail {
            return (l, v);
        }
    }
    *cands.last().unwrap_or(&("", ""))
}

pub(crate) fn sync_conflict_copy(compact: bool) -> (&'static str, [&'static str; 3]) {
    if compact {
        (
            "Collections diverged. Keep:",
            [
                "Cancel (keep both)",
                "Download (replace device)",
                "Upload (replace server)",
            ],
        )
    } else {
        (
            "Collections diverged. Choose which copy to keep:",
            [
                "Cancel (keep both unchanged)",
                "Download from Server (replace handheld)",
                "Upload to Server (replace server)",
            ],
        )
    }
}

fn fit_modal_labels_px(
    mut px: f32,
    min_px: f32,
    max_w: f32,
    weight: u16,
    texts: &[&str],
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> f32 {
    for _ in 0..3 {
        let widest = texts
            .iter()
            .map(|s| measure(px, weight, s))
            .fold(0.0f32, f32::max);
        if widest <= max_w || px <= min_px {
            break;
        }
        px = (px * (max_w / widest) * 0.98).clamp(min_px, (px - 0.25).max(min_px));
    }
    px
}

pub(crate) fn resolve_sync_conflict_display(
    lay: &ModalViewportLayout,
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> (&'static str, [&'static str; 3], f32, f32, u32) {
    let row_pad_x = if lay.tiny { 8u32 } else if lay.compact { 12u32 } else { 18u32 };
    let row_text_w = lay.inner_w.saturating_sub(row_pad_x.saturating_mul(2)).max(80) as f32;
    let hdr_w = lay.inner_w.saturating_sub(if lay.compact { 0 } else { 16 }).max(80) as f32;
    let (full_sub, full_opts) = sync_conflict_copy(false);
    let use_full = if lay.compact {
        false
    } else {
        let shrunk = fit_modal_labels_px(lay.row_px, 16.0, row_text_w, 500, &full_opts, &mut measure);
        full_opts.iter().all(|s| measure(shrunk, 500, s) <= row_text_w)
    };
    let (sub_txt, opts) = if use_full {
        (full_sub, full_opts)
    } else {
        sync_conflict_copy(true)
    };
    let sub_px = fit_modal_labels_px(lay.sub_px, 10.5, hdr_w, 400, &[sub_txt], &mut measure);
    let opt_px = fit_modal_labels_px(lay.row_px, 10.5, row_text_w, 500, &opts, &mut measure);
    (sub_txt, opts, sub_px, opt_px, row_pad_x)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PowerHudLayout {
    pub compact_labels: bool,
    pub margin_x: u32,
    pub title_y: u32,
    pub title_w: u32,
    pub title_px: f32,
    pub title_lh: f32,
    pub rows_y: u32,
    pub row_h: u32,
    pub row_step: u32,
    pub divider_offset: u32,
    pub key_x: u32,
    pub key_w: u32,
    pub val_x: u32,
    pub val_w: u32,
    pub key_px: f32,
    pub key_lh: f32,
    pub val_px: f32,
    pub val_lh: f32,
}

pub(crate) fn compute_power_hud_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    row_count: usize,
) -> PowerHudLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let status_compact = w < 520 || h < 360;
    let tiny = w <= 360 || h <= 260;
    let compact = w < 640 || h < 660;
    let compact_labels = w < 640;

    let margin_x = if tiny {
        8u32
    } else if w < 640 {
        16u32
    } else {
        48u32
    };
    let inner_w = w.saturating_sub(margin_x.saturating_mul(2)).max(120);

    let title_y = if status_compact { 30u32 } else { 56u32 };
    let title_px = if tiny {
        (hd.px * 0.36).clamp(14.0, 16.5)
    } else if compact {
        (hd.px * 0.56).clamp(20.0, 28.0)
    } else {
        hd.px
    };
    let title_lh = (title_px * 1.2).ceil();
    let title_gap = if tiny { 4u32 } else if compact { 8u32 } else { 20u32 };
    let rows_y = if !compact {
        (title_y + title_lh as u32 + title_gap).max(148)
    } else {
        title_y + title_lh as u32 + title_gap
    };

    let bot_pad = if tiny { 4u32 } else if compact { 10u32 } else { 16u32 };
    let n = row_count.max(1) as u32;
    let avail_h = h.saturating_sub(rows_y + bot_pad);
    let desired_step = if h <= 260 { 26u32 } else if compact { 44u32 } else { 72u32 };
    let row_step = (avail_h / n).min(desired_step).max(16);
    let divider_offset = row_step
        .saturating_sub(if tiny { 2 } else if compact { 4 } else { 6 })
        .max(12);
    let row_h = divider_offset;

    let max_text_lh = row_h.saturating_sub(if tiny { 4 } else { 8 }).max(13) as f32;
    let mut key_px = if tiny {
        (rw.px * 0.44).clamp(11.0, 12.5)
    } else if compact {
        (rw.px * 0.66).clamp(14.0, 19.0)
    } else {
        rw.px * 0.90
    };
    let mut key_lh = (key_px * 1.2).ceil();
    if key_lh > max_text_lh {
        key_px = (max_text_lh / 1.2).clamp(10.0, key_px.max(10.0));
        key_lh = (key_px * 1.2).ceil().min(row_h as f32);
    }

    let mut val_px = if tiny {
        (mt.px * 0.48).clamp(10.5, 12.0)
    } else if compact {
        (mt.px * 0.72).clamp(13.0, 17.5)
    } else {
        mt.px
    };
    let mut val_lh = (val_px * 1.2).ceil();
    if val_lh > max_text_lh {
        val_px = (max_text_lh / 1.2).clamp(10.0, val_px.max(10.0));
        val_lh = (val_px * 1.2).ceil().min(row_h as f32);
    }

    let row_inset = if tiny { 2u32 } else if compact { 4u32 } else { 8u32 };
    let col_gap = if tiny { 6u32 } else if compact { 10u32 } else { 12u32 };
    let usable_w = inner_w.saturating_sub(row_inset.saturating_mul(2)).max(80);
    let key_x = margin_x + row_inset;
    let key_w = if compact_labels {
        (usable_w * 34 / 100).clamp(60, 140)
    } else {
        (usable_w * 38 / 100).clamp(140, 300)
    };
    let val_x = key_x + key_w + col_gap;
    let val_w = (margin_x + inner_w.saturating_sub(row_inset))
        .saturating_sub(val_x)
        .max(60);

    PowerHudLayout {
        compact_labels,
        margin_x,
        title_y,
        title_w: inner_w,
        title_px,
        title_lh,
        rows_y,
        row_h,
        row_step,
        divider_offset,
        key_x,
        key_w,
        val_x,
        val_w,
        key_px,
        key_lh,
        val_px,
        val_lh,
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct NotebookQuizLayout {
    margin_x: u32,
    avail_w: u32,
    show_screen_title: bool,
    screen_title_y: u32,
    screen_title_px: f32,
    screen_title_lh: f32,
    panel: DirtyRect,
    pad_y: u32,
    inner_x: u32,
    inner_w: u32,
    meta_y: u32,
    meta_h: u32,
    meta_px: f32,
    meta_lh: f32,
    prompt_y: u32,
    prompt_h: u32,
    prompt_px: f32,
    prompt_lh: f32,
    choices_y: u32,
    choices_h: u32,
    choice_h: u32,
    choice_step: u32,
    choice_px: f32,
    choice_lh: f32,
    visible_choices: usize,
    feedback_y: u32,
    feedback_h: u32,
    feedback_px: f32,
    feedback_lh: f32,
    feedback_pad_x: u32,
    feedback_pad_y: u32,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

fn compute_notebook_quiz_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    submitted: bool,
) -> NotebookQuizLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let strip_compact = w < 520 || h < 360;
    let tiny = w <= 360 || h <= 260;
    let short_compact = !tiny && h <= 360;
    let compact = !tiny && !short_compact && (w < 640 || h < 520);

    let margin_x = if tiny {
        8u32
    } else if short_compact {
        14u32
    } else if compact {
        20u32
    } else {
        48u32
    };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);

    let (
        show_screen_title,
        screen_title_y,
        screen_title_px,
        pad_x,
        pad_y,
        gap,
        meta_px,
        prompt_px,
        choice_px,
        choice_h,
        choice_gap,
        feedback_px,
        feedback_pad_x,
        feedback_pad_y,
        foot_px,
        foot_bottom_margin,
        panel_foot_gap,
    ) = if tiny {
        (
            false,
            0u32,
            13.0f32,
            8u32,
            5u32,
            3u32,
            (mt.px * 0.60).clamp(10.5, 11.5),
            (rw.px * 0.56).clamp(11.5, 13.0),
            (mt.px * 0.62).clamp(10.5, 12.0),
            24u32,
            3u32,
            (mt.px * 0.60).clamp(10.5, 11.5),
            6u32,
            2u32,
            (mt.px * 0.58).clamp(10.0, 11.0),
            2u32,
            3u32,
        )
    } else if short_compact {
        (
            true,
            30u32,
            (hd.px * 0.52).clamp(14.5, 17.0),
            12u32,
            7u32,
            4u32,
            (mt.px * 0.68).clamp(11.5, 13.0),
            (rw.px * 0.64).clamp(13.0, 15.5),
            (mt.px * 0.70).clamp(12.0, 14.0),
            28u32,
            4u32,
            (mt.px * 0.68).clamp(11.5, 13.0),
            8u32,
            3u32,
            (mt.px * 0.66).clamp(11.0, 13.0),
            4u32,
            4u32,
        )
    } else if compact {
        (
            true,
            if strip_compact { 32u32 } else { 48u32 },
            (hd.px * 0.62).clamp(16.0, 22.0),
            16u32,
            10u32,
            6u32,
            (mt.px * 0.78).clamp(12.5, 15.5),
            (rw.px * 0.74).clamp(14.5, 18.5),
            (mt.px * 0.80).clamp(13.0, 16.0),
            36u32,
            6u32,
            (mt.px * 0.78).clamp(12.5, 15.5),
            10u32,
            4u32,
            (mt.px * 0.74).clamp(12.0, 14.5),
            8u32,
            6u32,
        )
    } else {
        (
            true,
            52u32,
            (hd.px * 0.88).clamp(24.0, 34.0),
            20u32,
            16u32,
            8u32,
            mt.px.clamp(15.0, 20.0),
            (rw.px * 0.94).clamp(18.0, 25.0),
            mt.px.clamp(15.0, 20.0),
            46u32,
            8u32,
            mt.px.clamp(15.0, 20.0),
            12u32,
            5u32,
            (mt.px * 0.90).clamp(14.0, 19.0),
            14u32,
            10u32,
        )
    };

    let screen_title_lh = (screen_title_px * 1.20).ceil();
    let meta_lh = (meta_px * 1.20).ceil();
    let prompt_lh = (prompt_px * 1.22).ceil();
    let choice_lh = (choice_px * 1.20).ceil();
    let feedback_lh = (feedback_px * 1.20).ceil();
    let foot_lh = (foot_px * 1.20).ceil();

    let foot_h = foot_lh as u32;
    let foot_y = h.saturating_sub(foot_h + foot_bottom_margin);
    let panel_y = if show_screen_title {
        screen_title_y + (screen_title_lh as u32) + gap
    } else {
        30u32
    };
    let panel_bottom = foot_y.saturating_sub(panel_foot_gap);
    let panel_h = panel_bottom.saturating_sub(panel_y);
    let panel = DirtyRect {
        x: margin_x,
        y: panel_y,
        w: avail_w,
        h: panel_h,
    };

    let inner_x = panel.x + pad_x;
    let inner_w = panel.w.saturating_sub(pad_x.saturating_mul(2)).max(1);
    let inner_top = panel.y + pad_y;
    let inner_bottom = panel.y + panel.h.saturating_sub(pad_y);

    let meta_y = inner_top;
    let meta_h = meta_lh as u32;

    let prompt_lines = if h >= 300 && !short_compact { 3u32 } else { 2u32 };
    let prompt_y = meta_y + meta_h + gap;
    let prompt_h = (prompt_lh as u32).saturating_mul(prompt_lines);

    let choices_y = prompt_y + prompt_h + gap;
    let choice_step = choice_h + choice_gap;

    let (feedback_y, feedback_h, choices_bottom) = if submitted {
        let fb_lines = if h >= 300 && w <= 360 { 3u32 } else { 2u32 };
        let fb_h = (feedback_lh as u32)
            .saturating_mul(fb_lines)
            .saturating_add(feedback_pad_y.saturating_mul(2));
        let fb_y = inner_bottom.saturating_sub(fb_h);
        let ch_bottom = fb_y.saturating_sub(gap);
        (fb_y, fb_h, ch_bottom)
    } else {
        (inner_bottom, 0u32, inner_bottom)
    };

    let choices_h = choices_bottom.saturating_sub(choices_y);
    let visible_choices = if choices_h >= choice_h {
        ((choices_h + choice_gap) / choice_step) as usize
    } else {
        0
    };

    NotebookQuizLayout {
        margin_x,
        avail_w,
        show_screen_title,
        screen_title_y,
        screen_title_px,
        screen_title_lh,
        panel,
        pad_y,
        inner_x,
        inner_w,
        meta_y,
        meta_h,
        meta_px,
        meta_lh,
        prompt_y,
        prompt_h,
        prompt_px,
        prompt_lh,
        choices_y,
        choices_h,
        choice_h,
        choice_step,
        choice_px,
        choice_lh,
        visible_choices,
        feedback_y,
        feedback_h,
        feedback_px,
        feedback_lh,
        feedback_pad_x,
        feedback_pad_y,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlayerActionsLayout {
    pub compact: bool,
    pub panel: DirtyRect,
    pub inner_pad: u32,
    pub hdr_x: u32,
    pub hdr_w: u32,
    pub title_y: u32,
    pub title_px: f32,
    pub title_lh: f32,
    pub sub_y: u32,
    pub sub_px: f32,
    pub sub_lh: f32,
    pub list_y: u32,
    pub row_h: u32,
    pub row_step: u32,
    pub row_px: f32,
    pub row_lh: f32,
    pub val_px: f32,
    pub val_lh: f32,
    pub max_vis: usize,
    pub foot_y: u32,
}

pub(crate) fn player_actions_footer_text(compact: bool) -> &'static str {
    if compact {
        "L/R Speed · A Select · B Close"
    } else {
        "Left/Right Speed · A Select · B Close"
    }
}

pub(crate) fn compute_player_actions_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    item_count: usize,
    has_status: bool,
) -> PlayerActionsLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let compact = w < 520 || h < 420;
    let tiny = w <= 360 || h <= 260;
    let outer_pad = if compact { 12u32 } else { 32u32 };
    let bw = 540u32.min(w.saturating_sub(outer_pad * 2)).max(w.min(200));
    let inner_pad = if compact { 10u32 } else { 20u32 };

    let title_px = if tiny {
        (hd.px * 0.40).clamp(14.0, 17.0)
    } else if compact {
        (hd.px * 0.50).clamp(15.0, 20.0)
    } else {
        (hd.px * 0.68).clamp(24.0, 34.0)
    };
    let title_lh = (title_px * 1.2).ceil();
    let sub_px = if tiny {
        (mt.px * 0.64).clamp(11.0, 13.0)
    } else if compact {
        (mt.px * 0.72).clamp(11.5, 15.0)
    } else {
        (mt.px * 0.88).clamp(16.0, 22.0)
    };
    let sub_lh = (sub_px * 1.2).ceil();
    let row_px = if tiny {
        (rw.px * 0.58).clamp(12.0, 15.0)
    } else if compact {
        (rw.px * 0.68).clamp(13.0, 17.0)
    } else {
        (rw.px * 0.84).clamp(19.0, 26.0)
    };
    let row_lh = (row_px * 1.2).ceil();

    let top_pad = if tiny { 6u32 } else if compact { 8u32 } else { 14u32 };
    let title_sub_gap = if tiny { 2u32 } else if compact { 4u32 } else { 6u32 };
    let hdr_bottom_gap = if tiny { 4u32 } else if compact { 6u32 } else { 10u32 };
    let sub_rel_y = top_pad + (title_lh as u32) + title_sub_gap;
    let header_h = if has_status {
        sub_rel_y + (sub_lh as u32) + hdr_bottom_gap
    } else {
        top_pad + (title_lh as u32) + hdr_bottom_gap
    };

    let row_h = if tiny {
        (row_lh as u32 + 8).max(26)
    } else if compact {
        (row_lh as u32 + 12).max(34)
    } else {
        (row_lh as u32 + 12).max(44)
    };
    let row_gap = if tiny { 3u32 } else { 4u32 };
    let row_step = row_h + row_gap;
    let foot_pad_top = if tiny { 4u32 } else { 6u32 };
    let foot_pad_bot = if tiny { 4u32 } else { 8u32 };
    let foot_h = (sub_lh as u32) + foot_pad_bot;

    let desired_bh = header_h + (item_count as u32) * row_step + foot_pad_top + foot_h;
    let max_bh = h.saturating_sub(if tiny { 12 } else if compact { 16 } else { 32 });
    let bh = desired_bh.min(max_bh).max(120u32.min(h));
    let bx = w.saturating_sub(bw) / 2;
    let by = h.saturating_sub(bh) / 2;

    let list_y = by + header_h;
    let foot_y = by + bh.saturating_sub(foot_h);
    let list_avail = foot_y.saturating_sub(list_y + foot_pad_top);
    let max_vis = ((list_avail + row_gap) / row_step.max(1))
        .clamp(1, item_count.max(1) as u32) as usize;

    PlayerActionsLayout {
        compact,
        panel: DirtyRect { x: bx, y: by, w: bw, h: bh },
        inner_pad,
        hdr_x: bx + inner_pad + 4,
        hdr_w: bw.saturating_sub(inner_pad * 2 + 8),
        title_y: by + top_pad,
        title_px,
        title_lh,
        sub_y: by + sub_rel_y,
        sub_px,
        sub_lh,
        list_y,
        row_h,
        row_step,
        row_px,
        row_lh,
        val_px: sub_px,
        val_lh: sub_lh,
        max_vis,
        foot_y,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HelpModalLayout {
    pub panel: DirtyRect,
    pub pad_x: u32,
    pub text_w: u32,
    pub title_y: u32,
    pub title_px: f32,
    pub title_lh: f32,
    pub body_y: u32,
    pub line_px: f32,
    pub line_lh: f32,
    pub line_step: u32,
    pub max_vis: usize,
    pub foot_y: u32,
    pub foot_px: f32,
    pub foot_lh: f32,
}

pub(crate) fn compute_help_modal_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    title: &str,
    lines: &[&str],
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> HelpModalLayout {
    let lb = TypeMetrics::for_role(TypeRole::Label, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let compact = w < 520 || h < 420;
    let tiny_h = h <= 260;
    let pad_outer = if compact { 12u32 } else { 32u32 };
    let bw = if compact {
        w.saturating_sub(pad_outer).max(w.min(200))
    } else {
        720u32.min(w.saturating_sub(pad_outer)).max(w.min(200))
    };
    let pad_x = if compact { 10u32 } else { 24u32 };
    let text_w = bw.saturating_sub(pad_x * 2).max(48);
    let max_w = text_w as f32;

    let mut title_px = if tiny_h {
        (lb.px * 0.56).clamp(13.0, 15.5)
    } else if compact {
        (lb.px * 0.72).clamp(14.0, 18.0)
    } else {
        lb.px.clamp(20.0, 28.0)
    };
    for _ in 0..3 {
        let w_title = measure(title_px, 600, title);
        if w_title <= max_w || title_px <= 9.5 {
            break;
        }
        title_px = (title_px * (max_w / w_title) * 0.98).clamp(9.5, (title_px - 0.25).max(9.5));
    }
    let title_lh = (title_px * 1.18).ceil();

    let mut line_px = if tiny_h {
        (mt.px * 0.58).clamp(11.0, 13.0)
    } else if compact {
        (mt.px * 0.68).clamp(11.5, 14.5)
    } else {
        (mt.px * 0.92).clamp(16.0, 23.0)
    };
    for _ in 0..3 {
        let widest = lines
            .iter()
            .map(|l| measure(line_px, 400, l))
            .fold(0.0f32, f32::max);
        if widest <= max_w || line_px <= 9.0 {
            break;
        }
        line_px = (line_px * (max_w / widest) * 0.98).clamp(9.0, (line_px - 0.25).max(9.0));
    }
    let line_lh = (line_px * 1.18).ceil();
    let line_gap = if tiny_h { 1u32 } else if compact { 3u32 } else { 5u32 };
    let line_step = (line_lh as u32) + line_gap;

    let title_top = if tiny_h { 6u32 } else if compact { 10u32 } else { 16u32 };
    let hdr_gap = if tiny_h { 4u32 } else if compact { 6u32 } else { 10u32 };
    let header_h = title_top + (title_lh as u32) + hdr_gap;

    let foot_px = if tiny_h { line_px.min(12.0) } else { line_px.min(20.0) };
    let foot_lh = (foot_px * 1.18).ceil();
    let foot_pad_top = if tiny_h { 4u32 } else { 8u32 };
    let foot_pad_bot = if tiny_h { 4u32 } else { 10u32 };
    let foot_h = (foot_lh as u32) + foot_pad_bot;

    let max_bh = h.saturating_sub(pad_outer).min(if compact { h } else { 540 });
    let desired_bh = header_h + (lines.len() as u32) * line_step + foot_pad_top + foot_h;
    let bh = desired_bh.min(max_bh).max(h.min(160));
    let bx = w.saturating_sub(bw) / 2;
    let by = h.saturating_sub(bh) / 2;

    let body_y = by + header_h;
    let foot_y = by + bh.saturating_sub(foot_h);
    let avail_h = foot_y.saturating_sub(body_y + foot_pad_top);
    let max_vis = (avail_h / line_step.max(1)).max(1) as usize;

    HelpModalLayout {
        panel: DirtyRect { x: bx, y: by, w: bw, h: bh },
        pad_x,
        text_w,
        title_y: by + title_top,
        title_px,
        title_lh,
        body_y,
        line_px,
        line_lh,
        line_step,
        max_vis,
        foot_y,
        foot_px,
        foot_lh,
    }
}

/// Controls help lines shown in the FN Help modal (§§14-15).
pub fn controls_help_lines(active_player: bool) -> &'static [&'static str] {
    if active_player {
        &[
            "A · Play / Pause",
            "B · Stop playback",
            "Left/Right · Seek -1s / +1s",
            "L2 / R2 · Seek -10s / +10s",
            "L1 / R1 · Seek -60s / +60s",
            "Y · Player Actions (Jump, Stop)",
            "Y > Speed · 0.5-3x (incl 1.25x)",
            "SELECT · Quick Controls",
            "START · Quick Switcher",
            "FN · Close Help",
        ]
    } else {
        &[
            "A · Confirm / Reveal / Play-Pause",
            "B · Back / Cancel / Stop player",
            "X · Undo last action",
            "Y · Actions (Speed 0.5-3x) / Shift",
            "SELECT · Quick Controls",
            "START · Quick Switcher",
            "FN · Controls Help",
            "L1/L2/R2/R1 · Grade / Slides jump",
            "Seek · L/R ±1s, L2/R2 ±10s, L1/R1 ±60s",
            "R3 · Reset Zoom · Sticks: Pan/Zoom",
        ]
    }
}

/// Honest readable control hint for an open Media or YouTube playback session (§§14-15).
pub fn media_active_hint(transcript_only: bool, audio_only: bool) -> &'static str {
    if transcript_only {
        "Up/Down Cues · L1/R1 Page · B Back"
    } else if audio_only {
        "A Play/Pause · Left/Right ±1s · L2/R2 ±10s · L1/R1 ±60s · Y Actions · B Stop"
    } else {
        "A Play/Pause · Left/Right ±1s · L2/R2 ±10s · L1/R1 ±60s · Y Actions · B Stop"
    }
}

/// Active player hint including live keep-screen-on state for video sessions (§§12, 14-15).
pub fn media_active_hint_with_screen_on(
    transcript_only: bool,
    audio_only: bool,
    keep_screen_on: bool,
) -> String {
    if transcript_only || audio_only {
        media_active_hint(transcript_only, audio_only).to_string()
    } else {
        let state = if keep_screen_on { "ON" } else { "OFF" };
        format!(
            "A Play/Pause · Left/Right ±1s · L2/R2 ±10s · L1/R1 ±60s · Y Actions (Screen On: {state}) · B Stop"
        )
    }
}

/// Active YouTube player banner text including speed and live keep-screen-on state (§§12, 14-15).
pub fn youtube_player_banner_text(
    player: &crate::mpv_ipc::MpvController,
    keep_screen_on: bool,
) -> String {
    let sp = &player.snapshot;
    let base = player.status_banner_text(true);
    if sp.running
        && !matches!(
            sp.diag_state,
            crate::mpv_ipc::PlaybackDiagState::Starting
                | crate::mpv_ipc::PlaybackDiagState::BufferingOrStalled
        )
    {
        if player.audio_only {
            format!("{base} · A Play/Pause · Y Actions · B Stop")
        } else {
            let state = if keep_screen_on { "ON" } else { "OFF" };
            format!("{base} · Screen On: {state} · A Play/Pause · Y Actions · B Stop")
        }
    } else {
        base
    }
}

fn youtube_empty_downloads_message(tiny: bool) -> &'static str {
    if tiny {
        "No downloads yet.\nPress A to Search, then Y on a result to download."
    } else {
        "No downloaded videos yet.\nPress A to Search, then press Y on a result to download video or audio."
    }
}

fn youtube_search_history_heading(w: u32) -> &'static str {
    if w < 480 {
        "Search History (A Search)"
    } else {
        "Search History (A Search · Y Actions)"
    }
}

fn youtube_idle_footer_candidates(youtube: &crate::youtube::YouTubeState) -> [&'static str; 3] {
    match youtube.tab {
        crate::youtube::YouTubeTab::Downloads => {
            if youtube.downloads.is_empty() {
                [
                    "A Search · L1/R1 Tabs · Y Actions · B Back",
                    "A Search · L1/R1 Tabs · B Back",
                    "A Search · B Back",
                ]
            } else {
                [
                    "A Play · Y Actions · L1/R1 Tabs · B Back",
                    "A Play · Y Actions · L1/R1 · B Back",
                    "A Play · Y Actions · B Back",
                ]
            }
        }
        crate::youtube::YouTubeTab::Search => {
            if !youtube.search_results.is_empty() {
                if youtube.selected_idx == 0 {
                    [
                        "A New Search · Y Actions · L1/R1 Tabs · B Back",
                        "A Search · Y Actions · L1/R1 · B Back",
                        "A Search · B Back",
                    ]
                } else {
                    [
                        "A Play · Y Download/Actions · L1/R1 Tabs · B Back",
                        "A Play · Y Actions · L1/R1 · B Back",
                        "A Play · Y Actions · B Back",
                    ]
                }
            } else if !youtube.search_history.is_empty() {
                if youtube.selected_idx == 0 {
                    [
                        "A New Search · Y Actions · L1/R1 Tabs · B Back",
                        "A Search · Y Actions · L1/R1 · B Back",
                        "A Search · B Back",
                    ]
                } else {
                    [
                        "A Search Again · Y Actions · L1/R1 Tabs · B Back",
                        "A Search · Y Actions · L1/R1 · B Back",
                        "A Search · Y Actions · B Back",
                    ]
                }
            } else {
                [
                    "A Search · L1/R1 Tabs · Y Actions · B Back",
                    "A Search · L1/R1 Tabs · B Back",
                    "A Search · B Back",
                ]
            }
        }
        crate::youtube::YouTubeTab::Home | crate::youtube::YouTubeTab::Subscriptions => {
            let empty = if youtube.tab == crate::youtube::YouTubeTab::Home {
                youtube.home_results.is_empty()
            } else {
                youtube.subs_results.is_empty()
            };
            if empty {
                [
                    "A Load Feed · Y Actions · L1/R1 Tabs · B Back",
                    "A Load · Y Actions · L1/R1 · B Back",
                    "A Load · B Back",
                ]
            } else {
                [
                    "A Play · Y Download/Actions · L1/R1 Tabs · B Back",
                    "A Play · Y Actions · L1/R1 · B Back",
                    "A Play · Y Actions · B Back",
                ]
            }
        }
        crate::youtube::YouTubeTab::Account => [
            "A Select · B Back · L1/R1 Tabs",
            "A Select · L1/R1 · B Back",
            "A Select · B Back",
        ],
    }
}

/// Computes right-aligned Decks actions badge geometry `(icon_x, text_x, text_box_w)`
/// so the badge text fits without horizontal clipping or icon/title overlap.
pub fn layout_decks_badge(
    w: u32,
    margin: u32,
    title_w: u32,
    text_w: u32,
    icon_sz: u32,
    icon_gap: u32,
) -> (Option<u32>, u32, u32) {
    let right_edge = w.saturating_sub(margin);
    let left_limit = margin.saturating_add(title_w).saturating_add(12);
    let avail = right_edge.saturating_sub(left_limit);
    let desired_text_w = text_w.saturating_add(4);
    let icon_total = icon_sz.saturating_add(icon_gap);
    if desired_text_w.saturating_add(icon_total) <= avail {
        let box_w = desired_text_w;
        let text_x = right_edge.saturating_sub(box_w);
        let icon_x = text_x.saturating_sub(icon_total);
        (Some(icon_x), text_x, box_w)
    } else if avail > icon_total.saturating_add(48) {
        let box_w = avail.saturating_sub(icon_total);
        let text_x = right_edge.saturating_sub(box_w);
        let icon_x = text_x.saturating_sub(icon_total);
        (Some(icon_x), text_x, box_w)
    } else {
        let box_w = avail.max(1);
        let text_x = right_edge.saturating_sub(box_w);
        (None, text_x, box_w)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct DecksLayout {
    margin_x: u32,
    avail_w: u32,
    title_y: u32,
    title_px: f32,
    title_lh: f32,
    badge_px: f32,
    badge_lh: f32,
    badge_icon_sz: u32,
    badge_icon_gap: u32,
    col_hdr_y: u32,
    col_hdr_px: f32,
    col_hdr_lh: f32,
    today_x: u32,
    today_w: u32,
    col_new_x: u32,
    col_new_w: u32,
    col_lrn_x: u32,
    col_lrn_w: u32,
    col_rev_x: u32,
    col_rev_w: u32,
    col_gap: u32,
    name_col_gap: u32,
    row_pad_left: u32,
    row_pad_right: u32,
    icon_sz: u32,
    icon_gap: u32,
    indent_step: u32,
    list_y: u32,
    list_bottom: u32,
    row_h: u32,
    row_gap: u32,
    row_step: u32,
    row_px: f32,
    row_lh: f32,
    count_px: f32,
    count_lh: f32,
    max_visible: usize,
    goal_y: u32,
    goal_px: f32,
    goal_lh: f32,
    goal_left_w: u32,
    goal_right_x: u32,
    goal_right_w: u32,
    bar_y: u32,
    bar_h: u32,
}

impl DecksLayout {
    fn row_name_geometry(&self, level: u32) -> (u32, u32, u32) {
        let raw_indent = level.min(3).saturating_mul(self.indent_step);
        let base_x = self.margin_x.saturating_add(self.row_pad_left);
        let right_limit = self.col_new_x.saturating_sub(self.name_col_gap);
        let max_indent = right_limit
            .saturating_sub(base_x)
            .saturating_sub(self.icon_sz.saturating_add(self.icon_gap).saturating_add(40));
        let indent = raw_indent.min(max_indent);
        let icon_x = base_x.saturating_add(indent);
        let name_x = icon_x.saturating_add(self.icon_sz).saturating_add(self.icon_gap);
        let name_w = right_limit.saturating_sub(name_x).max(16);
        (icon_x, name_x, name_w)
    }
}

fn compute_decks_layout(w: u32, h: u32, text_scale: TextScale) -> DecksLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let lb = TypeMetrics::for_role(TypeRole::Label, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let strip_compact = w < 520 || h < 360;
    let tiny = w <= 360 || h <= 260;
    let narrow_tiny = w < 280;
    let compact = !tiny && (w < 520 || h <= 360);
    let medium = !tiny && !compact && (w < 760 || h < 560);

    let margin_x = if narrow_tiny {
        8u32
    } else if tiny {
        10u32
    } else if compact {
        12u32
    } else if strip_compact {
        16u32
    } else if w < 640 {
        24u32
    } else {
        48u32
    };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);

    let (
        title_y,
        title_px,
        title_lh,
        badge_px,
        badge_lh,
        badge_icon_sz,
        badge_icon_gap,
        col_hdr_px,
        col_hdr_lh,
        row_px,
        row_lh,
        count_px,
        count_lh,
        goal_px,
        goal_lh,
        base_row_h,
        row_gap,
        row_pad_left,
        row_pad_right,
        icon_sz,
        icon_gap,
        indent_step,
        col_gap,
        name_col_gap,
        hdr_to_cols_gap,
        cols_to_list_gap,
        list_to_goal_gap,
        goal_to_bar_gap,
        bar_h,
        bar_bottom_margin,
    ) = if tiny {
        let t_px = if narrow_tiny {
            (hd.px * 0.34).clamp(14.0, 15.0)
        } else {
            (hd.px * 0.38).clamp(15.0, 16.5)
        };
        let b_px = if narrow_tiny {
            (mt.px * 0.50).clamp(11.0, 11.2)
        } else {
            (mt.px * 0.54).clamp(11.0, 12.0)
        };
        let ch_px = if narrow_tiny {
            (lb.px * 0.42).clamp(11.0, 11.2)
        } else {
            (lb.px * 0.44).clamp(11.0, 12.0)
        };
        let r_px = if narrow_tiny {
            (rw.px * 0.42).clamp(11.5, 12.5)
        } else {
            (rw.px * 0.44).clamp(12.0, 13.5)
        };
        let c_px = if narrow_tiny {
            (rw.px * 0.40).clamp(11.0, 11.5)
        } else {
            (rw.px * 0.42).clamp(11.5, 12.5)
        };
        let g_px = if narrow_tiny {
            (mt.px * 0.50).clamp(11.0, 11.2)
        } else {
            (mt.px * 0.52).clamp(11.0, 11.8)
        };
        (
            if strip_compact { 30u32 } else { 52u32 },
            t_px,
            (t_px * 1.20).ceil(),
            b_px,
            (b_px * 1.22).ceil(),
            14u32,
            4u32,
            ch_px,
            (ch_px * 1.22).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            c_px,
            (c_px * 1.22).ceil(),
            g_px,
            (g_px * 1.22).ceil(),
            if h >= 300 { 32u32 } else { 30u32 },
            if h >= 300 { 4u32 } else { 3u32 },
            if narrow_tiny { 6u32 } else { 8u32 },
            8u32,
            if narrow_tiny { 12u32 } else { 14u32 },
            if narrow_tiny { 4u32 } else { 6u32 },
            if narrow_tiny { 6u32 } else { 8u32 },
            if narrow_tiny { 5u32 } else { 6u32 },
            if narrow_tiny { 6u32 } else { 8u32 },
            3u32,
            4u32,
            5u32,
            3u32,
            5u32,
            5u32,
        )
    } else if compact {
        let t_px = (hd.px * 0.44).clamp(17.0, 20.0);
        let b_px = (mt.px * 0.64).clamp(12.5, 14.5);
        let ch_px = (lb.px * 0.54).clamp(12.5, 15.0);
        let r_px = (rw.px * 0.52).clamp(14.0, 17.0);
        let c_px = (rw.px * 0.50).clamp(13.5, 16.0);
        let g_px = (mt.px * 0.62).clamp(12.0, 14.0);
        (
            if strip_compact { 32u32 } else { 52u32 },
            t_px,
            (t_px * 1.20).ceil(),
            b_px,
            (b_px * 1.22).ceil(),
            16u32,
            5u32,
            ch_px,
            (ch_px * 1.22).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            c_px,
            (c_px * 1.22).ceil(),
            g_px,
            (g_px * 1.22).ceil(),
            if h >= 440 { 44u32 } else { 36u32 },
            if h >= 440 { 5u32 } else { 4u32 },
            10u32,
            10u32,
            18u32,
            6u32,
            12u32,
            8u32,
            10u32,
            4u32,
            5u32,
            6u32,
            4u32,
            6u32,
            7u32,
        )
    } else if medium {
        let t_px = (hd.px * 0.72).clamp(24.0, 34.0);
        let b_px = (mt.px * 0.80).clamp(15.0, 19.5);
        let ch_px = (lb.px * 0.76).clamp(16.0, 21.5);
        let r_px = (rw.px * 0.74).clamp(18.5, 24.0);
        let c_px = (rw.px * 0.72).clamp(17.5, 23.0);
        let g_px = (mt.px * 0.78).clamp(15.0, 19.0);
        (
            if strip_compact { 34u32 } else { 54u32 },
            t_px,
            (t_px * 1.20).ceil(),
            b_px,
            (b_px * 1.22).ceil(),
            18u32,
            6u32,
            ch_px,
            (ch_px * 1.22).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            c_px,
            (c_px * 1.22).ceil(),
            g_px,
            (g_px * 1.22).ceil(),
            if h >= 560 { 58u32 } else { 52u32 },
            5u32,
            14u32,
            14u32,
            20u32,
            8u32,
            16u32,
            10u32,
            12u32,
            6u32,
            6u32,
            10u32,
            6u32,
            7u32,
            14u32,
        )
    } else {
        (
            56u32,
            hd.px,
            hd.line_h,
            mt.px,
            mt.line_h,
            22u32,
            8u32,
            lb.px,
            lb.line_h,
            rw.px,
            rw.line_h,
            rw.px,
            rw.line_h,
            mt.px,
            mt.line_h,
            64u32,
            4u32,
            18u32,
            16u32,
            22u32,
            10u32,
            24u32,
            12u32,
            16u32,
            10u32,
            10u32,
            12u32,
            8u32,
            8u32,
            24u32,
        )
    };

    let col_new_w = ((col_hdr_px * 2.80).max(count_px * 2.75)).ceil() as u32;
    let col_lrn_w = ((col_hdr_px * 3.45).max(count_px * 2.75)).ceil() as u32;
    let col_rev_w = ((col_hdr_px * 4.25).max(count_px * 2.75)).ceil() as u32;
    let row_right_inner = margin_x.saturating_add(avail_w).saturating_sub(row_pad_right);
    let col_rev_x = row_right_inner.saturating_sub(col_rev_w);
    let col_lrn_x = col_rev_x.saturating_sub(col_gap).saturating_sub(col_lrn_w);
    let col_new_x = col_lrn_x.saturating_sub(col_gap).saturating_sub(col_new_w);
    let today_x = margin_x.saturating_add(row_pad_left);
    let today_w = col_new_x.saturating_sub(name_col_gap).saturating_sub(today_x).max(24);

    let col_hdr_y = title_y
        .saturating_add(title_lh.ceil() as u32)
        .saturating_add(hdr_to_cols_gap);
    let list_y = col_hdr_y
        .saturating_add(col_hdr_lh.ceil() as u32)
        .saturating_add(cols_to_list_gap);
    let bar_y = h.saturating_sub(bar_bottom_margin.saturating_add(bar_h));
    let goal_h = goal_lh.ceil() as u32;
    let goal_y = bar_y.saturating_sub(goal_to_bar_gap.saturating_add(goal_h));
    let list_bottom = goal_y.saturating_sub(list_to_goal_gap);
    let list_h = list_bottom.saturating_sub(list_y);

    let row_h = if list_h >= base_row_h {
        base_row_h
    } else {
        list_h.max(1)
    };
    let row_step = row_h.saturating_add(row_gap);
    let max_visible = if list_h >= row_h {
        ((list_h.saturating_add(row_gap)) / row_step.max(1)).max(1) as usize
    } else {
        1
    };

    let goal_left_w = ((goal_px * 6.2).ceil() as u32).min(avail_w / 2);
    let goal_right_x = margin_x.saturating_add(goal_left_w).saturating_add(col_gap);
    let goal_right_w = margin_x
        .saturating_add(avail_w)
        .saturating_sub(goal_right_x)
        .max(24);

    DecksLayout {
        margin_x,
        avail_w,
        title_y,
        title_px,
        title_lh,
        badge_px,
        badge_lh,
        badge_icon_sz,
        badge_icon_gap,
        col_hdr_y,
        col_hdr_px,
        col_hdr_lh,
        today_x,
        today_w,
        col_new_x,
        col_new_w,
        col_lrn_x,
        col_lrn_w,
        col_rev_x,
        col_rev_w,
        col_gap,
        name_col_gap,
        row_pad_left,
        row_pad_right,
        icon_sz,
        icon_gap,
        indent_step,
        list_y,
        list_bottom,
        row_h,
        row_gap,
        row_step,
        row_px,
        row_lh,
        count_px,
        count_lh,
        max_visible,
        goal_y,
        goal_px,
        goal_lh,
        goal_left_w,
        goal_right_x,
        goal_right_w,
        bar_y,
        bar_h,
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct FilesLayout {
    margin_x: u32,
    avail_w: u32,
    crumb_y: u32,
    crumb_px: f32,
    crumb_lh: f32,
    clip_rect: Option<DirtyRect>,
    clip_px: f32,
    clip_lh: f32,
    list_y: u32,
    list_bottom: u32,
    row_h: u32,
    row_gap: u32,
    row_step: u32,
    row_pad_left: u32,
    row_pad_right: u32,
    icon_sz: u32,
    icon_gap: u32,
    name_x: u32,
    name_w: u32,
    col_gap: u32,
    right_x: u32,
    right_w: u32,
    row_px: f32,
    row_lh: f32,
    meta_px: f32,
    meta_lh: f32,
    max_visible: usize,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
    foot_storage_x: u32,
    foot_storage_w: u32,
    foot_gap: u32,
    foot_action_x: u32,
    foot_action_w: u32,
}

fn compute_files_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    has_clipboard: bool,
) -> FilesLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let strip_compact = w < 520 || h < 360;
    let tiny = w <= 360 || h <= 260;
    let narrow_tiny = w < 280;
    let compact = !tiny && (w < 520 || h <= 360);
    let medium = !tiny && !compact && (w < 760 || h < 560);

    let margin_x = if narrow_tiny {
        8u32
    } else if tiny {
        10u32
    } else if compact {
        12u32
    } else if strip_compact {
        16u32
    } else if w < 640 {
        24u32
    } else {
        48u32
    };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);

    let (
        crumb_y,
        crumb_px,
        crumb_lh,
        clip_h,
        clip_px,
        clip_lh,
        row_px,
        row_lh,
        meta_px,
        meta_lh,
        foot_px,
        foot_lh,
        base_row_h,
        row_gap,
        row_pad_left,
        row_pad_right,
        icon_sz,
        icon_gap,
        col_gap,
        section_gap,
        clip_gap,
        foot_gap,
        list_foot_gap,
        foot_bottom_margin,
    ) = if tiny {
        let cr_px = if narrow_tiny {
            (hd.px * 0.34).clamp(14.0, 15.0)
        } else {
            (hd.px * 0.38).clamp(15.0, 16.5)
        };
        let cl_px = (mt.px * 0.52).clamp(11.0, 11.8);
        let r_px = if narrow_tiny {
            (rw.px * 0.42).clamp(11.5, 12.5)
        } else {
            (rw.px * 0.44).clamp(12.0, 13.5)
        };
        let m_px = if narrow_tiny {
            (mt.px * 0.50).clamp(11.0, 11.2)
        } else {
            (mt.px * 0.54).clamp(11.0, 12.0)
        };
        let f_px = if narrow_tiny {
            (mt.px * 0.50).clamp(11.0, 11.2)
        } else {
            (mt.px * 0.52).clamp(11.0, 11.8)
        };
        (
            if strip_compact { 30u32 } else { 52u32 },
            cr_px,
            (cr_px * 1.20).ceil(),
            24u32,
            cl_px,
            (cl_px * 1.20).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            m_px,
            (m_px * 1.22).ceil(),
            f_px,
            (f_px * 1.22).ceil(),
            if h >= 300 { 32u32 } else { 30u32 },
            if h >= 300 { 4u32 } else { 3u32 },
            if narrow_tiny { 6u32 } else { 8u32 },
            8u32,
            14u32,
            if narrow_tiny { 5u32 } else { 6u32 },
            if narrow_tiny { 6u32 } else { 8u32 },
            4u32,
            3u32,
            6u32,
            5u32,
            5u32,
        )
    } else if compact {
        let cr_px = (hd.px * 0.44).clamp(17.0, 20.0);
        let cl_px = (mt.px * 0.62).clamp(12.0, 14.0);
        let r_px = (rw.px * 0.52).clamp(14.0, 17.0);
        let m_px = (mt.px * 0.64).clamp(12.5, 15.0);
        let f_px = (mt.px * 0.60).clamp(12.0, 13.5);
        (
            if strip_compact { 32u32 } else { 52u32 },
            cr_px,
            (cr_px * 1.20).ceil(),
            28u32,
            cl_px,
            (cl_px * 1.22).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            m_px,
            (m_px * 1.22).ceil(),
            f_px,
            (f_px * 1.22).ceil(),
            if h >= 440 { 44u32 } else { 36u32 },
            if h >= 440 { 5u32 } else { 4u32 },
            10u32,
            10u32,
            18u32,
            6u32,
            10u32,
            6u32,
            4u32,
            8u32,
            6u32,
            6u32,
        )
    } else if medium {
        let cr_px = (hd.px * 0.72).clamp(24.0, 34.0);
        let cl_px = (mt.px * 0.78).clamp(14.5, 18.0);
        let r_px = (rw.px * 0.74).clamp(18.5, 24.0);
        let m_px = (mt.px * 0.78).clamp(15.0, 19.5);
        let f_px = (mt.px * 0.65).clamp(13.0, 15.0);
        (
            if strip_compact { 34u32 } else { 54u32 },
            cr_px,
            (cr_px * 1.20).ceil(),
            34u32,
            cl_px,
            (cl_px * 1.22).ceil(),
            r_px,
            (r_px * 1.22).ceil(),
            m_px,
            (m_px * 1.22).ceil(),
            f_px,
            (f_px * 1.22).ceil(),
            if h >= 560 { 58u32 } else { 52u32 },
            5u32,
            14u32,
            14u32,
            20u32,
            8u32,
            12u32,
            8u32,
            6u32,
            10u32,
            10u32,
            10u32,
        )
    } else {
        let cl_px = mt.px * 0.90;
        let f_px = (mt.px * 0.80).clamp(15.5, 19.5);
        (
            52u32,
            hd.px,
            hd.line_h,
            42u32,
            cl_px,
            (cl_px * 1.25).ceil(),
            rw.px * 0.92,
            rw.line_h,
            mt.px,
            mt.line_h,
            f_px,
            (f_px * 1.25).ceil(),
            66u32,
            4u32,
            18u32,
            16u32,
            24u32,
            10u32,
            14u32,
            9u32,
            8u32,
            14u32,
            12u32,
            14u32,
        )
    };

    let after_crumb = crumb_y.saturating_add(crumb_lh.ceil() as u32);
    let (clip_rect, list_y) = if has_clipboard {
        let cy = after_crumb.saturating_add(clip_gap);
        let rect = DirtyRect { x: margin_x, y: cy, w: avail_w, h: clip_h };
        (Some(rect), cy.saturating_add(clip_h).saturating_add(section_gap))
    } else {
        (None, after_crumb.saturating_add(section_gap))
    };

    let foot_h = foot_lh.ceil() as u32;
    let foot_y = h.saturating_sub(foot_bottom_margin.saturating_add(foot_h));
    let list_bottom = foot_y.saturating_sub(list_foot_gap);
    let list_h = list_bottom.saturating_sub(list_y);

    let row_h = if list_h >= base_row_h {
        base_row_h
    } else {
        list_h.max(1)
    };
    let row_step = row_h.saturating_add(row_gap);
    let max_visible = if list_h >= row_h {
        ((list_h.saturating_add(row_gap)) / row_step.max(1)).max(1) as usize
    } else {
        1
    };

    let row_right_inner = margin_x.saturating_add(avail_w).saturating_sub(row_pad_right);
    let name_x = margin_x
        .saturating_add(row_pad_left)
        .saturating_add(icon_sz)
        .saturating_add(icon_gap);
    let max_right_w = row_right_inner
        .saturating_sub(name_x)
        .saturating_sub(col_gap)
        .saturating_sub(48);
    let right_w = ((meta_px * 6.0).ceil() as u32).min(max_right_w).max(52);
    let right_x = row_right_inner.saturating_sub(right_w);
    let name_w = right_x.saturating_sub(col_gap).saturating_sub(name_x).max(24);

    let foot_action_w = ((foot_px * 6.0).ceil() as u32).min(avail_w / 2);
    let foot_action_x = margin_x.saturating_add(avail_w).saturating_sub(foot_action_w);
    let foot_storage_x = margin_x;
    let foot_storage_w = foot_action_x
        .saturating_sub(foot_gap)
        .saturating_sub(foot_storage_x)
        .max(24);

    FilesLayout {
        margin_x,
        avail_w,
        crumb_y,
        crumb_px,
        crumb_lh,
        clip_rect,
        clip_px,
        clip_lh,
        list_y,
        list_bottom,
        row_h,
        row_gap,
        row_step,
        row_pad_left,
        row_pad_right,
        icon_sz,
        icon_gap,
        name_x,
        name_w,
        col_gap,
        right_x,
        right_w,
        row_px,
        row_lh,
        meta_px,
        meta_lh,
        max_visible,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
        foot_storage_x,
        foot_storage_w,
        foot_gap,
        foot_action_x,
        foot_action_w,
    }
}

/// Preserves the active folder tail of a nested Files breadcrumb when the full path
/// exceeds `max_w`, returning the verbatim breadcrumb whenever it already fits.
fn fit_breadcrumb_text(
    crumb: &str,
    max_w: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> String {
    if max_w <= 16.0 || crumb.is_empty() || measure(crumb) <= max_w {
        return crumb.to_string();
    }
    let parts: Vec<&str> = crumb.split(" / ").collect();
    if parts.len() > 1 {
        let mut best: Option<String> = None;
        for start in (1..parts.len()).rev() {
            let cand = format!("… / {}", parts[start..].join(" / "));
            if measure(&cand) <= max_w {
                best = Some(cand);
            } else {
                break;
            }
        }
        if let Some(fitted) = best {
            return fitted;
        }
        return format!("… / {}", parts[parts.len() - 1]);
    }
    crumb.to_string()
}

fn format_files_storage_label(w: u32, used: u64, total: u64, avail: u64) -> String {
    let used_s = crate::sys_tools::format_bytes(used);
    let total_s = crate::sys_tools::format_bytes(total);
    let avail_s = crate::sys_tools::format_bytes(avail);
    if w >= 960 {
        format!("Study Storage: {used_s} used / {total_s} total ({avail_s} free)")
    } else if w >= 600 {
        format!("Storage: {used_s} / {total_s} ({avail_s} free)")
    } else if w >= 420 {
        format!("{used_s} / {total_s} ({avail_s} free)")
    } else if w >= 300 {
        format!("Storage: {avail_s} free")
    } else {
        format!("{avail_s} free")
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

fn draw_focus_box_on(
    fb: &mut Framebuffer,
    rect: DirtyRect,
    radius: f32,
    focused: bool,
    fill: [u8; 4],
    pal: &ThemePalette,
) {
    let bg = if focused { pal.focus_fill } else { fill };
    fb.fill_rounded_rect(rect, radius, bg);
    if focused {
        fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
    }
}

fn draw_vertical_scrollbar(
    fb: &mut Framebuffer,
    track: DirtyRect,
    offset: usize,
    visible: usize,
    total: usize,
    pal: &ThemePalette,
) {
    if track.w == 0 || track.h < 8 || total <= visible || visible == 0 {
        return;
    }
    fb.fill_rounded_rect(track, 2.0, pal.border_subtle);
    let track_h = track.h as u64;
    let thumb_h = ((track_h.saturating_mul(visible as u64)) / (total as u64))
        .clamp(12u64.min(track_h), track_h);
    let max_offset = total.saturating_sub(visible) as u64;
    let max_travel = track_h.saturating_sub(thumb_h);
    let thumb_off = if max_offset == 0 {
        0
    } else {
        (max_travel.saturating_mul((offset as u64).min(max_offset))) / max_offset
    };
    let thumb = DirtyRect {
        x: track.x,
        y: track.y + thumb_off as u32,
        w: track.w,
        h: thumb_h as u32,
    };
    fb.fill_rounded_rect(thumb, 2.0, pal.focus_ring);
}

#[derive(Debug, Clone, Copy)]
struct ReaderLayout {
    tiny: bool,
    compact: bool,
    margin_x: u32,
    avail_w: u32,
    hdr_y: u32,
    hdr_px: f32,
    hdr_lh: f32,
    hdr_h: u32,
    panel: DirtyRect,
    pad_x: u32,
    pad_y: u32,
    scrollbar_w: u32,
    inner_x: u32,
    inner_w: u32,
    doc_hdr_y: u32,
    doc_hdr_h: u32,
    meta_px: f32,
    meta_lh: f32,
    body_px: f32,
    body_lh: f32,
    body_y: u32,
    body_h: u32,
    body_line_step: u32,
    visible_text_lines: usize,
    table_hdr_y: u32,
    table_hdr_h: u32,
    table_rows_y: u32,
    table_row_h: u32,
    table_row_step: u32,
    visible_table_rows: usize,
    max_visible_table_cols: usize,
    list_row_px: f32,
    list_row_lh: f32,
    list_row_h: u32,
    list_row_step: u32,
    list_icon_sz: u32,
    list_badge_w: u32,
    visible_list_rows: usize,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

fn compute_reader_layout(w: u32, h: u32, text_scale: TextScale) -> ReaderLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let compact_status = w < 520 || h < 360;
    let status_bottom = if compact_status { 30u32 } else { 56u32 };
    let tiny = w <= 360 || h <= 260;
    let compact = !tiny && (w < 640 || h < 520);

    let margin_x = if tiny {
        8u32
    } else if compact {
        16u32
    } else if w < 900 {
        28u32
    } else {
        48u32
    };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(1);

    let (
        hdr_px,
        meta_px,
        body_px,
        list_row_px,
        foot_px,
        pad_x,
        pad_y,
        scrollbar_w,
        list_icon_sz,
        list_badge_w,
        min_col_w,
    ) = if tiny {
        (
            (hd.px * 0.30).clamp(12.0, 16.0),
            (mt.px * 0.48).clamp(9.6, 12.6),
            (mt.px * 0.54).clamp(10.8, 14.5),
            (rw.px * 0.44).clamp(11.0, 15.0),
            (mt.px * 0.45).clamp(9.5, 12.0),
            8u32,
            5u32,
            8u32,
            16u32,
            46u32,
            96u32,
        )
    } else if compact {
        (
            (hd.px * 0.44).clamp(16.0, 23.5),
            (mt.px * 0.58).clamp(11.5, 15.5),
            (mt.px * 0.66).clamp(13.0, 18.0),
            (rw.px * 0.56).clamp(14.0, 19.5),
            (mt.px * 0.54).clamp(10.8, 14.5),
            12u32,
            8u32,
            10u32,
            20u32,
            64u32,
            124u32,
        )
    } else {
        (
            (hd.px * 0.68).clamp(24.0, 36.0),
            (mt.px * 0.80).clamp(15.0, 21.5),
            (mt.px * 0.90).clamp(17.0, 24.0),
            (rw.px * 0.72).clamp(18.0, 25.0),
            (mt.px * 0.72).clamp(14.0, 19.5),
            18u32,
            12u32,
            12u32,
            24u32,
            88u32,
            165u32,
        )
    };

    let hdr_lh = (hdr_px * 1.20).ceil();
    let hdr_h = hdr_lh as u32;
    let meta_lh = (meta_px * 1.22).ceil();
    let body_lh = (body_px * if tiny { 1.25 } else if compact { 1.28 } else { 1.32 }).ceil();
    let body_line_step = (body_lh as u32 + if tiny { 1 } else { 2 }).max(16);
    let list_row_lh = (list_row_px * 1.20).ceil();
    let foot_lh = (foot_px * 1.20).ceil();
    let foot_h = (foot_lh as u32 + if tiny { 2 } else if compact { 4 } else { 6 }).max(15);

    let table_hdr_h = (meta_lh as u32 + if tiny { 4 } else if compact { 8 } else { 10 }).max(18);
    let table_row_h = (meta_lh as u32 + if tiny { 6 } else if compact { 10 } else { 12 }).max(20);
    let table_row_step = table_row_h + if tiny { 2 } else if compact { 3 } else { 4 };

    let list_row_h = (list_row_lh as u32 + if tiny { 12 } else if compact { 18 } else { 24 }).max(28);
    let list_row_step = list_row_h + if tiny { 4 } else if compact { 6 } else { 8 };

    let hdr_y = status_bottom + if tiny { 0 } else if compact { 2 } else { 4 };
    let panel_y = hdr_y + hdr_h + if tiny { 3 } else if compact { 6 } else { 10 };
    let foot_pad_bottom = if tiny { 3 } else if compact { 6 } else { 12 };
    let foot_y = h.saturating_sub(foot_h + foot_pad_bottom);
    let panel_gap_bottom = if tiny { 3 } else if compact { 6 } else { 10 };
    let panel_bottom = foot_y.saturating_sub(panel_gap_bottom);
    let panel_h = panel_bottom.saturating_sub(panel_y).max(1);
    let panel = DirtyRect {
        x: margin_x,
        y: panel_y,
        w: avail_w,
        h: panel_h,
    };

    let inner_x = panel.x + pad_x;
    let inner_w = panel.w.saturating_sub(pad_x.saturating_mul(2) + scrollbar_w).max(1);
    let doc_hdr_y = panel.y + pad_y;
    let doc_hdr_h = (meta_lh as u32 + 2).max(14);
    let body_y = doc_hdr_y + doc_hdr_h + if tiny { 4 } else { 8 };
    let panel_content_bottom = (panel.y + panel.h).saturating_sub(pad_y);
    let body_h = panel_content_bottom.saturating_sub(body_y);
    let visible_text_lines = (body_h / body_line_step.max(1)).max(1) as usize;

    let table_hdr_y = body_y;
    let table_rows_y = table_hdr_y + table_hdr_h + if tiny { 3 } else { 5 };
    let table_rows_h = panel_content_bottom.saturating_sub(table_rows_y);
    let visible_table_rows = (table_rows_h / table_row_step.max(1)).max(1) as usize;
    let max_visible_table_cols = (inner_w / min_col_w).clamp(1, 5) as usize;
    let visible_list_rows = (panel.h / list_row_step.max(1)).max(1) as usize;

    ReaderLayout {
        tiny,
        compact,
        margin_x,
        avail_w,
        hdr_y,
        hdr_px,
        hdr_lh,
        hdr_h,
        panel,
        pad_x,
        pad_y,
        scrollbar_w,
        inner_x,
        inner_w,
        doc_hdr_y,
        doc_hdr_h,
        meta_px,
        meta_lh,
        body_px,
        body_lh,
        body_y,
        body_h,
        body_line_step,
        visible_text_lines,
        table_hdr_y,
        table_hdr_h,
        table_rows_y,
        table_row_h,
        table_row_step,
        visible_table_rows,
        max_visible_table_cols,
        list_row_px,
        list_row_lh,
        list_row_h,
        list_row_step,
        list_icon_sz,
        list_badge_w,
        visible_list_rows,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

#[derive(Debug, Clone, Copy)]
struct BrowseScreenLayout {
    tiny: bool,
    margin_x: u32,
    avail_w: u32,
    radius: f32,
    panel_radius: f32,
    hdr_y: u32,
    hdr_h: u32,
    hdr_px: f32,
    hdr_lh: f32,
    tabs_y: u32,
    tabs_h: u32,
    tabs_gap: u32,
    tabs_pad_x: u32,
    tabs_px: f32,
    tabs_lh: f32,
    content_y: u32,
    content_bottom: u32,
    content_h: u32,
    section_gap: u32,
    inner_gap: u32,
    banner_h: u32,
    row_px: f32,
    row_lh: f32,
    meta_px: f32,
    meta_lh: f32,
    row_pad_x: u32,
    row_gap: u32,
    col_gap: u32,
    icon_sz: u32,
    icon_gap: u32,
    single_row_h: u32,
    compact_row_h: u32,
    two_line_pad_y: u32,
    two_line_inner_gap: u32,
    two_line_row_h: u32,
    panel_pad_x: u32,
    panel_pad_y: u32,
    cue_pad_x: u32,
    cue_pad_y: u32,
    cue_gap: u32,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TabStripPlan {
    /// All tabs fit untruncated; each entry is `(x_offset, width)` relative to `margin_x`.
    All(Vec<(u32, u32)>),
    /// Single focused tab pager with `[L1] [Focused (i/n)] [R1]`.
    Single {
        left_w: u32,
        center_x: u32,
        center_w: u32,
        right_x: u32,
        right_w: u32,
    },
}

fn fit_row_count(avail_h: u32, row_h: u32, row_gap: u32) -> usize {
    if avail_h < row_h || row_h == 0 {
        return 0;
    }
    ((avail_h.saturating_add(row_gap)) / row_h.saturating_add(row_gap).max(1)) as usize
}

fn compute_cue_window(
    total: usize,
    focused: usize,
    avail_h: u32,
    focused_h: u32,
    unfocused_h: u32,
    gap: u32,
) -> (usize, usize) {
    if total == 0 || avail_h == 0 {
        return (0, 0);
    }
    let clamped = focused.min(total - 1);
    let step = unfocused_h.saturating_add(gap).max(1);
    let extra = (avail_h.saturating_sub(focused_h) / step) as usize;
    let vis = (1 + extra).min(total);
    let before = (extra / 2).min(2);
    let start = clamped.saturating_sub(before).min(total.saturating_sub(vis));
    (start, (start + vis).min(total))
}

fn compute_tab_strip_plan(
    avail_w: u32,
    gap: u32,
    pad_x: u32,
    side_w: u32,
    label_widths: &[u32],
) -> TabStripPlan {
    let n = label_widths.len();
    if n == 0 {
        return TabStripPlan::All(Vec::new());
    }
    let total_gaps = gap.saturating_mul(n.saturating_sub(1) as u32);
    let min_widths: Vec<u32> = label_widths
        .iter()
        .map(|&w| w.saturating_add(pad_x.saturating_mul(2)))
        .collect();
    let max_min = min_widths.iter().copied().max().unwrap_or(0);

    if avail_w > total_gaps {
        let equal_w = (avail_w - total_gaps) / (n as u32);
        if equal_w >= max_min {
            let slots = (0..n)
                .map(|i| ((i as u32) * (equal_w + gap), equal_w))
                .collect();
            return TabStripPlan::All(slots);
        }
    }

    let sum_min: u32 = min_widths.iter().copied().sum();
    if sum_min.saturating_add(total_gaps) <= avail_w {
        let extra = avail_w - sum_min - total_gaps;
        let add_each = extra / (n as u32);
        let mut rem = extra % (n as u32);
        let mut slots = Vec::with_capacity(n);
        let mut x = 0u32;
        for &mw in &min_widths {
            let w_i = mw + add_each + if rem > 0 { rem -= 1; 1 } else { 0 };
            slots.push((x, w_i));
            x = x.saturating_add(w_i).saturating_add(gap);
        }
        return TabStripPlan::All(slots);
    }

    let side = side_w.min(avail_w / 4).max(24);
    let center_x = side.saturating_add(gap);
    let right_x = avail_w.saturating_sub(side);
    let center_w = right_x.saturating_sub(center_x.saturating_add(gap)).max(1);
    TabStripPlan::Single {
        left_w: side,
        center_x,
        center_w,
        right_x,
        right_w: side,
    }
}

fn compute_browse_screen_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    has_tabs: bool,
) -> BrowseScreenLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

    let compact_status = w < 520 || h < 360;
    let status_bottom = if compact_status { 30u32 } else { 56u32 };
    let tiny = w <= 360 || h <= 260;
    let short_compact = !tiny && (w < 640 || h < 520) && h <= 360;
    let compact = !tiny && !short_compact && (w < 640 || h < 520);
    let medium = !tiny && !short_compact && !compact && (w < 840 || h < 620);

    let margin_x = if tiny {
        if w < 280 { 8u32 } else { 10u32 }
    } else if short_compact {
        14u32
    } else if compact {
        16u32
    } else if medium {
        24u32
    } else {
        48u32
    };
    let avail_w = w
        .saturating_sub(margin_x.saturating_mul(2))
        .max(w.min(120))
        .max(1);

    let (hdr_px, tabs_px, row_px, meta_px, foot_px) = if tiny {
        (
            (hd.px * 0.30).clamp(12.5, 15.5),
            (mt.px * 0.48).clamp(10.0, 12.0),
            (rw.px * 0.42).clamp(11.5, 13.5),
            (mt.px * 0.46).clamp(9.8, 11.5),
            (mt.px * 0.44).clamp(9.5, 11.2),
        )
    } else if short_compact {
        (
            (hd.px * 0.40).clamp(15.0, 19.5),
            (mt.px * 0.56).clamp(11.2, 13.5),
            (rw.px * 0.52).clamp(13.5, 16.5),
            (mt.px * 0.56).clamp(11.2, 13.8),
            (mt.px * 0.52).clamp(10.5, 13.0),
        )
    } else if compact {
        (
            (hd.px * 0.52).clamp(18.0, 24.0),
            (mt.px * 0.64).clamp(12.0, 15.0),
            (rw.px * 0.62).clamp(15.0, 19.5),
            (mt.px * 0.62).clamp(12.5, 15.5),
            (mt.px * 0.58).clamp(11.5, 14.5),
        )
    } else if medium {
        (
            (hd.px * 0.66).clamp(22.0, 30.0),
            (mt.px * 0.74).clamp(13.5, 18.0),
            (rw.px * 0.72).clamp(17.0, 23.0),
            (mt.px * 0.72).clamp(13.5, 18.0),
            (mt.px * 0.68).clamp(13.0, 17.0),
        )
    } else {
        (
            (hd.px * 0.84).clamp(28.0, 38.0),
            (mt.px * 0.84).clamp(16.0, 21.0),
            (rw.px * 0.84).clamp(20.0, 26.5),
            (mt.px * 0.82).clamp(16.0, 21.0),
            (mt.px * 0.78).clamp(15.0, 19.0),
        )
    };

    let (
        tabs_gap,
        tabs_pad_x,
        tabs_pad_y,
        hdr_tabs_gap,
        row_pad_x,
        row_pad_y,
        compact_pad_y,
        two_line_pad_y,
        two_line_inner_gap,
        row_gap,
        col_gap,
        section_gap,
        inner_gap,
        banner_pad_y,
    ) = if tiny {
        (4u32, 5u32, 3u32, 2u32, 8u32, 4u32, 3u32, 3u32, 2u32, 3u32, 6u32, 4u32, 2u32, 2u32)
    } else if short_compact {
        (6, 6, 4, 3, 12, 6, 4, 4, 2, 4, 8, 5, 3, 3)
    } else if compact {
        (6, 7, 5, 5, 14, 8, 6, 6, 3, 6, 10, 8, 4, 4)
    } else if medium {
        (8, 8, 6, 6, 16, 9, 7, 7, 3, 6, 12, 10, 5, 5)
    } else {
        (10, 10, 7, 8, 18, 11, 9, 9, 4, 8, 14, 12, 6, 6)
    };

    let (
        icon_sz,
        icon_gap,
        panel_pad_x,
        panel_pad_y,
        cue_pad_x,
        cue_pad_y,
        cue_gap,
        foot_gap,
        foot_pad_bottom,
        radius,
        panel_radius,
    ) = if tiny {
        (16u32, 6u32, 8u32, 4u32, 6u32, 3u32, 2u32, 3u32, 2u32, RADIUS_SM, RADIUS_MD)
    } else if short_compact {
        (18, 8, 10, 6, 8, 4, 3, 4, 4, RADIUS_SM, RADIUS_MD)
    } else if compact {
        (20, 10, 12, 8, 10, 5, 4, 6, 6, RADIUS_MD, RADIUS_LG)
    } else if medium {
        (22, 12, 14, 10, 12, 6, 4, 8, 8, RADIUS_MD, RADIUS_LG)
    } else {
        (24, 14, 18, 14, 14, 7, 5, 12, 12, RADIUS_MD, RADIUS_LG)
    };

    let hdr_lh = (hdr_px * 1.22).ceil();
    let tabs_lh = (tabs_px * 1.22).ceil();
    let row_lh = (row_px * 1.24).ceil();
    let meta_lh = (meta_px * 1.24).ceil();
    let foot_lh = (foot_px * 1.20).ceil();

    let hdr_y = status_bottom;
    let hdr_h = hdr_lh as u32;
    let tabs_y = hdr_y + hdr_h + hdr_tabs_gap;
    let tabs_h = if has_tabs {
        (tabs_lh as u32) + tabs_pad_y.saturating_mul(2)
    } else {
        0
    };
    let content_y = if has_tabs {
        tabs_y + tabs_h + section_gap
    } else {
        hdr_y + hdr_h + section_gap
    };
    let foot_h = foot_lh as u32;
    let foot_y = h.saturating_sub(foot_h + foot_pad_bottom);
    let content_bottom = foot_y.saturating_sub(foot_gap);
    let content_h = content_bottom.saturating_sub(content_y);

    let banner_h = (meta_lh as u32) + banner_pad_y.saturating_mul(2);
    let single_row_h = (row_lh as u32) + row_pad_y.saturating_mul(2);
    let compact_row_h = (row_lh as u32) + compact_pad_y.saturating_mul(2);
    let two_line_row_h = two_line_pad_y
        .saturating_mul(2)
        .saturating_add(row_lh as u32)
        .saturating_add(two_line_inner_gap)
        .saturating_add(meta_lh as u32);

    BrowseScreenLayout {
        tiny,
        margin_x,
        avail_w,
        radius,
        panel_radius,
        hdr_y,
        hdr_h,
        hdr_px,
        hdr_lh,
        tabs_y,
        tabs_h,
        tabs_gap,
        tabs_pad_x,
        tabs_px,
        tabs_lh,
        content_y,
        content_bottom,
        content_h,
        section_gap,
        inner_gap,
        banner_h,
        row_px,
        row_lh,
        meta_px,
        meta_lh,
        row_pad_x,
        row_gap,
        col_gap,
        icon_sz,
        icon_gap,
        single_row_h,
        compact_row_h,
        two_line_pad_y,
        two_line_inner_gap,
        two_line_row_h,
        panel_pad_x,
        panel_pad_y,
        cue_pad_x,
        cue_pad_y,
        cue_gap,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tab_strip_on_fb(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    lay: &BrowseScreenLayout,
    labels: &[&str],
    active_idx: usize,
    solid_active: bool,
    pal: &ThemePalette,
) -> TabStripPlan {
    let label_widths: Vec<u32> = labels
        .iter()
        .map(|lbl| tt.measure_text_width(lay.tabs_px, 600, lbl).ceil() as u32 + 2)
        .collect();
    let side_w = tt
        .measure_text_width(lay.tabs_px, 600, "L1")
        .max(tt.measure_text_width(lay.tabs_px, 600, "R1"))
        .ceil() as u32
        + lay.tabs_pad_x.saturating_mul(2)
        + 2;
    let plan = compute_tab_strip_plan(
        lay.avail_w,
        lay.tabs_gap,
        lay.tabs_pad_x,
        side_w,
        &label_widths,
    );
    let lbl_y = (lay.tabs_y + lay.tabs_h.saturating_sub(lay.tabs_lh.round() as u32) / 2) as i32;
    match &plan {
        TabStripPlan::All(slots) => {
            for (i, &(dx, tw)) in slots.iter().enumerate() {
                let active = i == active_idx;
                let rect = DirtyRect {
                    x: lay.margin_x + dx,
                    y: lay.tabs_y,
                    w: tw,
                    h: lay.tabs_h,
                };
                if solid_active {
                    fb.fill_rounded_rect(
                        rect,
                        lay.radius,
                        if active { pal.focus_ring } else { pal.bg_surface },
                    );
                } else {
                    draw_focus_box_on_fb(fb, rect, lay.radius, active, pal.bg_surface, pal);
                }
                let col = if solid_active {
                    if active { pal.bg_canvas } else { pal.text_primary }
                } else if active {
                    pal.focus_ring
                } else {
                    pal.text_secondary
                };
                let weight = if solid_active || active { 600 } else { 400 };
                let text_x = rect.x + lay.tabs_pad_x;
                let text_w = rect.w.saturating_sub(lay.tabs_pad_x.saturating_mul(2)).max(1);
                let _ = tt.draw_text_single_line(
                    fb,
                    text_x as i32,
                    lbl_y,
                    text_w as f32,
                    lay.tabs_px,
                    lay.tabs_lh,
                    weight,
                    TextAlign::Center,
                    labels[i],
                    col,
                    rect.y as i32,
                    (rect.y + rect.h) as i32,
                );
            }
        }
        TabStripPlan::Single {
            left_w,
            center_x,
            center_w,
            right_x,
            right_w,
        } => {
            let left_r = DirtyRect {
                x: lay.margin_x,
                y: lay.tabs_y,
                w: *left_w,
                h: lay.tabs_h,
            };
            fb.fill_rounded_rect(left_r, lay.radius, pal.bg_surface);
            let _ = tt.draw_text_single_line(
                fb,
                left_r.x as i32,
                lbl_y,
                left_r.w as f32,
                lay.tabs_px,
                lay.tabs_lh,
                600,
                TextAlign::Center,
                "L1",
                pal.text_secondary,
                left_r.y as i32,
                (left_r.y + left_r.h) as i32,
            );

            let right_r = DirtyRect {
                x: lay.margin_x + *right_x,
                y: lay.tabs_y,
                w: *right_w,
                h: lay.tabs_h,
            };
            fb.fill_rounded_rect(right_r, lay.radius, pal.bg_surface);
            let _ = tt.draw_text_single_line(
                fb,
                right_r.x as i32,
                lbl_y,
                right_r.w as f32,
                lay.tabs_px,
                lay.tabs_lh,
                600,
                TextAlign::Center,
                "R1",
                pal.text_secondary,
                right_r.y as i32,
                (right_r.y + right_r.h) as i32,
            );

            let center_r = DirtyRect {
                x: lay.margin_x + *center_x,
                y: lay.tabs_y,
                w: *center_w,
                h: lay.tabs_h,
            };
            if solid_active {
                fb.fill_rounded_rect(center_r, lay.radius, pal.focus_ring);
            } else {
                draw_focus_box_on_fb(fb, center_r, lay.radius, true, pal.bg_surface, pal);
            }
            let active_lbl = labels.get(active_idx).copied().unwrap_or("");
            let with_idx = format!("{} ({}/{})", active_lbl, active_idx + 1, labels.len());
            let inner_w = center_r
                .w
                .saturating_sub(lay.tabs_pad_x.saturating_mul(2))
                .max(1) as f32;
            let title_text = if tt.measure_text_width(lay.tabs_px, 600, &with_idx) <= inner_w {
                with_idx.as_str()
            } else {
                active_lbl
            };
            let col = if solid_active { pal.bg_canvas } else { pal.focus_ring };
            let _ = tt.draw_text_single_line(
                fb,
                (center_r.x + lay.tabs_pad_x) as i32,
                lbl_y,
                inner_w,
                lay.tabs_px,
                lay.tabs_lh,
                600,
                TextAlign::Center,
                title_text,
                col,
                center_r.y as i32,
                (center_r.y + center_r.h) as i32,
            );
        }
    }
    plan
}

fn fit_concise_footer_text<'a>(
    tt: &mut TrueTypeRenderer,
    max_w: f32,
    px: f32,
    candidates: &[&'a str],
) -> &'a str {
    for &cand in candidates {
        if tt.measure_text_width(px, 400, cand) <= max_w {
            return cand;
        }
    }
    candidates.last().copied().unwrap_or("")
}

fn draw_footer_on_fb(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    lay: &BrowseScreenLayout,
    candidates: &[&str],
    pal: &ThemePalette,
) {
    let text = fit_concise_footer_text(tt, lay.avail_w as f32, lay.foot_px, candidates);
    let _ = tt.draw_text_single_line(
        fb,
        lay.margin_x as i32,
        lay.foot_y as i32,
        lay.avail_w as f32,
        lay.foot_px,
        lay.foot_lh,
        400,
        TextAlign::Center,
        text,
        pal.text_secondary,
        lay.foot_y as i32,
        (lay.foot_y + lay.foot_h).min(fb.height()) as i32,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_single_line_row_on_fb(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    icons: &mut IconCache,
    lay: &BrowseScreenLayout,
    y: u32,
    row_h: u32,
    focused: bool,
    fill: [u8; 4],
    icon: Option<&str>,
    title: &str,
    title_col: [u8; 4],
    title_weight: u16,
    right_meta: Option<(&str, [u8; 4], u32)>,
    middle_ellipsis: bool,
    pal: &ThemePalette,
) {
    let rect = DirtyRect {
        x: lay.margin_x,
        y,
        w: lay.avail_w,
        h: row_h,
    };
    draw_focus_box_on_fb(fb, rect, lay.radius, focused, fill, pal);
    let mut left_x = rect.x + lay.row_pad_x;
    if let Some(ic) = icon {
        let ic_y = y + row_h.saturating_sub(lay.icon_sz) / 2;
        fb.draw_icon(
            icons,
            ic,
            left_x as i32,
            ic_y as i32,
            lay.icon_sz,
            Some(if focused { pal.focus_ring } else { pal.text_secondary }),
        );
        left_x = left_x.saturating_add(lay.icon_sz).saturating_add(lay.icon_gap);
    }
    let right_edge = rect.x + rect.w.saturating_sub(lay.row_pad_x);
    let mut title_right = right_edge;
    if let Some((meta, meta_col, max_pct)) = right_meta {
        let measured = tt.measure_text_width(lay.meta_px, 400, meta).ceil() as u32 + 2;
        let max_meta_w = (rect.w.saturating_mul(max_pct) / 100).max(40);
        let avail_for_meta = right_edge.saturating_sub(left_x + lay.col_gap + 32);
        let meta_w = measured.min(max_meta_w).min(avail_for_meta);
        if meta_w >= 16 {
            let meta_x = right_edge.saturating_sub(meta_w);
            let meta_y = (y + row_h.saturating_sub(lay.meta_lh.round() as u32) / 2) as i32;
            let _ = tt.draw_text_single_line(
                fb,
                meta_x as i32,
                meta_y,
                meta_w as f32,
                lay.meta_px,
                lay.meta_lh,
                400,
                TextAlign::Right,
                meta,
                meta_col,
                y as i32,
                (y + row_h) as i32,
            );
            title_right = meta_x.saturating_sub(lay.col_gap);
        }
    }
    let title_w = title_right.saturating_sub(left_x).max(16);
    let title_y = (y + row_h.saturating_sub(lay.row_lh.round() as u32) / 2) as i32;
    let display_title: std::borrow::Cow<'_, str> = if middle_ellipsis {
        std::borrow::Cow::Owned(format_framed_middle_ellipsis(
            "",
            title,
            "",
            title_w as f32,
            &mut |s| tt.measure_text_width(lay.row_px, title_weight, s),
        ))
    } else {
        std::borrow::Cow::Borrowed(title)
    };
    let _ = tt.draw_text_single_line(
        fb,
        left_x as i32,
        title_y,
        title_w as f32,
        lay.row_px,
        lay.row_lh,
        title_weight,
        TextAlign::Left,
        &display_title,
        title_col,
        y as i32,
        (y + row_h) as i32,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_two_line_row_on_fb(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    icons: &mut IconCache,
    lay: &BrowseScreenLayout,
    y: u32,
    row_h: u32,
    focused: bool,
    icon: Option<(&str, [u8; 4])>,
    title: &str,
    title_weight: u16,
    sub_left: &str,
    sub_right: Option<&str>,
    pal: &ThemePalette,
) {
    let rect = DirtyRect {
        x: lay.margin_x,
        y,
        w: lay.avail_w,
        h: row_h,
    };
    draw_focus_box_on_fb(fb, rect, lay.radius, focused, pal.bg_surface, pal);
    let mut left_x = rect.x + lay.row_pad_x;
    if let Some((ic, tint)) = icon {
        let ic_y = y + row_h.saturating_sub(lay.icon_sz) / 2;
        fb.draw_icon(icons, ic, left_x as i32, ic_y as i32, lay.icon_sz, Some(tint));
        left_x = left_x.saturating_add(lay.icon_sz).saturating_add(lay.icon_gap);
    }
    let right_edge = rect.x + rect.w.saturating_sub(lay.row_pad_x);
    let text_w = right_edge.saturating_sub(left_x).max(16);
    let title_y = y + lay.two_line_pad_y;
    let title_h = lay.row_lh.ceil() as u32;
    let sub_y = title_y + title_h + lay.two_line_inner_gap;
    let title_clip_b = (title_y + title_h).min(sub_y).min(y + row_h);
    let _ = tt.draw_text_single_line(
        fb,
        left_x as i32,
        title_y as i32,
        text_w as f32,
        lay.row_px,
        lay.row_lh,
        title_weight,
        TextAlign::Left,
        title,
        pal.text_primary,
        y as i32,
        title_clip_b as i32,
    );
    if sub_y < y + row_h {
        let sub_clip_b = (y + row_h) as i32;
        if let Some(sr) = sub_right {
            let sr_w = (tt.measure_text_width(lay.meta_px, 400, sr).ceil() as u32 + 2)
                .min(text_w / 3);
            let sr_x = right_edge.saturating_sub(sr_w);
            let _ = tt.draw_text_single_line(
                fb,
                sr_x as i32,
                sub_y as i32,
                sr_w as f32,
                lay.meta_px,
                lay.meta_lh,
                400,
                TextAlign::Right,
                sr,
                pal.text_secondary,
                sub_y as i32,
                sub_clip_b,
            );
            let sl_w = sr_x.saturating_sub(left_x + lay.col_gap).max(16);
            let _ = tt.draw_text_single_line(
                fb,
                left_x as i32,
                sub_y as i32,
                sl_w as f32,
                lay.meta_px,
                lay.meta_lh,
                400,
                TextAlign::Left,
                sub_left,
                pal.text_secondary,
                sub_y as i32,
                sub_clip_b,
            );
        } else {
            let _ = tt.draw_text_single_line(
                fb,
                left_x as i32,
                sub_y as i32,
                text_w as f32,
                lay.meta_px,
                lay.meta_lh,
                400,
                TextAlign::Left,
                sub_left,
                pal.text_secondary,
                sub_y as i32,
                sub_clip_b,
            );
        }
    }
}

fn format_transcript_cue_line(cue: &crate::transcript::TranscriptCue) -> String {
    let secs = cue.start_ms / 1000;
    match &cue.speaker {
        Some(sp) if !sp.trim().is_empty() => {
            format!("{:02}:{:02}  {}: {}", secs / 60, secs % 60, sp.trim(), cue.text)
        }
        _ => format!("{:02}:{:02}  {}", secs / 60, secs % 60, cue.text),
    }
}

fn compact_inbox_route_label(route: crate::inbox::InboxRoute) -> &'static str {
    match route {
        crate::inbox::InboxRoute::Slides => "Slides",
        crate::inbox::InboxRoute::AnkiImport => "Anki (.apkg)",
        crate::inbox::InboxRoute::Media => "Media",
        crate::inbox::InboxRoute::Notebooks => "Notebooks",
        crate::inbox::InboxRoute::Reader => "Reader",
        crate::inbox::InboxRoute::YouTubeCookies => "Cookies",
        crate::inbox::InboxRoute::InboxOnly => "Inbox",
    }
}

#[derive(Debug, Clone, Copy)]
struct YouTubeAccountLayout {
    margin_x: u32,
    avail_w: u32,
    hdr_y: u32,
    hdr_px: f32,
    hdr_lh: f32,
    tabs_y: u32,
    tabs_h: u32,
    tabs_gap: u32,
    tabs_px: f32,
    tabs_lh: f32,
    status_y: u32,
    status_h: u32,
    source_y: u32,
    source_h: u32,
    meta_px: f32,
    meta_lh: f32,
    rows_y: u32,
    row_h: u32,
    row_step: u32,
    row_px: f32,
    row_lh: f32,
    guide_y: u32,
    guide_h: u32,
    guide_px: f32,
    guide_lh: f32,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

fn compute_youtube_account_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    row_count: usize,
) -> YouTubeAccountLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let tiny = w <= 360 || h <= 260;
    let short_compact = !tiny && (w < 640 || h < 520) && h <= 360;
    let compact = w < 640 || h < 520;

    let margin_x = if tiny { 10u32 } else if compact { 16u32 } else { 48u32 };
    let avail_w = w.saturating_sub(margin_x.saturating_mul(2)).max(w.min(120)).max(1);

    let (hdr_y, hdr_px, tabs_h, tabs_gap, tabs_px, meta_px, row_px, row_h, row_gap, guide_px, foot_px) =
        if tiny {
            (
                30u32,
                (hd.px * 0.48).clamp(13.0, 14.5),
                20u32,
                4u32,
                (mt.px * 0.58).clamp(10.0, 11.0),
                (mt.px * 0.60).clamp(10.5, 11.5),
                (rw.px * 0.55).clamp(11.5, 13.0),
                24u32,
                2u32,
                (mt.px * 0.58).clamp(10.0, 11.0),
                (mt.px * 0.58).clamp(10.0, 11.0),
            )
        } else if short_compact {
            (
                30u32,
                (hd.px * 0.52).clamp(15.0, 18.0),
                24u32,
                6u32,
                (mt.px * 0.66).clamp(11.0, 13.0),
                (mt.px * 0.68).clamp(11.5, 13.5),
                (rw.px * 0.65).clamp(13.0, 16.0),
                30u32,
                3u32,
                (mt.px * 0.66).clamp(11.0, 13.5),
                (mt.px * 0.66).clamp(11.0, 13.0),
            )
        } else if compact {
            (
                32u32,
                (hd.px * 0.60).clamp(16.0, 21.0),
                28u32,
                6u32,
                (mt.px * 0.72).clamp(11.5, 14.0),
                (mt.px * 0.74).clamp(12.0, 15.0),
                (rw.px * 0.70).clamp(13.5, 17.5),
                42u32,
                4u32,
                (mt.px * 0.72).clamp(11.5, 14.5),
                (mt.px * 0.70).clamp(11.5, 14.0),
            )
        } else {
            (
                52u32,
                (hd.px * 0.88).clamp(24.0, 34.0),
                42u32,
                10u32,
                mt.px.clamp(15.0, 20.0),
                mt.px.clamp(15.0, 21.0),
                (rw.px * 0.88).clamp(18.0, 25.0),
                54u32,
                8u32,
                (mt.px * 0.90).clamp(14.5, 20.0),
                (mt.px * 0.86).clamp(14.0, 19.0),
            )
        };

    let hdr_lh = (hdr_px * 1.20).ceil();
    let tabs_lh = (tabs_px * 1.22).ceil();
    let meta_lh = (meta_px * 1.22).ceil();
    let row_lh = (row_px * 1.20).ceil();
    let guide_lh = (guide_px * 1.24).ceil();
    let foot_lh = (foot_px * 1.20).ceil();

    let tabs_y = if tiny {
        hdr_y + (hdr_lh as u32) + 1
    } else if short_compact {
        hdr_y + (hdr_lh as u32) + 2
    } else if compact {
        hdr_y + (hdr_lh as u32) + 4
    } else {
        120u32
    };
    let status_h = meta_lh as u32;
    let source_h = meta_lh as u32;
    let status_y = tabs_y + tabs_h + if tiny { 3 } else if short_compact { 4 } else if compact { 6 } else { 14 };
    let source_y = status_y + status_h + if tiny { 1 } else if short_compact { 2 } else if compact { 3 } else { 6 };
    let rows_y = source_y + source_h + if tiny { 3 } else if short_compact { 4 } else if compact { 6 } else { 14 };
    let row_step = row_h + row_gap;
    let rows_bottom = rows_y + (row_count as u32).saturating_mul(row_step);
    let foot_h = foot_lh as u32;
    let foot_y = h.saturating_sub(foot_h + if tiny { 2 } else if short_compact { 4 } else if compact { 6 } else { 16 });
    let guide_y = rows_bottom + if tiny { 3 } else if short_compact { 4 } else if compact { 6 } else { 14 };
    let guide_h = foot_y.saturating_sub(guide_y + if tiny { 2 } else if short_compact { 4 } else { 8 });

    YouTubeAccountLayout {
        margin_x,
        avail_w,
        hdr_y,
        hdr_px,
        hdr_lh,
        tabs_y,
        tabs_h,
        tabs_gap,
        tabs_px,
        tabs_lh,
        status_y,
        status_h,
        source_y,
        source_h,
        meta_px,
        meta_lh,
        rows_y,
        row_h,
        row_step,
        row_px,
        row_lh,
        guide_y,
        guide_h,
        guide_px,
        guide_lh,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

#[derive(Debug, Clone, Copy)]
struct AccountConfirmLayout {
    panel: DirtyRect,
    pad: u32,
    inner_w: u32,
    title_y: u32,
    title_h: u32,
    title_px: f32,
    title_lh: f32,
    source_y: u32,
    source_h: u32,
    body_px: f32,
    body_lh: f32,
    conseq_y: u32,
    conseq_h: u32,
    row0_rect: DirtyRect,
    row1_rect: DirtyRect,
    row_px: f32,
    row_lh: f32,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

fn compute_account_confirm_layout(w: u32, h: u32, text_scale: TextScale) -> AccountConfirmLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let tiny = w <= 360 || h <= 260;
    let compact = w < 640 || h < 520;

    let outer_x = if tiny { 8u32 } else if compact { 16u32 } else { 48u32 };
    let outer_y = if tiny { 6u32 } else if compact { 14u32 } else { 32u32 };
    let max_pw = if compact { 580u32 } else { 680u32 };
    let max_ph = if tiny { 228u32 } else if compact { 320u32 } else { 392u32 };

    let pw = w.saturating_sub(outer_x.saturating_mul(2)).min(max_pw).max(w.min(200));
    let ph = h.saturating_sub(outer_y.saturating_mul(2)).min(max_ph).max(h.min(180));
    let px = w.saturating_sub(pw) / 2;
    let py = h.saturating_sub(ph) / 2;
    let pad = if tiny { 10u32 } else if compact { 16u32 } else { 28u32 };
    let inner_w = pw.saturating_sub(pad.saturating_mul(2)).max(120);

    let (title_px, body_px, row_px, foot_px) = if tiny {
        (
            (hd.px * 0.50).clamp(14.0, 16.0),
            (mt.px * 0.65).clamp(11.0, 12.5),
            (rw.px * 0.60).clamp(12.0, 14.0),
            (mt.px * 0.62).clamp(10.5, 12.0),
        )
    } else if compact {
        (
            (hd.px * 0.62).clamp(17.0, 22.0),
            (mt.px * 0.78).clamp(13.0, 16.0),
            (rw.px * 0.72).clamp(14.0, 18.0),
            (mt.px * 0.74).clamp(12.0, 15.0),
        )
    } else {
        (
            (hd.px * 0.78).clamp(22.0, 28.0),
            (mt.px * 0.90).clamp(15.0, 20.0),
            (rw.px * 0.86).clamp(18.0, 24.0),
            (mt.px * 0.84).clamp(14.0, 18.0),
        )
    };
    let title_lh = (title_px * 1.22).ceil();
    let body_lh = (body_px * 1.25).ceil();
    let row_lh = (row_px * 1.22).ceil();
    let foot_lh = (foot_px * 1.22).ceil();

    let top_pad = if tiny { 8u32 } else if compact { 14u32 } else { 22u32 };
    let gap = if tiny { 4u32 } else if compact { 8u32 } else { 10u32 };
    let title_h = (title_lh as u32).max(if tiny { 18 } else { 24 });
    let source_h = (body_lh as u32).max(if tiny { 15 } else { 20 });
    let foot_h = (foot_lh as u32).max(if tiny { 14 } else { 20 });
    let row_h = if tiny {
        30u32
    } else if compact {
        40u32
    } else {
        54u32
    };

    let title_y = py + top_pad;
    let source_y = title_y + title_h + gap;
    let conseq_y = source_y + source_h + (gap / 2).max(2);
    let foot_y = py + ph.saturating_sub(foot_h + top_pad);
    let rows_total = row_h.saturating_mul(2) + gap;
    let row0_y = foot_y.saturating_sub(rows_total + gap);
    let row1_y = row0_y + row_h + gap;
    let conseq_h = row0_y.saturating_sub(conseq_y + gap);

    let row_x = px + pad;
    AccountConfirmLayout {
        panel: DirtyRect { x: px, y: py, w: pw, h: ph },
        pad,
        inner_w,
        title_y,
        title_h,
        title_px,
        title_lh,
        source_y,
        source_h,
        body_px,
        body_lh,
        conseq_y,
        conseq_h,
        row0_rect: DirtyRect { x: row_x, y: row0_y, w: inner_w, h: row_h },
        row1_rect: DirtyRect { x: row_x, y: row1_y, w: inner_w, h: row_h },
        row_px,
        row_lh,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

#[derive(Debug, Clone, Copy)]
struct DestructiveConfirmLayout {
    panel: DirtyRect,
    radius: f32,
    row_radius: f32,
    pad: u32,
    inner_w: u32,
    title_y: u32,
    title_h: u32,
    title_px: f32,
    title_lh: f32,
    target_y: u32,
    target_h: u32,
    target_px: f32,
    target_lh: f32,
    conseq_y: u32,
    conseq_h: u32,
    body_px: f32,
    body_lh: f32,
    row0_rect: DirtyRect,
    row1_rect: DirtyRect,
    row_px: f32,
    row_lh: f32,
    row_pad_x: u32,
    icon_sz: u32,
    icon_gap: u32,
    foot_y: u32,
    foot_h: u32,
    foot_px: f32,
    foot_lh: f32,
}

impl DestructiveConfirmLayout {
    fn row_text_width(&self, has_icon: bool) -> f32 {
        let extra = if has_icon {
            self.icon_sz.saturating_add(self.icon_gap)
        } else {
            0
        };
        self.row0_rect
            .w
            .saturating_sub(self.row_pad_x.saturating_mul(2).saturating_add(extra))
            .max(16) as f32
    }
}

#[derive(Debug, Clone)]
struct DestructiveConfirmSpec {
    title: String,
    target_prefix: String,
    target_value: String,
    consequence: String,
    cancel_label: String,
    confirm_prefix: String,
    confirm_value: Option<String>,
    confirm_suffix: String,
    cancel_icon: Option<&'static str>,
    confirm_icon: Option<&'static str>,
    destructive_error: bool,
}

#[derive(Debug, Clone)]
struct DestructiveConfirmView {
    title: String,
    target_line: String,
    consequence_lines: Vec<String>,
    cancel_label: String,
    confirm_label: String,
    cancel_icon: Option<&'static str>,
    confirm_icon: Option<&'static str>,
    footer: String,
    destructive_error: bool,
}

/// Fits `prefix + value + suffix` into `max_w` by middle-ellipsizing `value` so both
/// recognizable head and tail remain visible (e.g., deck leaf, filename extension, SSID suffix).
fn format_framed_middle_ellipsis(
    prefix: &str,
    value: &str,
    suffix: &str,
    max_w: f32,
    measure: &mut impl FnMut(&str) -> f32,
) -> String {
    let clean: String = value
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let full = format!("{prefix}{clean}{suffix}");
    if max_w <= 8.0 {
        return String::new();
    }
    if measure(&full) <= max_w {
        return full;
    }

    let chars: Vec<char> = clean.chars().collect();
    let n = chars.len();
    let build = |k: usize| -> String {
        let k = k.min(n);
        if k == 0 {
            return format!("{prefix}…{suffix}");
        }
        let head_len = if k == 1 { 1 } else { k / 2 };
        let tail_len = k - head_len;
        let mut out = String::with_capacity(prefix.len() + suffix.len() + clean.len().min(k * 4) + 4);
        out.push_str(prefix);
        for &c in &chars[..head_len] {
            out.push(c);
        }
        out.push('…');
        for &c in &chars[n - tail_len..] {
            out.push(c);
        }
        out.push_str(suffix);
        out
    };

    if measure(&build(0)) > max_w {
        let all_chars: Vec<char> = full.chars().collect();
        let an = all_chars.len();
        if an == 0 {
            return String::new();
        }
        let build_all = |k: usize| -> String {
            let k = k.min(an);
            let hl = if k == 1 { 1 } else { k / 2 };
            let tl = k - hl;
            let mut cand = String::new();
            for &c in &all_chars[..hl] {
                cand.push(c);
            }
            cand.push('…');
            for &c in &all_chars[an - tl..] {
                cand.push(c);
            }
            cand
        };
        let mut lo = 0usize;
        let mut hi = an.saturating_sub(1);
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            if measure(&build_all(mid)) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut k = lo;
        loop {
            let cand = build_all(k);
            if k == 0 || measure(&cand) <= max_w {
                return cand;
            }
            k -= 1;
        }
    }

    let mut lo = 0usize;
    let mut hi = n.saturating_sub(1);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        if measure(&build(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut k = lo;
    loop {
        let cand = build(k);
        if k == 0 || measure(&cand) <= max_w {
            return cand;
        }
        k -= 1;
    }
}

fn compute_destructive_confirm_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
) -> DestructiveConfirmLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let narrow = w <= 280;
    let tiny = w <= 360 || h <= 260;
    let compact = w < 640 || h < 520;

    let outer_x = if narrow {
        6u32
    } else if tiny {
        8u32
    } else if compact {
        16u32
    } else {
        48u32
    };
    let outer_y = if tiny {
        6u32
    } else if compact {
        14u32
    } else {
        32u32
    };
    let max_pw = if compact { 580u32 } else { 700u32 };
    let max_ph = if h <= 260 {
        228u32
    } else if tiny {
        296u32
    } else if compact {
        340u32
    } else {
        416u32
    };

    let pw = w.saturating_sub(outer_x.saturating_mul(2)).min(max_pw).max(w.min(200));
    let ph = h.saturating_sub(outer_y.saturating_mul(2)).min(max_ph).max(h.min(180));
    let px = w.saturating_sub(pw) / 2;
    let py = h.saturating_sub(ph) / 2;
    let pad = if narrow {
        8u32
    } else if tiny {
        10u32
    } else if compact {
        16u32
    } else {
        28u32
    };
    let inner_w = pw.saturating_sub(pad.saturating_mul(2)).max(120);

    let (title_px, target_px, body_px, row_px, foot_px) = if narrow {
        (
            (hd.px * 0.30).clamp(12.5, 14.5),
            (mt.px * 0.50).clamp(11.0, 12.5),
            (mt.px * 0.48).clamp(10.5, 12.0),
            (rw.px * 0.38).clamp(10.5, 12.0),
            (mt.px * 0.46).clamp(10.0, 11.5),
        )
    } else if tiny {
        (
            (hd.px * 0.34).clamp(13.5, 16.5),
            (mt.px * 0.50).clamp(11.0, 12.5),
            (mt.px * 0.50).clamp(11.0, 12.5),
            (rw.px * 0.44).clamp(12.0, 14.0),
            (mt.px * 0.48).clamp(10.5, 12.0),
        )
    } else if compact {
        (
            (hd.px * 0.44).clamp(17.0, 21.5),
            (mt.px * 0.64).clamp(13.0, 16.0),
            (mt.px * 0.64).clamp(13.0, 16.0),
            (rw.px * 0.56).clamp(14.5, 18.0),
            (mt.px * 0.60).clamp(12.0, 15.0),
        )
    } else {
        (
            (hd.px * 0.56).clamp(22.0, 28.0),
            (mt.px * 0.78).clamp(15.5, 20.0),
            (mt.px * 0.78).clamp(15.5, 20.0),
            (rw.px * 0.70).clamp(18.0, 23.0),
            (mt.px * 0.70).clamp(14.0, 18.0),
        )
    };

    let title_lh = (title_px * 1.22).ceil();
    let target_lh = (target_px * 1.25).ceil();
    let body_lh = (body_px * 1.25).ceil();
    let row_lh = (row_px * 1.22).ceil();
    let foot_lh = (foot_px * 1.22).ceil();

    let top_pad = if tiny {
        7u32
    } else if compact {
        12u32
    } else {
        22u32
    };
    let gap = if tiny {
        4u32
    } else if compact {
        6u32
    } else {
        10u32
    };
    let title_h = (title_lh as u32).max(if tiny { 18 } else { 24 });
    let target_h = (target_lh as u32).max(if tiny { 15 } else { 20 });
    let foot_h = (foot_lh as u32).max(if tiny { 14 } else { 19 });
    let row_h = if narrow {
        28u32
    } else if tiny {
        30u32
    } else if compact {
        38u32
    } else {
        54u32
    };
    let row_pad_x = if narrow {
        6u32
    } else if tiny {
        10u32
    } else if compact {
        14u32
    } else {
        18u32
    };
    let icon_sz = if narrow {
        14u32
    } else if tiny {
        16u32
    } else if compact {
        20u32
    } else {
        24u32
    };
    let icon_gap = if narrow {
        5u32
    } else if tiny {
        8u32
    } else if compact {
        10u32
    } else {
        14u32
    };

    let title_y = py + top_pad;
    let target_y = title_y + title_h + if tiny { 3 } else { gap };
    let conseq_y = target_y + target_h + if tiny { 3 } else { (gap / 2).max(3) };
    let foot_y = py + ph.saturating_sub(foot_h + top_pad);
    let rows_total = row_h.saturating_mul(2) + gap;
    let row0_y = foot_y.saturating_sub(rows_total + gap + 1);
    let row1_y = row0_y + row_h + gap;
    let conseq_h = row0_y.saturating_sub(conseq_y + gap);

    let row_x = px + pad;
    DestructiveConfirmLayout {
        panel: DirtyRect { x: px, y: py, w: pw, h: ph },
        radius: if tiny { RADIUS_MD } else { RADIUS_LG },
        row_radius: if tiny { RADIUS_SM } else { RADIUS_MD },
        pad,
        inner_w,
        title_y,
        title_h,
        title_px,
        title_lh,
        target_y,
        target_h,
        target_px,
        target_lh,
        conseq_y,
        conseq_h,
        body_px,
        body_lh,
        row0_rect: DirtyRect { x: row_x, y: row0_y, w: inner_w, h: row_h },
        row1_rect: DirtyRect { x: row_x, y: row1_y, w: inner_w, h: row_h },
        row_px,
        row_lh,
        row_pad_x,
        icon_sz,
        icon_gap,
        foot_y,
        foot_h,
        foot_px,
        foot_lh,
    }
}

fn build_destructive_confirm_view(
    spec: &DestructiveConfirmSpec,
    lay: &DestructiveConfirmLayout,
    mut measure: impl FnMut(f32, u16, &str) -> f32,
) -> DestructiveConfirmView {
    let target_max_w = (lay.inner_w as f32 - 1.0).max(16.0);
    let target_line = format_framed_middle_ellipsis(
        &spec.target_prefix,
        &spec.target_value,
        "",
        target_max_w,
        &mut |s| measure(lay.target_px, 600, s),
    );

    let max_conseq_lines = (lay.conseq_h / (lay.body_lh.ceil() as u32).max(1)).max(1) as usize;
    let conseq_max_w = (lay.inner_w as f32 - 2.0).max(16.0);
    let consequence_lines = wrap_toast_lines(
        &spec.consequence,
        conseq_max_w,
        max_conseq_lines,
        |s| measure(lay.body_px, 400, s),
    );

    let confirm_row_w = (lay.row_text_width(spec.confirm_icon.is_some()) - 1.0).max(16.0);
    let confirm_label = if let Some(val) = &spec.confirm_value {
        format_framed_middle_ellipsis(
            &spec.confirm_prefix,
            val,
            &spec.confirm_suffix,
            confirm_row_w,
            &mut |s| measure(lay.row_px, 500, s),
        )
    } else {
        spec.confirm_prefix.clone()
    };

    let full_footer = "A Confirm · B Back (cancel)";
    let short_footer = "A Confirm · B Back";
    let footer = if measure(lay.foot_px, 400, full_footer) <= lay.inner_w as f32 {
        full_footer.to_string()
    } else {
        short_footer.to_string()
    };

    DestructiveConfirmView {
        title: spec.title.clone(),
        target_line,
        consequence_lines,
        cancel_label: spec.cancel_label.clone(),
        confirm_label,
        cancel_icon: spec.cancel_icon,
        confirm_icon: spec.confirm_icon,
        footer,
        destructive_error: spec.destructive_error,
    }
}

fn fit_single_line_px(
    tt: &mut TrueTypeRenderer,
    max_w: f32,
    base_px: f32,
    min_px: f32,
    weight: u16,
    text: &str,
) -> f32 {
    if text.is_empty() || max_w <= 12.0 {
        return base_px.max(min_px);
    }
    let lo = min_px.min(base_px);
    let mut px = base_px;
    while px > lo && tt.measure_text_width(px, weight, text) > max_w {
        px = (px - 0.5).max(lo);
    }
    px
}

#[allow(clippy::too_many_arguments)]
fn draw_review_cap(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    rect: DirtyRect,
    circular: bool,
    font_px: f32,
    label: &str,
    border: [u8; 4],
    fg: [u8; 4],
) {
    if circular {
        let r = (rect.w.min(rect.h) as f32) * 0.5;
        fb.stroke_circle(rect.x as f32 + r, rect.y as f32 + r, r, 1.25, border);
    } else {
        let rad = 6.0f32.min((rect.h as f32) * 0.35);
        fb.stroke_rounded_rect_inset(rect, rad, 1.2, border);
    }
    let lh = (font_px * 1.15).ceil();
    let ty = rect.y as i32 + ((rect.h as f32 - lh) * 0.5).round() as i32;
    let _ = tt.draw_text_single_line(
        fb,
        rect.x as i32,
        ty,
        rect.w as f32,
        font_px,
        lh,
        600,
        TextAlign::Center,
        label,
        fg,
        rect.y as i32,
        rect.y.saturating_add(rect.h).min(fb.height()) as i32,
    );
}

#[derive(Debug, Clone, Copy)]
struct EmptyReviewLayout {
    content_x: u32,
    content_w: u32,
    icon_x: u32,
    icon_y: u32,
    icon_sz: u32,
    title_y: u32,
    title_h: u32,
    title_px: f32,
    col_x: [u32; 3],
    col_w: u32,
    val_y: u32,
    val_h: u32,
    val_px: f32,
    cap_y: u32,
    cap_h: u32,
    cap_px: f32,
    btn_rect: DirtyRect,
    btn_px: f32,
}

fn compute_empty_review_layout(w: u32, h: u32, text_scale: TextScale) -> EmptyReviewLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let lb = TypeMetrics::for_role(TypeRole::Label, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let tiny = w <= 360 || h <= 260;
    let compact = !tiny && (w < 640 || h < 520);

    let margin_x = if tiny {
        if w <= 280 { 8u32 } else { 12u32 }
    } else if compact {
        24u32
    } else {
        48u32
    };
    let max_content_w = if compact { 680u32 } else { 840u32 };
    let content_w = w.saturating_sub(margin_x.saturating_mul(2)).min(max_content_w).max(w.min(180));
    let content_x = w.saturating_sub(content_w) / 2;

    let (icon_sz, title_px, val_px, cap_px, btn_px, col_gap) = if tiny {
        let cap = if w <= 280 {
            (mt.px * 0.48).clamp(10.5, 12.0)
        } else {
            (mt.px * 0.56).clamp(11.5, 13.5)
        };
        (
            28u32,
            (hd.px * 0.44).clamp(16.0, 21.0),
            (hd.px * 0.38).clamp(14.5, 18.0),
            cap,
            (lb.px * 0.62).clamp(14.0, 17.0),
            if w <= 280 { 4u32 } else { 8u32 },
        )
    } else if compact {
        (
            36u32,
            (hd.px * 0.62).clamp(22.0, 30.0),
            (hd.px * 0.54).clamp(19.0, 26.0),
            (mt.px * 0.72).clamp(13.0, 17.0),
            (lb.px * 0.76).clamp(16.0, 21.0),
            12u32,
        )
    } else {
        (
            48u32,
            hd.px.clamp(32.0, 48.0),
            (hd.px * 0.84).clamp(28.0, 42.0),
            mt.px.clamp(16.0, 24.0),
            lb.px.clamp(18.0, 26.0),
            24u32,
        )
    };

    let title_h = (title_px * 1.20).ceil() as u32;
    let val_h = (val_px * 1.20).ceil() as u32;
    let cap_h = (cap_px * 1.22).ceil() as u32;
    let btn_lh = (btn_px * 1.20).ceil() as u32;
    let btn_h = if tiny {
        (btn_lh + 12).clamp(32, 38)
    } else if compact {
        (btn_lh + 16).clamp(42, 48)
    } else {
        (btn_lh + 28).clamp(56, 68)
    };

    let (gap_icon, gap_stats, gap_cap, gap_btn) = if tiny {
        (6u32, 12u32, 2u32, 14u32)
    } else if compact {
        (10u32, 18u32, 4u32, 22u32)
    } else {
        (16u32, 36u32, 8u32, 44u32)
    };

    let total_h = icon_sz + gap_icon + title_h + gap_stats + val_h + gap_cap + cap_h + gap_btn + btn_h;
    let top_y = h.saturating_sub(total_h) / 2;

    let icon_y = top_y;
    let icon_x = w.saturating_sub(icon_sz) / 2;
    let title_y = icon_y + icon_sz + gap_icon;
    let val_y = title_y + title_h + gap_stats;
    let cap_y = val_y + val_h + gap_cap;
    let btn_y = cap_y + cap_h + gap_btn;

    let col_w = (content_w.saturating_sub(col_gap.saturating_mul(2)) / 3).max(40);
    let cols_total_w = col_w.saturating_mul(3).saturating_add(col_gap.saturating_mul(2));
    let cols_start_x = w.saturating_sub(cols_total_w) / 2;
    let col_x = [
        cols_start_x,
        cols_start_x + col_w + col_gap,
        cols_start_x + (col_w + col_gap) * 2,
    ];

    let btn_w = if tiny {
        content_w.min(200)
    } else if compact {
        content_w.min(240)
    } else {
        content_w.min(280)
    };
    let btn_x = w.saturating_sub(btn_w) / 2;

    EmptyReviewLayout {
        content_x,
        content_w,
        icon_x,
        icon_y,
        icon_sz,
        title_y,
        title_h,
        title_px,
        col_x,
        col_w,
        val_y,
        val_h,
        val_px,
        cap_y,
        cap_h,
        cap_px,
        btn_rect: DirtyRect { x: btn_x, y: btn_y, w: btn_w, h: btn_h },
        btn_px,
    }
}

#[derive(Debug, Clone, Copy)]
struct ReviewDockLayout {
    separate_interval: bool,
    vp_top: i32,
    vp_bot: i32,
    pill_rects: [DirtyRect; 4],
    cap_rects: [DirtyRect; 4],
    cap_px: f32,
    text_pad: u32,
    text_w: u32,
    name_y: u32,
    name_px: f32,
    min_name_px: f32,
    name_lh: f32,
    ivl_y: u32,
    ivl_px: f32,
    min_ivl_px: f32,
    ivl_lh: f32,
    pill_radius: f32,
}

fn compute_review_dock_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    force_separate_interval: bool,
) -> ReviewDockLayout {
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let tiny = w <= 360 || h <= 260;
    let compact = !tiny && (w < 760 || h < 520);

    let (side_margin, gap) = if tiny {
        if w <= 280 { (4u32, 4u32) } else { (6u32, 6u32) }
    } else if compact {
        if w < 520 { (10u32, 8u32) } else { (16u32, 10u32) }
    } else {
        (24u32, 12u32)
    };

    let pill_w = (w.saturating_sub(side_margin.saturating_mul(2) + gap.saturating_mul(3)) / 4).max(40);
    let total_dock_w = pill_w.saturating_mul(4).saturating_add(gap.saturating_mul(3));
    let start_x = w.saturating_sub(total_dock_w) / 2;

    let text_pad = if pill_w < 64 { 3u32 } else if pill_w < 110 { 4u32 } else { 8u32 };
    let text_w = pill_w.saturating_sub(text_pad.saturating_mul(2)).max(24);
    let separate_interval = force_separate_interval || tiny || w < 760 || pill_w < 170;

    let (cap_w, cap_h, cap_px, pad_top, gap_cap, gap_ivl, pad_bot, bottom_margin, dock_gap, vp_top, pill_radius) =
        if tiny {
            (
                if pill_w < 64 { 26u32 } else { 30u32 },
                16u32,
                11.0f32,
                4u32,
                3u32,
                1u32,
                4u32,
                6u32,
                6u32,
                8i32,
                RADIUS_SM,
            )
        } else if compact {
            (
                32u32,
                18u32,
                12.0f32,
                5u32,
                4u32,
                2u32,
                5u32,
                8u32,
                6u32,
                12i32,
                RADIUS_MD,
            )
        } else {
            (
                38u32,
                26u32,
                15.0f32,
                6u32,
                if separate_interval { 4u32 } else { 6u32 },
                2u32,
                if separate_interval { 6u32 } else { 8u32 },
                10u32,
                8u32,
                16i32,
                RADIUS_MD,
            )
        };

    let (name_px, min_name_px, ivl_px, min_ivl_px) = if tiny {
        if w <= 280 {
            (
                (mt.px * 0.56).clamp(11.5, 13.5),
                9.5f32,
                (mt.px * 0.48).clamp(10.0, 11.5),
                8.5f32,
            )
        } else {
            (
                (mt.px * 0.62).clamp(12.5, 15.0),
                10.0f32,
                (mt.px * 0.54).clamp(11.0, 13.0),
                9.0f32,
            )
        }
    } else if compact {
        if separate_interval {
            (
                (mt.px * 0.68).clamp(14.0, 17.5),
                11.0f32,
                (mt.px * 0.58).clamp(12.0, 15.0),
                10.0f32,
            )
        } else {
            (
                (mt.px * 0.78).clamp(14.0, 18.0),
                12.0f32,
                (mt.px * 0.68).clamp(12.0, 15.0),
                10.0f32,
            )
        }
    } else if separate_interval {
        (
            (mt.px * 0.84).clamp(16.0, 21.0),
            12.0f32,
            (mt.px * 0.72).clamp(14.0, 18.0),
            11.0f32,
        )
    } else {
        (
            (mt.px * 0.92).clamp(16.0, 23.0),
            13.0f32,
            (mt.px * 0.76).clamp(14.0, 18.0),
            11.0f32,
        )
    };

    let name_lh = (name_px * 1.18).ceil();
    let ivl_lh = (ivl_px * 1.18).ceil();

    let pill_h = if separate_interval {
        pad_top + cap_h + gap_cap + name_lh as u32 + gap_ivl + ivl_lh as u32 + pad_bot
    } else {
        (pad_top + cap_h + gap_cap + name_lh as u32 + pad_bot).max(if compact { 58 } else { 74 })
    };

    let dock_y = h.saturating_sub(pill_h + bottom_margin);
    let vp_bot = (dock_y.saturating_sub(dock_gap) as i32).max(vp_top + 40);

    let name_y = if separate_interval {
        dock_y + pad_top + cap_h + gap_cap
    } else {
        let band_top = dock_y + pad_top + cap_h + gap_cap;
        let band_h = (dock_y + pill_h).saturating_sub(band_top + pad_bot);
        band_top + band_h.saturating_sub(name_lh as u32) / 2
    };
    let ivl_y = name_y + name_lh as u32 + gap_ivl;

    let mut pill_rects = [DirtyRect { x: 0, y: 0, w: 0, h: 0 }; 4];
    let mut cap_rects = [DirtyRect { x: 0, y: 0, w: 0, h: 0 }; 4];
    for i in 0..4usize {
        let x = start_x + (i as u32) * (pill_w + gap);
        pill_rects[i] = DirtyRect { x, y: dock_y, w: pill_w, h: pill_h };
        let cw = cap_w.min(pill_w.saturating_sub(4)).max(20);
        cap_rects[i] = DirtyRect {
            x: x + pill_w.saturating_sub(cw) / 2,
            y: dock_y + pad_top,
            w: cw,
            h: cap_h,
        };
    }

    ReviewDockLayout {
        separate_interval,
        vp_top,
        vp_bot,
        pill_rects,
        cap_rects,
        cap_px,
        text_pad,
        text_w,
        name_y,
        name_px,
        min_name_px,
        name_lh,
        ivl_y,
        ivl_px,
        min_ivl_px,
        ivl_lh,
        pill_radius,
    }
}

const FLAG_PICKER_COUNT: usize = 8;

#[derive(Debug, Clone, Copy)]
struct FlagPickerLayout {
    panel: DirtyRect,
    title_x: u32,
    title_y: u32,
    title_w: u32,
    title_px: f32,
    title_lh: f32,
    header_clip_bot: i32,
    counter_x: u32,
    counter_w: u32,
    counter_y: u32,
    meta_px: f32,
    meta_lh: f32,
    row_x: u32,
    row_w: u32,
    row_h: u32,
    row_step: u32,
    rows_start_y: u32,
    dot_cx: f32,
    dot_r: f32,
    text_x: u32,
    text_w: u32,
    row_px: f32,
    row_lh: f32,
    max_vis: usize,
    start_idx: usize,
    focused_idx: usize,
}

fn flag_picker_label(idx: usize) -> &'static str {
    if idx < FLAG_NAMES.len() {
        FLAG_NAMES[idx]
    } else {
        "Clear flag"
    }
}

fn compute_flag_picker_layout(
    w: u32,
    h: u32,
    text_scale: TextScale,
    overlay_idx: usize,
) -> FlagPickerLayout {
    let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
    let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
    let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);
    let tiny = w <= 360 || h <= 260;
    let compact = !tiny && (w < 640 || h < 520);

    let outer_x = if tiny { 8u32 } else if compact { 16u32 } else { 48u32 };
    let outer_y = if tiny { 8u32 } else if compact { 16u32 } else { 24u32 };
    let pw = 760u32
        .min(w.saturating_sub(outer_x.saturating_mul(2)))
        .max(w.min(200));
    let max_ph = h.saturating_sub(outer_y.saturating_mul(2)).max(h.min(160));

    let pad_x = if tiny { 10u32 } else if compact { 16u32 } else { 24u32 };
    let pad_top = if tiny { 8u32 } else if compact { 14u32 } else { 20u32 };
    let pad_bot = if tiny { 8u32 } else if compact { 14u32 } else { 18u32 };
    let header_gap = if tiny { 6u32 } else if compact { 10u32 } else { 14u32 };

    let (title_px, row_px, meta_px, row_gap, dot_r) = if tiny {
        (
            (hd.px * 0.44).clamp(15.0, 19.0),
            (rw.px * 0.54).clamp(13.0, 17.0),
            (mt.px * 0.58).clamp(11.0, 14.0),
            4u32,
            6.0f32,
        )
    } else if compact {
        (
            (hd.px * 0.56).clamp(18.0, 24.0),
            (rw.px * 0.68).clamp(15.0, 20.0),
            (mt.px * 0.72).clamp(13.0, 17.0),
            4u32,
            7.5f32,
        )
    } else {
        (
            (hd.px * 0.78).clamp(26.0, 36.0),
            (rw.px * 0.86).clamp(20.0, 28.0),
            (mt.px * 0.84).clamp(16.0, 22.0),
            4u32,
            9.0f32,
        )
    };

    let title_lh = (title_px * 1.20).ceil();
    let row_lh = (row_px * 1.22).ceil();
    let meta_lh = (meta_px * 1.20).ceil();

    let row_h = if tiny {
        (row_lh as u32 + 10).clamp(28, 34)
    } else if compact {
        (row_lh as u32 + 14).clamp(36, 44)
    } else {
        (row_lh as u32 + 18).clamp(44, 54)
    };
    let row_step = row_h + row_gap;
    let header_h = pad_top + (title_lh as u32) + header_gap;
    let avail_rows_h = max_ph.saturating_sub(header_h + pad_bot);
    let max_vis = ((avail_rows_h.saturating_add(row_gap)) / row_step.max(1))
        .clamp(1, FLAG_PICKER_COUNT as u32) as usize;

    let rows_h = (max_vis as u32) * row_h + (max_vis.saturating_sub(1) as u32) * row_gap;
    let ph = (header_h + rows_h + pad_bot).min(max_ph);
    let px = w.saturating_sub(pw) / 2;
    let py = h.saturating_sub(ph) / 2;

    let focused_idx = overlay_idx.min(FLAG_PICKER_COUNT - 1);
    let start_idx = if focused_idx >= max_vis {
        focused_idx + 1 - max_vis
    } else {
        0
    };

    let row_x = px + pad_x;
    let row_w = pw.saturating_sub(pad_x.saturating_mul(2)).max(120);
    let title_x = row_x + if tiny { 4 } else { 8 };
    let title_y = py + pad_top;
    let counter_w = if max_vis < FLAG_PICKER_COUNT {
        if tiny { 36u32 } else { 56u32 }
    } else {
        0u32
    };
    let counter_x = (row_x + row_w).saturating_sub(counter_w + if tiny { 4 } else { 8 });
    let title_w = if counter_w > 0 {
        counter_x.saturating_sub(title_x + 6).max(60)
    } else {
        (row_x + row_w).saturating_sub(title_x + if tiny { 4 } else { 8 }).max(80)
    };
    let counter_y = title_y + (title_lh as u32).saturating_sub(meta_lh as u32) / 2;

    let dot_off = if tiny { 16u32 } else if compact { 22u32 } else { 30u32 };
    let text_off = if tiny { 32u32 } else if compact { 44u32 } else { 56u32 };
    let dot_cx = (row_x + dot_off) as f32;
    let text_x = row_x + text_off;
    let text_w = (row_x + row_w).saturating_sub(text_x + if tiny { 8 } else { 16 }).max(60);

    FlagPickerLayout {
        panel: DirtyRect { x: px, y: py, w: pw, h: ph },
        title_x,
        title_y,
        title_w,
        title_px,
        title_lh,
        header_clip_bot: (py + header_h).min(h) as i32,
        counter_x,
        counter_w,
        counter_y,
        meta_px,
        meta_lh,
        row_x,
        row_w,
        row_h,
        row_step,
        rows_start_y: py + header_h,
        dot_cx,
        dot_r,
        text_x,
        text_w,
        row_px,
        row_lh,
        max_vis,
        start_idx,
        focused_idx,
    }
}

fn draw_osk_focus_box(
    fb: &mut Framebuffer,
    rect: DirtyRect,
    radius: f32,
    focused: bool,
    fill: [u8; 4],
    pal: &ThemePalette,
) {
    let bg = if focused { pal.focus_fill } else { fill };
    fb.fill_rounded_rect(rect, radius, bg);
    if focused {
        fb.stroke_rounded_rect_inset(rect, radius, FOCUS_STROKE_PX, pal.focus_ring);
    } else {
        fb.stroke_rounded_rect_inset(rect, radius, 1.0, pal.border_subtle);
    }
}

fn render_osk_key_cell(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    osk: &crate::osk::OskState,
    lay: &crate::osk::OskLayout,
    row: usize,
    col: usize,
    focused: bool,
    pal: &ThemePalette,
) {
    let Some(kr) = lay.key_rect(row, col) else {
        return;
    };
    // Clear key bounding rect with opaque background so partial redraw is pixel-identical to full redraw.
    fb.fill_rect(kr, pal.bg_canvas);

    let (label, is_action, is_done, is_toggle_active) = if row < 4 {
        let char_rows = osk.char_rows();
        let ch = char_rows[row].get(col).copied().unwrap_or("");
        (ch, false, false, false)
    } else {
        let acts = osk.action_row_labels_for_width(lay.compact_actions);
        let lbl = acts.get(col).copied().unwrap_or("");
        let done = col == 5;
        let toggle_active = (col == 0 && osk.shift) || (col == 1 && osk.symbols);
        (lbl, true, done, toggle_active)
    };

    let text_color = if is_done && !focused {
        fb.fill_rounded_rect(kr, lay.key_radius, pal.accent_solid);
        pal.text_on_accent
    } else {
        let base_fill = if is_action {
            pal.bg_elevated
        } else {
            pal.bg_surface
        };
        draw_osk_focus_box(fb, kr, lay.key_radius, focused, base_fill, pal);
        if is_toggle_active && !focused {
            pal.focus_ring
        } else {
            pal.text_primary
        }
    };

    let (mut px, mut lh) = if is_action {
        (lay.action_px, lay.action_lh)
    } else {
        (lay.char_px, lay.char_lh)
    };

    // Ensure action key labels never clip on tight widths
    if is_action && !label.is_empty() {
        let inner_w = kr.w.saturating_sub(4) as f32;
        if inner_w > 8.0 {
            let measured = tt.measure_text_width(px, 600, label);
            if measured > inner_w {
                px = (px * (inner_w / measured)).clamp(8.5, px);
                lh = (px * 1.16).ceil().min(kr.h as f32);
            }
        }
    }

    let eff_lh = lh.max(px * 1.1);
    let ty = kr.y as i32 + ((kr.h as f32 - eff_lh) * 0.5).floor().max(0.0) as i32;
    let _ = tt.draw_text_styled(
        fb,
        kr.x as i32,
        ty,
        kr.w as f32,
        px,
        lh,
        600,
        false,
        TextAlign::Center,
        label,
        text_color,
        kr.y as i32,
        (kr.y + kr.h) as i32,
    );
}

fn render_osk_fullscreen(
    fb: &mut Framebuffer,
    tt: &mut TrueTypeRenderer,
    osk: &crate::osk::OskState,
    lay: &crate::osk::OskLayout,
    pal: &ThemePalette,
) {
    // Opaque fullscreen canvas: skips background activity render and full-screen scrim blend.
    fb.fill_rect(DirtyRect::full(lay.screen_w, lay.screen_h), pal.bg_canvas);

    // Header: ellipsized title left, optional compact mode badge right
    let hr = lay.header_rect;
    let badge_w: u32 = if lay.show_mode_badge {
        (lay.title_px * 4.2).ceil().clamp(44.0, 96.0) as u32
    } else {
        0
    };
    let title_w = hr
        .w
        .saturating_sub(badge_w + if badge_w > 0 { 8 } else { 0 })
        .max(40);
    let title_eff_lh = lay.title_lh.max(lay.title_px * 1.1);
    let title_y = hr.y as i32 + ((hr.h as f32 - title_eff_lh) * 0.5).floor().max(0.0) as i32;
    let _ = tt.draw_text_single_line(
        fb,
        hr.x as i32,
        title_y,
        title_w as f32,
        lay.title_px,
        lay.title_lh,
        600,
        TextAlign::Left,
        &osk.title,
        pal.text_primary,
        hr.y as i32,
        (hr.y + hr.h) as i32,
    );
    if lay.show_mode_badge && badge_w > 0 {
        let bx = hr.x + hr.w.saturating_sub(badge_w);
        let badge_px = (lay.title_px * 0.78).clamp(10.0, 16.0);
        let badge_lh = (badge_px * 1.18).ceil().min(hr.h as f32);
        let badge_y =
            hr.y as i32 + ((hr.h as f32 - badge_lh.max(badge_px * 1.1)) * 0.5).floor().max(0.0) as i32;
        let _ = tt.draw_text_single_line(
            fb,
            bx as i32,
            badge_y,
            badge_w as f32,
            badge_px,
            badge_lh,
            600,
            TextAlign::Right,
            osk.mode_badge(),
            pal.text_secondary,
            hr.y as i32,
            (hr.y + hr.h) as i32,
        );
    }

    // Input field: visible text tail + crisp cursor bar without cloning secret buffers
    let fr = lay.field_rect;
    let field_r = RADIUS_MD.min(fr.h as f32 * 0.3);
    fb.fill_rounded_rect(fr, field_r, pal.bg_surface);
    fb.stroke_rounded_rect_inset(fr, field_r, 1.5, pal.border_strong);

    let field_pad_x: u32 = if fr.w < 300 { 6 } else if fr.w < 500 { 10 } else { 14 };
    let inner_x = fr.x + field_pad_x;
    let inner_w = fr.w.saturating_sub(field_pad_x * 2).max(16) as f32;
    let cursor_bar_w: u32 = 2;
    let cursor_gap: u32 = 2;
    let cursor_reserve = (cursor_bar_w + cursor_gap + 2) as f32;
    let ellipsis_w = tt.measure_text_width(lay.field_px, 500, "…").ceil() + 2.0;

    let (force_trunc, raw_slice) = osk.render_source_text();
    let (truncated, tail) = crate::osk::visible_tail_slice(
        raw_slice,
        force_trunc,
        inner_w,
        ellipsis_w,
        cursor_reserve,
        |s| tt.measure_text_width(lay.field_px, 500, s),
    );

    let field_eff_lh = lay.field_lh.max(lay.field_px * 1.1);
    let text_y = fr.y as i32 + ((fr.h as f32 - field_eff_lh) * 0.5).floor().max(0.0) as i32;
    let mut cursor_x = inner_x;

    if truncated {
        let _ = tt.draw_text_styled(
            fb,
            cursor_x as i32,
            text_y,
            ellipsis_w.max(16.0),
            lay.field_px,
            lay.field_lh,
            500,
            false,
            TextAlign::Left,
            "…",
            pal.text_muted,
            fr.y as i32,
            (fr.y + fr.h) as i32,
        );
        cursor_x = cursor_x.saturating_add(ellipsis_w.ceil() as u32);
    }

    if !tail.is_empty() {
        let tail_w = tt.measure_text_width(lay.field_px, 500, tail);
        let draw_w = (tail_w.ceil() + 4.0)
            .min((fr.x + fr.w).saturating_sub(cursor_x) as f32)
            .max(16.0);
        let _ = tt.draw_text_styled(
            fb,
            cursor_x as i32,
            text_y,
            draw_w,
            lay.field_px,
            lay.field_lh,
            500,
            false,
            TextAlign::Left,
            tail,
            pal.text_primary,
            fr.y as i32,
            (fr.y + fr.h) as i32,
        );
        cursor_x = cursor_x.saturating_add(tail_w.ceil() as u32);
    }

    let max_cursor_x = (fr.x + fr.w).saturating_sub(field_pad_x + cursor_bar_w);
    let cx = cursor_x
        .saturating_add(if tail.is_empty() && !truncated { 0 } else { cursor_gap })
        .min(max_cursor_x);
    let cursor_h = (lay.field_px * 1.05)
        .round()
        .clamp(10.0, fr.h.saturating_sub(6) as f32) as u32;
    let cursor_y = fr.y + fr.h.saturating_sub(cursor_h) / 2;
    fb.fill_rect(
        DirtyRect {
            x: cx,
            y: cursor_y,
            w: cursor_bar_w,
            h: cursor_h,
        },
        pal.focus_ring,
    );

    // Character rows (4 x 10)
    for r in 0..4usize {
        for c in 0..10usize {
            let focused = osk.row == r && osk.col == c;
            render_osk_key_cell(fb, tt, osk, lay, r, c, focused, pal);
        }
    }
    // Action row (1 x 6)
    for c in 0..6usize {
        let focused = osk.row == 4 && osk.col == c;
        render_osk_key_cell(fb, tt, osk, lay, 4, c, focused, pal);
    }

    // Gamepad shortcut hint footer (X Erase · Y Shift · B Cancel)
    if let Some(foot) = lay.footer_rect {
        let foot_eff_lh = lay.footer_lh.max(lay.footer_px * 1.1);
        let fy = foot.y as i32 + ((foot.h as f32 - foot_eff_lh) * 0.5).floor().max(0.0) as i32;
        let _ = tt.draw_text_single_line(
            fb,
            foot.x as i32,
            fy,
            foot.w as f32,
            lay.footer_px,
            lay.footer_lh,
            500,
            TextAlign::Center,
            lay.footer_hint,
            pal.text_secondary,
            foot.y as i32,
            (foot.y + foot.h) as i32,
        );
    }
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

        // Stage synthetic COOKIES.TXT locally (trusted local transfer into Inbox)
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_TEST_CANARY\n";
        let local_staged = dir.join("Inbox/COOKIES.TXT");
        std::fs::create_dir_all(dir.join("Inbox")).unwrap();
        std::fs::write(&local_staged, synthetic).unwrap();

        // No automatic cookie import on tick_periodic even if a receive session is active on Account
        app.youtube.tab = crate::youtube::YouTubeTab::Account;
        app.youtube.selected_idx = 0;
        app.inbox_ui.start_receive(42).unwrap();
        let _ = app.tick_periodic();
        assert!(!app.youtube.has_local_cookies());
        assert!(!priv_cookie.exists());
        assert!(local_staged.exists());
        app.inbox_ui.stop_receive();

        // Regular Inbox must hide cookie files and refuse accepting them even if injected
        app.transition_activity(Activity::Inbox);
        app.inbox_ui.refresh();
        assert!(app.inbox_ui.staged.is_empty());
        app.inbox_ui.staged.push(crate::inbox::StagedInboxItem {
            file_name: "COOKIES.TXT".into(),
            staged_path: local_staged.clone(),
            size_bytes: synthetic.len() as u64,
            route: crate::inbox::InboxRoute::YouTubeCookies,
            sender: "Inbox".into(),
        });
        app.inbox_ui.selected_idx = 1;
        let inbox_res = app.handle_action(AppAction::Confirm);
        assert!(!inbox_res.ok, "regular Inbox Accept must never import cookies");
        assert!(!app.youtube.has_local_cookies());
        assert!(!priv_cookie.exists());
        assert!(!dir.join("Books/COOKIES.TXT").exists());

        // Files & Reader must hide COOKIES.TXT and refuse opening it
        app.transition_activity(Activity::Reader);
        app.reader_lib.refresh();
        assert!(app.reader_lib.entries.is_empty());
        app.transition_activity(Activity::Files);
        app.files.refresh();
        let inbox_idx = app.files.entries.iter().position(|e| e.name == "Inbox").unwrap();
        app.files.selected_idx = inbox_idx;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.files.entries.iter().all(|e| e.name != "COOKIES.TXT"));
        app.files.entries.push(crate::files::FileEntry {
            name: "COOKIES.TXT".into(),
            path: local_staged.clone(),
            is_dir: false,
            size_bytes: synthetic.len() as u64,
        });
        app.files.selected_idx = app.files.entries.len() - 1;
        let files_open = app.handle_action(AppAction::Confirm);
        assert!(!files_open.ok, "Files must refuse opening cookie file");
        assert!(!files_open.message.contains("SYNTHETIC_TEST_CANARY"));
        app.files.refresh();

        // Explicit private device-local import ONLY via YouTube -> Account
        app.transition_activity(Activity::YouTube);
        app.youtube.tab = crate::youtube::YouTubeTab::Account;
        app.youtube.selected_idx = 0;
        assert_eq!(app.youtube.account_rows().len(), 1);
        assert_eq!(app.youtube.current_list_len(), 1);
        let imp = app.handle_action(AppAction::Confirm);
        assert!(imp.ok, "explicit Account import must succeed: {}", imp.message);
        assert!(!imp.message.to_ascii_lowercase().contains("signed in"));
        assert!(!imp.message.contains("SYNTHETIC_TEST_CANARY"));
        assert!(app.youtube.has_local_cookies());
        assert!(priv_cookie.exists());
        assert!(!local_staged.exists());
        assert!(!dir.join("Books/COOKIES.TXT").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&priv_cookie).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Row labels, focus count, and Delete Cancel-first confirmation stay in sync when local cookies exist
        assert_eq!(app.youtube.account_rows().len(), 3);
        assert_eq!(app.youtube.current_list_len(), 3);
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.youtube.selected_idx, 2);
        let ask_del = app.handle_action(AppAction::Confirm);
        assert!(ask_del.ok);
        assert_eq!(app.overlay, Overlay::YouTubeAccountConfirm);
        assert_eq!(app.overlay_idx, 0, "Delete confirmation must default to Cancel");
        assert!(app.youtube.has_local_cookies(), "Opening confirm must not delete cookies");
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.overlay_idx, 1);
        let del = app.handle_action(AppAction::Confirm);
        assert!(del.ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(!app.youtube.has_local_cookies());
        assert!(!priv_cookie.exists());
        assert_eq!(app.youtube.selected_idx, 0);
        assert_eq!(app.youtube.account_rows().len(), 1);
        assert_eq!(app.youtube.current_list_len(), 1);

        // Regular study material still stages and accepts through Inbox normally
        let _ = crate::inbox::stage_into_inbox(&dir, "lecture1.pdf", "127.0.0.1", b"%PDF-1.4", 64 * 1024).unwrap();
        app.transition_activity(Activity::Inbox);
        app.inbox_ui.refresh();
        assert_eq!(app.inbox_ui.staged.len(), 1);
        app.inbox_ui.selected_idx = 1;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(dir.join("Slides/lecture1.pdf").exists());

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_account_confirm_cancel_replace_delete_toctou_and_responsive_layouts() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_acct_confirm_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Inbox")).unwrap();
        std::fs::create_dir_all(dir.join(".inbox_staging")).unwrap();

        let clock = Box::new(DeterministicClock::new(1_760_000_500, 100));
        let mut app = StudyApp::open_with_size(&dir, clock, 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        let priv_cookie = dir.join("private_secrets/youtube/cookies.txt");
        app.youtube.cookies_path = priv_cookie.clone();

        let v1 = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_V1_CANARY\n";
        let v2 = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_V2_CANARY\n";
        let v3 = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_V3_CANARY\n";
        app.youtube.import_cookies_bytes(v1).unwrap();

        app.transition_activity(Activity::YouTube);
        app.youtube.tab = crate::youtube::YouTubeTab::Account;

        // 1. Delete Cancel-first: Cancel (A on 0) and Back (B) both preserve local cookies untouched
        app.youtube.selected_idx = 2;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::YouTubeAccountConfirm);
        assert_eq!(app.overlay_idx, 0);
        assert_eq!(app.pending_youtube_account_confirm, Some(YouTubeAccountConfirm::Delete));
        // Confirm row 0 (Cancel)
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.pending_youtube_account_confirm.is_none());
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);

        // Open Delete confirm again -> B backs out untouched
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::YouTubeAccountConfirm);
        assert!(app.handle_action(AppAction::Back).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.pending_youtube_account_confirm.is_none());
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);

        // 2. Ambiguous stale .inbox_staging + Inbox/cookies.txt must refuse without guessing
        let inbox_cookie = dir.join("Inbox/cookies.txt");
        let stale_staging = dir.join(".inbox_staging/cookies.txt");
        std::fs::write(&inbox_cookie, v2).unwrap();
        std::fs::write(&stale_staging, v3).unwrap();
        app.youtube.selected_idx = 0;
        let amb = app.handle_action(AppAction::Confirm);
        assert!(!amb.ok, "ambiguous staged files must be refused");
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);

        // Remove stale .inbox_staging copy -> Inbox/cookies.txt is now unambiguous
        std::fs::remove_file(&stale_staging).unwrap();

        // 3. Replace Cancel-first: Cancel (A on 0) and Back (B) preserve both current & staged files
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::YouTubeAccountConfirm);
        assert_eq!(app.overlay_idx, 0);
        match &app.pending_youtube_account_confirm {
            Some(YouTubeAccountConfirm::Replace(fp)) => {
                assert_eq!(fp.display_name, "Inbox/cookies.txt");
            }
            other => panic!("expected Replace confirm, got {other:?}"),
        }
        // Cancel via A on index 0
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);
        assert!(inbox_cookie.exists());

        // Cancel via B
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.handle_action(AppAction::Back).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);
        assert!(inbox_cookie.exists());

        // 4. Protect against staged file changing while confirmation is open (in-place overwrite)
        assert!(app.handle_action(AppAction::Confirm).ok);
        std::fs::write(&inbox_cookie, v3).unwrap();
        assert!(app.handle_action(AppAction::NavDown).ok);
        let changed_res = app.handle_action(AppAction::Confirm);
        assert!(!changed_res.ok, "in-place modified staged file must be rejected");
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);
        assert!(inbox_cookie.exists());

        // 5. Protect against a different staged file swapping in while confirmation is open
        std::fs::write(&inbox_cookie, v2).unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        std::fs::remove_file(&inbox_cookie).unwrap();
        let other_cookie = dir.join("Inbox/other_cookies.txt");
        std::fs::write(&other_cookie, v3).unwrap();
        assert!(app.handle_action(AppAction::NavDown).ok);
        let swapped_res = app.handle_action(AppAction::Confirm);
        assert!(!swapped_res.ok, "swapped staged file must be rejected");
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v1);
        std::fs::remove_file(&other_cookie).unwrap();

        // 6. Positive Replace confirmation succeeds with 0600 and removes staged file
        std::fs::write(&inbox_cookie, v2).unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::YouTubeAccountConfirm);
        assert_eq!(app.overlay_idx, 0);
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.overlay_idx, 1);
        let rep = app.handle_action(AppAction::Confirm);
        assert!(rep.ok, "positive Replace confirmation must succeed: {}", rep.message);
        assert!(!rep.message.contains("SYNTH_V2_CANARY"));
        assert!(!rep.message.to_ascii_lowercase().contains("signed in"));
        assert_eq!(std::fs::read(&priv_cookie).unwrap(), v2);
        assert!(!inbox_cookie.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&priv_cookie).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // 7. Positive Delete confirmation removes local private cookies cleanly
        app.youtube.selected_idx = 2;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.handle_action(AppAction::NavDown).ok);
        let del = app.handle_action(AppAction::Confirm);
        assert!(del.ok);
        assert!(!app.youtube.has_local_cookies());
        assert!(!priv_cookie.exists());

        // 8. Responsive layout geometry & live render checks from 320x240 through 1024x768 Large
        for &(w, h) in &[(320u32, 240u32), (480, 320), (640, 480), (800, 600), (1024, 768)] {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                let acct = compute_youtube_account_layout(w, h, scale, 3);
                assert!(acct.margin_x + acct.avail_w <= w);
                assert!(acct.hdr_y + (acct.hdr_lh as u32) <= acct.tabs_y);
                assert!(acct.tabs_y + acct.tabs_h <= acct.status_y);
                assert!(acct.status_y + acct.status_h <= acct.source_y);
                assert!(acct.source_y + acct.source_h <= acct.rows_y);
                let rows_end = acct.rows_y + 3 * acct.row_step;
                assert!(rows_end <= acct.guide_y, "rows overlap guide at {w}x{h} {scale:?}");
                assert!(acct.guide_y + acct.guide_h <= acct.foot_y, "guide overlaps footer at {w}x{h} {scale:?}");
                assert!(acct.foot_y + acct.foot_h <= h, "footer clips at {w}x{h} {scale:?}");
                assert!(acct.guide_h >= (acct.guide_lh as u32) * 2, "guide too cramped at {w}x{h} {scale:?}");

                let cfg = compute_account_confirm_layout(w, h, scale);
                assert!(cfg.panel.x + cfg.panel.w <= w);
                assert!(cfg.panel.y + cfg.panel.h <= h);
                assert!(cfg.title_y + cfg.title_h <= cfg.source_y);
                assert!(cfg.source_y + cfg.source_h <= cfg.conseq_y);
                assert!(cfg.conseq_y + cfg.conseq_h <= cfg.row0_rect.y);
                assert!(cfg.conseq_h >= (cfg.body_lh as u32) * 2, "consequences too cramped at {w}x{h} {scale:?}");
                assert!(cfg.row0_rect.y + cfg.row0_rect.h <= cfg.row1_rect.y);
                assert!(cfg.row1_rect.y + cfg.row1_rect.h <= cfg.foot_y);
                assert!(cfg.foot_y + cfg.foot_h <= cfg.panel.y + cfg.panel.h);
            }
        }

        // Smoke-render Account + Replace confirm at 320x240 Large and 1024x768 Large
        let _ = app.close();
        for &(w, h) in &[(320u32, 240u32), (1024u32, 768u32)] {
            let clk = Box::new(DeterministicClock::new(1_760_000_600, 100));
            let mut rapp = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            rapp.text_scale = TextScale::Large;
            rapp.youtube.cookies_path = priv_cookie.clone();
            rapp.youtube.import_cookies_bytes(v1).unwrap();
            std::fs::write(&inbox_cookie, v2).unwrap();
            rapp.transition_activity(Activity::YouTube);
            rapp.youtube.tab = crate::youtube::YouTubeTab::Account;
            rapp.render_frame();
            rapp.youtube.selected_idx = 0;
            assert!(rapp.handle_action(AppAction::Confirm).ok);
            assert_eq!(rapp.overlay, Overlay::YouTubeAccountConfirm);
            rapp.render_frame();
            let _ = rapp.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebooks_quiz_persistence_partial_warning_and_compact_responsive_layouts() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_notebooks_app_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let nb_dir = dir.join("Notebooks");
        std::fs::create_dir_all(&nb_dir).unwrap();

        std::fs::write(nb_dir.join("cards.TSV"), "First\tUno\nSecond\tDos").unwrap();
        std::fs::write(
            nb_dir.join("partial.csv"),
            "Front,Back\n,Blank front\nATP,Energy\n",
        )
        .unwrap();
        let quiz_json = r#"{
          "schema_version": 1,
          "title": "Compact Quiz",
          "items": [
            {
              "item_id": "q1",
              "prompt": "Which chamber pumps oxygenated blood into the systemic aorta?",
              "choices": [
                {"id": "a", "text": "Right atrium"},
                {"id": "b", "text": "Right ventricle"},
                {"id": "c", "text": "Left ventricle"},
                {"id": "d", "text": "Left atrium"}
              ],
              "correct_ids": ["c"],
              "explanation": "The left ventricle drives systemic arterial circulation."
            },
            {
              "item_id": "q2",
              "prompt": "Select both atrioventricular valves.",
              "choices": [
                {"id": "a", "text": "Mitral"},
                {"id": "b", "text": "Aortic"},
                {"id": "c", "text": "Tricuspid"},
                {"id": "d", "text": "Pulmonary"}
              ],
              "correct_ids": ["a", "c"],
              "explanation": "Mitral and tricuspid are the AV valves."
            }
          ]
        }"#;
        let quiz_path = nb_dir.join("quiz.json");
        std::fs::write(&quiz_path, quiz_json).unwrap();

        let clock = Box::new(DeterministicClock::new(1_760_000_700, 100));
        let mut app = StudyApp::open_with_size(&dir, clock, 640, 480).unwrap();
        app.text_scale = TextScale::Large;
        app.transition_activity(Activity::Notebooks);
        app.notebooks_lib.refresh();
        assert_eq!(app.notebooks_lib.entries.len(), 3);

        // 1. Opening partial.csv sets visible toast + persistent import warning
        app.notebooks_lib.selected_idx = app
            .notebooks_lib
            .entries
            .iter()
            .position(|e| e.title == "partial")
            .unwrap();
        let partial_res = app.handle_action(AppAction::Confirm);
        assert!(partial_res.ok);
        assert!(
            app.toast.as_deref().unwrap_or("").contains("1 row skipped"),
            "expected visible toast warning, got {:?}",
            app.toast
        );
        assert!(app.notebooks_lib.active_import_warning().is_some());
        assert!(app.handle_action(AppAction::Back).ok);

        // 2. Normal quiz: miss q1 -> Back -> reopen preserves missed answer
        app.notebooks_lib.selected_idx = app
            .notebooks_lib
            .entries
            .iter()
            .position(|e| e.title == "quiz")
            .unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        // Submit option 0 ("Right atrium" — wrong)
        let sub_q1 = app.handle_action(AppAction::Confirm);
        assert!(sub_q1.ok);
        assert_eq!(sub_q1.message, "Incorrect");
        // Advance to q2, toggle only "a" and submit via ToggleActions (Y) -> also missed
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert!(app.handle_action(AppAction::Confirm).ok);
        let sub_q2 = app.handle_action(AppAction::ToggleActions);
        assert!(sub_q2.ok);
        assert_eq!(sub_q2.message, "Incorrect");

        // Back closes quiz, reopen restores both missed IDs
        assert!(app.handle_action(AppAction::Back).ok);
        assert!(app.notebooks_lib.active.is_none());
        assert!(app.handle_action(AppAction::Confirm).ok);
        match app.notebooks_lib.active.as_ref() {
            Some(crate::study_modules_ui::ActiveNotebook::Quiz { state, .. }) => {
                assert_eq!(state.missed_ids, vec!["q1", "q2"]);
                assert_eq!(state.answered.get("q1"), Some(&false));
                assert_eq!(state.answered.get("q2"), Some(&false));
            }
            other => panic!("expected restored Quiz, got {other:?}"),
        }

        // Navigate down to option 3 (index 2) and render at 640x480 Large
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert!(app.handle_action(AppAction::NavDown).ok);
        app.render_frame();

        // 3. Layout invariants across compact, portrait, and large viewports
        for &(w, h) in &[
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (640, 480),
            (480, 640),
            (800, 600),
            (768, 1024),
            (1024, 768),
        ] {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                for &submitted in &[false, true] {
                    let lay = compute_notebook_quiz_layout(w, h, scale, submitted);
                    assert!(lay.panel.x + lay.panel.w <= w, "panel x clip at {w}x{h}");
                    assert!(
                        lay.panel.y + lay.panel.h <= lay.foot_y,
                        "panel overlaps footer at {w}x{h} {scale:?}"
                    );
                    assert!(lay.foot_y + lay.foot_h <= h, "footer clips at {w}x{h} {scale:?}");
                    assert!(
                        lay.meta_y + lay.meta_h <= lay.prompt_y,
                        "meta overlaps prompt at {w}x{h} {scale:?}"
                    );
                    assert!(
                        lay.prompt_h >= (lay.prompt_lh as u32) * 2,
                        "prompt too cramped at {w}x{h} {scale:?}"
                    );
                    assert!(
                        lay.prompt_y + lay.prompt_h <= lay.choices_y,
                        "prompt overlaps choices at {w}x{h} {scale:?}"
                    );
                    assert!(
                        lay.visible_choices >= 3,
                        "expected >=3 visible choices at {w}x{h} {scale:?} submitted={submitted}, got {}",
                        lay.visible_choices
                    );
                    if submitted {
                        assert!(
                            lay.choices_y + lay.choices_h <= lay.feedback_y,
                            "choices overlap feedback at {w}x{h} {scale:?}"
                        );
                        assert!(
                            lay.feedback_h >= (lay.feedback_lh as u32) * 2,
                            "feedback too cramped at {w}x{h} {scale:?}"
                        );
                        assert!(
                            lay.feedback_y + lay.feedback_h <= lay.panel.y + lay.panel.h,
                            "feedback exceeds panel at {w}x{h} {scale:?}"
                        );
                    }
                    // Focused option 3 (index 2 of 4) and option 6 (index 5 of 6) are always in window
                    let (s3, e3) = compute_visible_window(4, 2, lay.visible_choices);
                    assert!(s3 <= 2 && 2 < e3, "option 3 unreachable at {w}x{h} {scale:?}");
                    let (s6, e6) = compute_visible_window(6, 5, lay.visible_choices);
                    assert!(s6 <= 5 && 5 < e6, "option 6 unreachable at {w}x{h} {scale:?}");
                }
            }
        }

        // 4. Smoke-render active quiz (focused option 3, unsubmitted + submitted) on compact/portrait/large screens
        let _ = app.close();
        for &(w, h) in &[(320u32, 240u32), (240, 320), (640, 480), (480, 640), (1024, 768)] {
            let clk = Box::new(DeterministicClock::new(1_760_000_800, 100));
            let mut rapp = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            rapp.text_scale = TextScale::Large;
            rapp.transition_activity(Activity::Notebooks);
            rapp.notebooks_lib.refresh();
            rapp.render_frame();
            rapp.notebooks_lib.selected_idx = rapp
                .notebooks_lib
                .entries
                .iter()
                .position(|e| e.title == "quiz")
                .unwrap();
            assert!(rapp.handle_action(AppAction::Confirm).ok);
            assert!(rapp.handle_action(AppAction::NavDown).ok);
            assert!(rapp.handle_action(AppAction::NavDown).ok);
            rapp.render_frame();
            assert!(rapp.handle_action(AppAction::Confirm).ok);
            rapp.render_frame();
            let _ = rapp.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn osk_live_render_all_viewports_tail_and_bounded_dpad_redraw() {
        let dir = std::env::temp_dir().join(format!("gnosis_osk_render_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Live render across tiny/small/portrait/desktop viewports at Large text scale
        let long_secret = "LongPassphrase_0123456789_abcdefghijklmnopqrstuvwxyz_ABCDEFGHIJKLMNOPQRSTUVWXYZ_TAIL";
        for &(w, h) in &[
            (320u32, 240u32),
            (240, 320),
            (640, 480),
            (1024, 768),
            (1280, 720),
        ] {
            let clk = Box::new(DeterministicClock::new(1_760_000_700, 100));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = TextScale::Large;
            app.osk = Some(crate::osk::OskState::new(
                "Wi-Fi Password: Campus-5GHz-Long-SSID",
                crate::osk::OskPurpose::WifiPassphrase { ssid: "Campus".into() },
                long_secret,
                true,
            ));
            app.overlay = Overlay::Osk;
            app.render_frame();

            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
            let lay = crate::osk::compute_osk_layout(w, h, app.text_scale);

            // Input field must render non-bg pixels (masked text tail + cursor)
            assert!(
                app.fb.count_non_bg_pixels(lay.field_rect, pal.bg_canvas) > 20,
                "OSK input field missing at {w}x{h}"
            );
            // Every char key (including all 10 columns at 640x480 and all rows at 320x240) must render
            for r in 0..4usize {
                for c in 0..10usize {
                    let kr = lay.char_rects[r][c];
                    assert!(
                        app.fb.count_non_bg_pixels(kr, pal.bg_canvas) > 10,
                        "OSK char key ({r},{c}) missing at {w}x{h}"
                    );
                }
            }
            for c in 0..6usize {
                let ar = lay.action_rects[c];
                assert!(
                    app.fb.count_non_bg_pixels(ar, pal.bg_canvas) > 10,
                    "OSK action key {c} missing at {w}x{h}"
                );
            }

            // Unmasked secret tail also renders cleanly without panic or cloning
            app.osk.as_mut().unwrap().masked = false;
            app.render_frame();
            assert!(app.fb.count_non_bg_pixels(lay.field_rect, pal.bg_surface) > 10);
            let _ = app.close();
        }

        // 2. Bounded 2-key partial redraw on pure D-pad moves, exact pixel match, and invalidation
        let clk = Box::new(DeterministicClock::new(1_760_000_800, 100));
        let mut app = StudyApp::open_with_size(&dir, clk, 1024, 768).unwrap();
        app.osk = Some(crate::osk::OskState::new(
            "AnkiWeb Password",
            crate::osk::OskPurpose::AnkiSyncPass { username: "student".into() },
            "Secret!~`",
            true,
        ));
        app.overlay = Overlay::Osk;
        app.render_frame();
        let lay = crate::osk::compute_osk_layout(1024, 768, app.text_scale);
        let old_kr = lay.key_rect(1, 0).unwrap();
        let new_kr = lay.key_rect(1, 1).unwrap();

        let _ = app.fb.take_dirty();
        let full_before = app.full_frame_renders;
        let partial_before = app.osk_partial_renders;
        assert!(app.handle_action(AppAction::NavRight).ok);
        assert_eq!(app.full_frame_renders, full_before, "pure D-pad move must avoid full frame redraw");
        assert_eq!(app.osk_partial_renders, partial_before + 1);
        let dirty = app.fb.take_dirty().expect("partial move must mark dirty rect");
        assert_eq!(dirty, old_kr.union(new_kr, 1024, 768));
        assert!(dirty.area() < (1024 * 768) / 10);

        // Partial redraw must be byte-for-byte identical to a full OSK redraw
        let partial_pixels = app.fb.pixels().to_vec();
        app.render_frame();
        assert_eq!(app.full_frame_renders, full_before + 1);
        assert_eq!(app.fb.pixels(), partial_pixels.as_slice());

        // Coalesced multi-move before render_frame stays partial and exact
        let full_b2 = app.full_frame_renders;
        let _ = app.fb.take_dirty();
        assert!(app.handle_action_deferred(AppAction::NavRight).ok);
        assert!(app.handle_action_deferred(AppAction::NavDown).ok);
        app.render_frame();
        assert_eq!(app.full_frame_renders, full_b2);
        let coalesced_pixels = app.fb.pixels().to_vec();
        app.render_frame();
        assert_eq!(app.fb.pixels(), coalesced_pixels.as_slice());

        // Text scale transition, Shift toggle, typing, and overlay exit must trigger full redraws
        let full_before_scale = app.full_frame_renders;
        assert!(app.handle_action(AppAction::CycleTextScale).ok);
        assert_eq!(app.full_frame_renders, full_before_scale + 1);

        let full_before_shift = app.full_frame_renders;
        assert!(app.handle_action(AppAction::ToggleActions).ok);
        assert_eq!(app.full_frame_renders, full_before_shift + 1);

        let full_before_type = app.full_frame_renders;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.full_frame_renders, full_before_type + 1);

        // Closing OSK with Back clears overlay and invalidates OSK cache
        let full_before_back = app.full_frame_renders;
        assert!(app.handle_action(AppAction::Back).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.osk.is_none());
        assert_eq!(app.full_frame_renders, full_before_back + 1);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toast_auto_expiry_without_constant_wakeups_and_responsive_non_obscuring_layout() {
        fn rel_lum(c: [u8; 4]) -> f64 {
            let ch = |v: u8| {
                let s = (v as f64) / 255.0;
                if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
        }

        // 1. High-contrast AAA toast colors across all 4 theme modes
        for mode in [ThemeMode::Light, ThemeMode::PureLight, ThemeMode::Dark, ThemeMode::TrueBlack] {
            let pal = ThemePalette::for_mode(mode);
            let (bg, fg, _) = toast_colors(&pal);
            let (l1, l2) = (rel_lum(bg), rel_lum(fg));
            let ratio = (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05);
            assert!(ratio >= 7.0, "toast contrast too low for {mode:?}: {ratio:.2}");
        }

        // 2. Bounded line wrapping & ellipsis on spaced and unbroken long strings
        let mono = |s: &str| (s.chars().count() as f32) * 8.0;
        let short = wrap_toast_lines("Saved", 200.0, 2, mono);
        assert_eq!(short, vec!["Saved".to_string()]);

        let long_spaced = "Unable to connect to Wi-Fi network because authentication failed repeatedly after retrying handshake";
        let wrapped = wrap_toast_lines(long_spaced, 160.0, 2, mono);
        assert_eq!(wrapped.len(), 2);
        for l in &wrapped {
            assert!(mono(l) <= 160.0 + 0.01, "wrapped line overflowed: {l}");
        }
        assert!(wrapped[1].ends_with('…'));

        let long_unbroken = "https://sync.example.invalid/very/long/unbroken/endpoint/path/without/any/spaces/at/all/1234567890";
        let wrapped_url = wrap_toast_lines(long_unbroken, 140.0, 2, mono);
        assert_eq!(wrapped_url.len(), 2);
        for l in &wrapped_url {
            assert!(mono(l) <= 140.0 + 0.01, "unbroken line overflowed: {l}");
        }
        assert!(wrapped_url[1].ends_with('…'));

        // 3. Responsive toast layout stays inside viewport & avoids sensitive/focused rects
        let long_msg = "Sync failed: connection timed out while downloading collection updates from remote server";
        for &(w, h) in &[
            (320u32, 240u32),
            (240, 320),
            (640, 480),
            (1024, 768),
            (1280, 720),
        ] {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                // Over OSK: must never obscure sensitive field_rect or focused key (row 0 or row 4)
                let osk_lay = crate::osk::compute_osk_layout(w, h, scale);
                let top_margin = if h < 280 { 2u32 } else if h < 420 { 6u32 } else { 10u32 };
                let cap = if osk_lay.field_rect.y > top_margin + 22 {
                    Some(osk_lay.field_rect.y.saturating_sub(top_margin + 2))
                } else {
                    None
                };
                for &(r, c) in &[(0usize, 0usize), (4, 5)] {
                    let focused = osk_lay.key_rect(r, c).unwrap();
                    let avoid = [
                        ToastAvoidRect { rect: osk_lay.field_rect, weight: 200 },
                        ToastAvoidRect { rect: focused, weight: 200 },
                        ToastAvoidRect { rect: osk_lay.grid_bounds(), weight: 20 },
                    ];
                    let tlay = compute_toast_layout(w, h, scale, long_msg, &avoid, cap, |px, _, s| {
                        (s.chars().count() as f32) * px * 0.55
                    })
                    .unwrap();
                    assert!(tlay.rect.x + tlay.rect.w <= w);
                    assert!(tlay.rect.y + tlay.rect.h <= h);
                    assert!(!tlay.lines.is_empty() && tlay.lines.len() <= 2);
                    assert_eq!(
                        rect_intersection_area(tlay.rect, osk_lay.field_rect),
                        0,
                        "toast obscured sensitive OSK field at {w}x{h} {scale:?}"
                    );
                    assert_eq!(
                        rect_intersection_area(tlay.rect, focused),
                        0,
                        "toast obscured focused OSK key ({r},{c}) at {w}x{h} {scale:?}"
                    );
                }

                // Over AnkiReview: must never obscure bottom Reveal/Grade bar
                let bar_h = if h < 360 { 56u32 } else { 96u32 };
                let bar = DirtyRect { x: 0, y: h.saturating_sub(bar_h), w, h: bar_h };
                let tlay = compute_toast_layout(
                    w,
                    h,
                    scale,
                    long_msg,
                    &[ToastAvoidRect { rect: bar, weight: 150 }],
                    None,
                    |px, _, s| (s.chars().count() as f32) * px * 0.55,
                )
                .unwrap();
                assert_eq!(rect_intersection_area(tlay.rect, bar), 0);
            }
        }

        // When top-center is occupied (e.g. Volume HUD), toast avoids it
        let vol = DirtyRect { x: 342, y: 16, w: 340, h: 46 };
        let tlay_avoid_vol = compute_toast_layout(
            1024,
            768,
            TextScale::Default,
            "Card buried",
            &[ToastAvoidRect { rect: vol, weight: 100 }],
            None,
            |px, _, s| (s.chars().count() as f32) * px * 0.55,
        )
        .unwrap();
        assert_eq!(rect_intersection_area(tlay_avoid_vol.rect, vol), 0);

        // 4. Short-lived auto-expiry without constant 250ms wakeups on live StudyApp
        let dir = std::env::temp_dir().join(format!("gnosis_toast_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clk = Box::new(DeterministicClock::new(1_760_000_900, 100));
        let mut app = StudyApp::open_with_size(&dir, clk, 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        app.display_timeout_mins = 5;
        assert_eq!(app.next_wake_timeout_ms(false), 5000);

        app.set_toast(long_msg);
        assert!(!app.has_active_hud_timer(), "toast must not trigger 250ms HUD timer polling");
        let wake_fresh = app.next_wake_timeout_ms(false);
        assert!(
            wake_fresh > 1000 && wake_fresh <= TOAST_DURATION.as_millis() as i32,
            "expected single expiry wakeup, got {wake_fresh}ms"
        );

        // Smoke-render long toast at 320x240 Large on AnkiReview and Overlay::Osk
        app.render_frame();
        app.osk = Some(crate::osk::OskState::new(
            "Wi-Fi Password",
            crate::osk::OskPurpose::WifiPassphrase { ssid: "Lab".into() },
            "secret123",
            true,
        ));
        app.overlay = Overlay::Osk;
        app.render_frame();
        app.overlay = Overlay::None;
        app.osk = None;

        // Near expiry wakes promptly
        app.toast_until = Some(Instant::now() + Duration::from_millis(120));
        let wake_soon = app.next_wake_timeout_ms(false);
        assert!(wake_soon >= 1 && wake_soon <= 130, "expected near-expiry wake, got {wake_soon}ms");

        // Past expiry dismisses toast cleanly and returns to idle 5000ms sleep
        app.toast_until = Some(Instant::now() - Duration::from_millis(10));
        assert!(app.tick_periodic(), "expired toast must mark frame dirty");
        assert!(app.toast.is_none());
        assert!(app.toast_until.is_none());
        assert_eq!(app.next_wake_timeout_ms(false), 5000);

        // ScreenOff suppresses toast wakeups
        app.display_state = DisplayPowerState::ScreenOff;
        app.set_toast("Background notice");
        assert_eq!(app.next_wake_timeout_ms(true), 5000);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decks_and_files_compact_responsive_layouts_and_windowing() {
        let mut tt = TrueTypeRenderer::load_default();
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (320, 320),
            (480, 320),
            (320, 480),
            (480, 480),
            (640, 480),
            (480, 640),
            (600, 600),
            (720, 720),
            (800, 600),
            (768, 1024),
            (1024, 768),
            (1280, 720),
        ];

        for &(w, h) in &viewports {
            let strip_bottom = if w < 520 || h < 360 { 30u32 } else { 52u32 };
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                // 1. Decks layout invariants
                let dlay = compute_decks_layout(w, h, scale);
                assert!(dlay.title_px >= 14.0, "decks title too small at {w}x{h} {scale:?}");
                assert!(dlay.row_px >= 11.5, "decks row too small at {w}x{h} {scale:?}");
                assert!(dlay.count_px >= 11.0 && dlay.col_hdr_px >= 11.0 && dlay.badge_px >= 11.0 && dlay.goal_px >= 11.0);
                assert!(dlay.title_y >= strip_bottom, "decks title overlaps top strip at {w}x{h}");
                assert!(dlay.title_y + dlay.title_lh.ceil() as u32 <= dlay.col_hdr_y);
                assert!(dlay.col_hdr_y + dlay.col_hdr_lh.ceil() as u32 <= dlay.list_y);
                assert!(dlay.max_visible >= 4, "decks visible rows too few at {w}x{h} {scale:?}: {}", dlay.max_visible);
                let last_row_bottom = dlay.list_y + (dlay.max_visible as u32 - 1) * dlay.row_step + dlay.row_h;
                assert!(last_row_bottom <= dlay.list_bottom, "decks rows overflow list_bottom at {w}x{h} {scale:?}");
                assert!(dlay.list_bottom < dlay.goal_y, "daily goal obscures decks rows at {w}x{h} {scale:?}");
                assert!(dlay.goal_y + dlay.goal_lh.ceil() as u32 <= dlay.bar_y);
                assert!(dlay.bar_y + dlay.bar_h <= h);

                // Non-colliding columns + focus-border clearance on rightmost count
                assert!(dlay.today_x + dlay.today_w + dlay.name_col_gap <= dlay.col_new_x);
                assert!(dlay.col_new_x + dlay.col_new_w + dlay.col_gap <= dlay.col_lrn_x);
                assert!(dlay.col_lrn_x + dlay.col_lrn_w + dlay.col_gap <= dlay.col_rev_x);
                let row_right = dlay.margin_x + dlay.avail_w;
                assert!(row_right <= w);
                assert!(
                    dlay.col_rev_x + dlay.col_rev_w + (FOCUS_STROKE_PX as u32) + 4 <= row_right,
                    "rightmost count touches focus border at {w}x{h} {scale:?}"
                );
                if w >= 640 {
                    assert!(
                        dlay.col_rev_x + dlay.col_rev_w + 14 <= row_right,
                        "expected >=14px right inner padding at {w}x{h} {scale:?}"
                    );
                }

                // Real font measurements fit column headings, counts, and daily goal without collisions
                assert!(tt.measure_text_width(dlay.col_hdr_px, 600, "Today") <= dlay.today_w as f32 + 0.5);
                assert!(tt.measure_text_width(dlay.col_hdr_px, 600, "New") <= dlay.col_new_w as f32 + 0.5);
                assert!(tt.measure_text_width(dlay.col_hdr_px, 600, "Learn") <= dlay.col_lrn_w as f32 + 0.5);
                assert!(tt.measure_text_width(dlay.col_hdr_px, 600, "Review") <= dlay.col_rev_w as f32 + 0.5);
                let cnt_w = tt.measure_text_width(dlay.count_px, 400, "999");
                assert!(cnt_w <= dlay.col_new_w as f32 + 0.5 && cnt_w <= dlay.col_lrn_w as f32 + 0.5 && cnt_w <= dlay.col_rev_w as f32 + 0.5);
                assert!(dlay.margin_x + dlay.goal_left_w < dlay.goal_right_x);
                assert!(tt.measure_text_width(dlay.goal_px, 400, "Daily goal") <= dlay.goal_left_w as f32 + 0.5);
                assert!(tt.measure_text_width(dlay.goal_px, 400, "120 of 200 reviews") <= dlay.goal_right_w as f32 + 0.5);

                // Nested deck names (levels 0..=3) retain clean width without colliding with New column
                for lvl in 0..=3u32 {
                    let (ix, nx, nw) = dlay.row_name_geometry(lvl);
                    assert!(ix >= dlay.margin_x + dlay.row_pad_left);
                    assert!(ix + dlay.icon_sz + dlay.icon_gap == nx);
                    assert!(nx + nw + dlay.name_col_gap <= dlay.col_new_x);
                    assert!(nw >= 40, "nested deck name too cramped at {w}x{h} lvl={lvl}: {nw}");
                    if w >= 320 {
                        assert!(nw >= 88, "nested deck name too cramped at {w}x{h} lvl={lvl}: {nw}");
                    }
                }

                // [Y] Actions · Sign in badge fits without colliding with Decks title
                let title_w = tt.measure_text_width(dlay.title_px, 600, "Decks").ceil() as u32;
                let full_badge_w = tt
                    .measure_text_width(dlay.badge_px, 400, "[Y] Actions · Sign in")
                    .ceil() as u32;
                let short_badge_w = tt
                    .measure_text_width(dlay.badge_px, 400, "[Y] Sign in")
                    .ceil() as u32;
                if w >= 320 {
                    let (ix_opt, bx, bw) = layout_decks_badge(
                        w,
                        dlay.margin_x,
                        title_w,
                        full_badge_w,
                        dlay.badge_icon_sz,
                        dlay.badge_icon_gap,
                    );
                    assert!(bw >= full_badge_w, "Decks sign-in badge clipped at {w}x{h} {scale:?}: bw={bw} < {full_badge_w}");
                    assert!(bx >= dlay.margin_x + title_w + 12);
                    if let Some(ix) = ix_opt {
                        assert!(ix >= dlay.margin_x + title_w + 12 && ix + dlay.badge_icon_sz <= bx);
                    }
                } else {
                    let (_, bx, bw) = layout_decks_badge(
                        w,
                        dlay.margin_x,
                        title_w,
                        short_badge_w,
                        dlay.badge_icon_sz,
                        dlay.badge_icon_gap,
                    );
                    assert!(bw >= short_badge_w, "Decks compact sign-in badge clipped at {w}x{h} {scale:?}");
                    assert!(bx >= dlay.margin_x + title_w + 12);
                }

                // 2. Files layout invariants (both without and with clipboard banner)
                for &has_clip in &[false, true] {
                    let flay = compute_files_layout(w, h, scale, has_clip);
                    assert!(flay.crumb_px >= 14.0 && flay.row_px >= 11.5 && flay.meta_px >= 11.0 && flay.foot_px >= 11.0);
                    assert!(flay.crumb_y >= strip_bottom, "files breadcrumb overlaps top strip at {w}x{h}");
                    if let Some(cr) = flay.clip_rect {
                        assert!(flay.crumb_y + flay.crumb_lh.ceil() as u32 <= cr.y);
                        assert!(cr.y + cr.h <= flay.list_y);
                    } else {
                        assert!(flay.crumb_y + flay.crumb_lh.ceil() as u32 <= flay.list_y);
                    }
                    assert!(flay.max_visible >= 4, "files visible rows too few at {w}x{h} {scale:?} clip={has_clip}: {}", flay.max_visible);
                    let f_last_bottom = flay.list_y + (flay.max_visible as u32 - 1) * flay.row_step + flay.row_h;
                    assert!(f_last_bottom <= flay.list_bottom);
                    assert!(flay.list_bottom < flay.foot_y, "files storage footer overlaps selection at {w}x{h} {scale:?} clip={has_clip}");
                    assert!(flay.foot_y + flay.foot_h <= h);

                    // Filename column, gap, unit/type label column, and focus-border clearance
                    assert!(flay.name_x + flay.name_w + flay.col_gap <= flay.right_x);
                    assert!(flay.name_w >= 100, "files name column too narrow at {w}x{h} {scale:?}: {}", flay.name_w);
                    let f_row_right = flay.margin_x + flay.avail_w;
                    assert!(f_row_right <= w);
                    assert!(
                        flay.right_x + flay.right_w + (FOCUS_STROKE_PX as u32) + 4 <= f_row_right,
                        "files right label touches focus border at {w}x{h} {scale:?}"
                    );
                    for lbl in ["Folder >", "999.9 MiB", "12.34 GiB", "512 KiB"] {
                        let lw = tt.measure_text_width(flay.meta_px, 400, lbl);
                        assert!(
                            lw <= flay.right_w as f32 + 0.5,
                            "files label '{lbl}' clipped at {w}x{h} {scale:?}: {lw:.1} > {}",
                            flay.right_w
                        );
                    }

                    // Non-colliding two-zone footer (storage + Y: Actions)
                    assert!(flay.foot_storage_x + flay.foot_storage_w + flay.foot_gap <= flay.foot_action_x);
                    assert!(flay.foot_action_x + flay.foot_action_w <= w);
                    let act_w = tt.measure_text_width(flay.foot_px, 400, "Y: Actions");
                    assert!(act_w <= flay.foot_action_w as f32 + 0.5, "Y: Actions clipped at {w}x{h} {scale:?}");
                    let st_lbl = format_files_storage_label(w, 12_340_000_000, 64_000_000_000, 51_660_000_000);
                    let st_w = tt.measure_text_width(flay.foot_px, 400, &st_lbl);
                    assert!(
                        st_w <= flay.foot_storage_w as f32 + 0.5,
                        "storage footer '{st_lbl}' clipped at {w}x{h} {scale:?}: {st_w:.1} > {}",
                        flay.foot_storage_w
                    );
                }
            }
        }

        // 3. Nested folder breadcrumb preserves active folder tail on compact width
        let short_crumb = fit_breadcrumb_text("Files / Inbox", 280.0, |s| tt.measure_text_width(16.0, 600, s));
        assert_eq!(short_crumb, "Files / Inbox");
        let deep_crumb = "Files / Courses / Medicine / Cardiology / Week_04";
        let fitted = fit_breadcrumb_text(deep_crumb, 180.0, |s| tt.measure_text_width(16.0, 600, s));
        assert!(fitted.starts_with("… / "), "expected tail-preserved breadcrumb, got '{fitted}'");
        assert!(fitted.contains("Week_04"), "active folder missing from '{fitted}'");
        assert!(tt.measure_text_width(16.0, 600, &fitted) <= 180.0 + 0.5);

        // 4. Shared visible window always keeps selected row visible even past last item
        for total in [1usize, 4, 10] {
            for max_vis in [1usize, 4, 5] {
                for raw_sel in [0usize, 3, 4, total.saturating_sub(1), total, total + 7] {
                    let clamped = raw_sel.min(total - 1);
                    let (start, end) = compute_visible_window(total, clamped, max_vis);
                    assert!(start <= clamped && clamped < end && end <= total);
                    assert_eq!(end - start, max_vis.min(total));
                }
            }
        }
    }

    #[test]
    fn decks_and_files_live_render_compact_large_and_oob_selection() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_decks_files_compact_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for &(w, h) in &[
            (320u32, 240u32),
            (480, 320),
            (240, 320),
            (640, 480),
            (1024, 768),
        ] {
            let clk = Box::new(DeterministicClock::new(1_760_001_000, 100));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = TextScale::Large;
            app.toast = None;
            app.toast_until = None;
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);

            // 1. Live Decks render with long nested names + OOB selected_deck_idx past last item
            app.activity = Activity::DeckSelect;
            app.cached_stats.reviews_today = 12;
            app.cached_stats.daily_goal = 20;
            app.deck_rows = (0..10u32)
                .map(|i| DeckRow {
                    deck_id: DeckId(100 + i as i64),
                    name: format!("Cardiovascular Hemodynamics & Arrhythmia Module {i:02}"),
                    full_name: format!("Med::Cardio::Sub::Module_{i:02}"),
                    level: i % 4,
                    has_children: i % 3 == 0,
                    collapsed: false,
                    new_count: 10 + i,
                    learn_count: 3 + (i % 5),
                    review_count: 100 + i * 7,
                })
                .collect();
            app.selected_deck_idx = 20; // strictly past last item
            app.render_frame();

            let dlay = compute_decks_layout(w, h, app.text_scale);
            let last_vis_y = dlay.list_y + (dlay.max_visible as u32 - 1) * dlay.row_step;
            let focused_rect = DirtyRect {
                x: dlay.margin_x,
                y: last_vis_y,
                w: dlay.avail_w,
                h: dlay.row_h,
            };
            assert!(
                app.fb.count_non_bg_pixels(focused_rect, pal.bg_canvas) > 40,
                "Decks clamped selected last row missing at {w}x{h}"
            );
            // Gap strip between list_bottom and Daily goal must stay pure canvas (zero overlap)
            let deck_gap_strip = DirtyRect {
                x: dlay.margin_x,
                y: dlay.list_bottom,
                w: dlay.avail_w,
                h: dlay.goal_y - dlay.list_bottom,
            };
            assert_eq!(
                app.fb.count_non_bg_pixels(deck_gap_strip, pal.bg_canvas),
                0,
                "Decks rows overlapped Daily goal at {w}x{h}"
            );
            let goal_rect = DirtyRect {
                x: dlay.margin_x,
                y: dlay.goal_y,
                w: dlay.avail_w,
                h: dlay.goal_lh.ceil() as u32,
            };
            assert!(
                app.fb.count_non_bg_pixels(goal_rect, pal.bg_canvas) > 10,
                "Decks daily goal missing at {w}x{h}"
            );
            // Right focus-border clearance strip between Review column and inset stroke on >=640
            if w >= 640 {
                let clear_x = dlay.col_rev_x + dlay.col_rev_w + 1;
                let border_x = dlay.margin_x + dlay.avail_w - (FOCUS_STROKE_PX as u32) - 1;
                let clear_rect = DirtyRect {
                    x: clear_x,
                    y: last_vis_y + 12,
                    w: border_x.saturating_sub(clear_x),
                    h: dlay.row_h.saturating_sub(24),
                };
                assert!(clear_rect.w >= 8 && clear_rect.h >= 16);
                assert_eq!(
                    app.fb.count_non_bg_pixels(clear_rect, pal.focus_fill),
                    0,
                    "Rightmost count leaked into focus-border padding at {w}x{h}"
                );
            }

            // 2. Live Files render with stale scroll_offset=0, OOB selected_idx past last item, and clipboard
            app.activity = Activity::Files;
            app.files.entries = (0..10usize)
                .map(|i| crate::files::FileEntry {
                    name: if i % 2 == 0 {
                        format!("Cardiology_Week_{i:02}_Folder")
                    } else {
                        format!("Hemodynamics_Lecture_{i:02}_Slides.pdf")
                    },
                    path: dir.join(format!("item_{i}")),
                    is_dir: i % 2 == 0,
                    size_bytes: match i % 4 {
                        0 => 0,
                        1 => 18_432,
                        2 => 4_500_000,
                        _ => 2_400_000_000,
                    },
                })
                .collect();
            app.files.scroll_offset = 0; // stale relative to compact max_visible
            app.files.selected_idx = 15; // strictly past last item

            for &with_clip in &[false, true] {
                app.files.clipboard = if with_clip {
                    Some(crate::files::ClipboardItem {
                        op: crate::files::ClipboardOp::Copy,
                        path: dir.join("item_1"),
                        name: "Hemodynamics_Lecture_01_Slides.pdf".into(),
                    })
                } else {
                    None
                };
                app.render_frame();

                let flay = compute_files_layout(w, h, app.text_scale, with_clip);
                let f_last_y = flay.list_y + (flay.max_visible as u32 - 1) * flay.row_step;
                let name_rect = DirtyRect {
                    x: flay.name_x,
                    y: f_last_y + 3,
                    w: flay.name_w,
                    h: flay.row_h.saturating_sub(6),
                };
                let right_rect = DirtyRect {
                    x: flay.right_x,
                    y: f_last_y + 3,
                    w: flay.right_w,
                    h: flay.row_h.saturating_sub(6),
                };
                assert!(
                    app.fb.count_non_bg_pixels(name_rect, pal.focus_fill) > 20,
                    "Files selected filename missing at {w}x{h} clip={with_clip}"
                );
                assert!(
                    app.fb.count_non_bg_pixels(right_rect, pal.focus_fill) > 10,
                    "Files right unit/type label missing at {w}x{h} clip={with_clip}"
                );
                let files_gap_strip = DirtyRect {
                    x: flay.margin_x,
                    y: flay.list_bottom,
                    w: flay.avail_w,
                    h: flay.foot_y - flay.list_bottom,
                };
                assert_eq!(
                    app.fb.count_non_bg_pixels(files_gap_strip, pal.bg_canvas),
                    0,
                    "Files selection overlapped storage footer at {w}x{h} clip={with_clip}"
                );
                let foot_act_rect = DirtyRect {
                    x: flay.foot_action_x,
                    y: flay.foot_y,
                    w: flay.foot_action_w,
                    h: flay.foot_h,
                };
                assert!(
                    app.fb.count_non_bg_pixels(foot_act_rect, pal.bg_canvas) > 8,
                    "Files footer Y: Actions missing at {w}x{h} clip={with_clip}"
                );
            }

            // Empty folder renders cleanly inside list bounds without panic
            app.files.clipboard = None;
            app.files.entries.clear();
            app.render_frame();

            let _ = app.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_wrapped_text_tables_list_cache_and_responsive_layouts() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_reader_e2e_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Books", "Notes", "Inbox"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }

        // 1. Uppercase .TSV with 5 columns (tests case-insensitive TSV + horizontal col traversal)
        let mut tsv = String::from("C1\tC2\tC3\tC4\tC5\n");
        for r in 1..=12 {
            tsv.push_str(&format!("a{r}\tb{r}\tc{r}\td{r}\tENDCOL_{r}\n"));
        }
        std::fs::write(dir.join("Books/table.TSV"), tsv).unwrap();

        // 2. rows.csv with header + 2001 rows
        let mut csv = String::from("Idx,Marker\n");
        for r in 1..=2001 {
            csv.push_str(&format!("{r},ROW_{r}_OK\n"));
        }
        std::fs::write(dir.join("Books/rows.csv"), csv).unwrap();

        // 3. test.txt with 5002 lines
        let mut txt = String::new();
        for l in 1..=5002 {
            txt.push_str(&format!("Line {l} study note\n"));
        }
        std::fs::write(dir.join("Notes/test.txt"), txt).unwrap();

        // 4. paragraph.md single logical line with indentation, spaces, unbroken Unicode, and final marker
        let para = format!(
            "    Cardiology   summary: {} 日本語テスト文字列すごく長い単語🧬🔬🚀 PARA_FINAL_MARKER",
            "ventricular depolarization and repolarization ".repeat(24)
        );
        std::fs::write(dir.join("Notes/paragraph.md"), &para).unwrap();

        // Extra files to exercise Reader list scrolling on 320x240
        for i in 0..8 {
            std::fs::write(dir.join(format!("Notes/z_extra_{i:02}.txt")), format!("Extra {i}\n")).unwrap();
        }

        // Verify responsive ReaderLayout invariants from 240x320 & 320x240 through 1280 & portrait
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (320, 480),
            (640, 480),
            (480, 800),
            (720, 1280),
            (768, 1024),
            (800, 600),
            (1024, 768),
            (1280, 720),
            (1280, 800),
        ];
        for &(w, h) in &viewports {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                let lay = compute_reader_layout(w, h, scale);
                assert!(lay.margin_x + lay.avail_w <= w, "avail_w clips at {w}x{h} {scale:?}");
                assert!(lay.hdr_y + lay.hdr_h <= lay.panel.y, "header overlaps panel at {w}x{h} {scale:?}");
                assert!(lay.panel.x + lay.panel.w <= w, "panel clips right at {w}x{h} {scale:?}");
                assert!(lay.panel.y + lay.panel.h <= lay.foot_y, "panel overlaps footer at {w}x{h} {scale:?}");
                assert!(lay.foot_y + lay.foot_h <= h, "footer clips bottom at {w}x{h} {scale:?}");
                assert!(lay.inner_x + lay.inner_w <= lay.panel.x + lay.panel.w);
                assert!(lay.doc_hdr_y + lay.doc_hdr_h <= lay.body_y);
                assert!(lay.table_hdr_y + lay.table_hdr_h <= lay.table_rows_y);
                assert!(lay.visible_text_lines >= 1, "no text lines fit at {w}x{h} {scale:?}");
                assert!(lay.visible_table_rows >= 1, "no table rows fit at {w}x{h} {scale:?}");
                assert!(lay.max_visible_table_cols >= 1, "no table cols fit at {w}x{h} {scale:?}");
                assert!(lay.visible_list_rows >= 1, "no list rows fit at {w}x{h} {scale:?}");
            }
        }

        let clock = Box::new(DeterministicClock::new(1_760_001_000, 100));
        let mut app = StudyApp::open_with_size(&dir, clock, 320, 240).unwrap();
        app.transition_activity(Activity::Reader);
        app.reader_lib.refresh();
        assert!(app.reader_lib.entries.len() >= 12);

        // Reader list scrolling keeps focus visible at bottom
        let list_vis = app.reader_layout().visible_list_rows;
        for _ in 0..app.reader_lib.entries.len() {
            app.handle_action(AppAction::NavDown);
        }
        assert_eq!(app.reader_lib.selected_idx, app.reader_lib.entries.len() - 1);
        assert!(app.reader_lib.selected_idx >= app.reader_lib.list_scroll_idx);
        assert!(app.reader_lib.selected_idx < app.reader_lib.list_scroll_idx + list_vis);

        // Open paragraph.md: verify wrapped scrolling reaches PARA_FINAL_MARKER with 1 wrap build
        app.reader_lib.selected_idx = app
            .reader_lib
            .entries
            .iter()
            .position(|e| e.title == "paragraph.md")
            .unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        let rebuilds_after_open = app.reader_lib.text_wrap_rebuilds;
        assert_eq!(rebuilds_after_open, 1, "expected exactly 1 wrap build on open+render");
        let total_wrapped = app.reader_lib.text_wrap_cache.as_ref().unwrap().spans.len();
        assert!(total_wrapped > 10, "long paragraph must wrap into many visual lines, got {total_wrapped}");

        // Scroll through the entire paragraph without triggering any re-layout
        for _ in 0..40 {
            app.handle_action(AppAction::Grade(StudyGrade::Easy));
        }
        assert_eq!(
            app.reader_lib.text_wrap_rebuilds, rebuilds_after_open,
            "scrolling and re-rendering must not re-layout document each frame"
        );
        let vis_at_end = app.reader_visible_text_lines();
        assert!(
            vis_at_end.iter().any(|l| l.contains("PARA_FINAL_MARKER")),
            "final marker must be visible at bottom of wrapped paragraph, saw: {vis_at_end:?}"
        );
        // Changing text scale updates wrap cache once
        app.handle_action(AppAction::CycleTextScale);
        assert_eq!(app.reader_lib.text_wrap_rebuilds, rebuilds_after_open + 1);
        app.handle_action(AppAction::NavUp);
        assert_eq!(app.reader_lib.text_wrap_rebuilds, rebuilds_after_open + 1);
        app.handle_action(AppAction::Back);
        assert!(app.reader_lib.active.is_none());

        // Open table.TSV: verify 5 columns and horizontal + vertical traversal on 320x240
        app.reader_lib.selected_idx = app
            .reader_lib
            .entries
            .iter()
            .position(|e| e.title == "table.TSV")
            .unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        for _ in 0..4 {
            app.handle_action(AppAction::NavRight);
        }
        app.handle_action(AppAction::NavDown);
        let cell_out = app.handle_action(AppAction::Confirm);
        assert_eq!(cell_out.message, "ENDCOL_2");
        assert!(app.reader_lib.table_col_scroll > 0, "horizontal scroll must keep col 4 visible");
        app.handle_action(AppAction::Back);

        // Open rows.csv: verify 2001st row is reachable and expandable
        app.reader_lib.selected_idx = app
            .reader_lib
            .entries
            .iter()
            .position(|e| e.title == "rows.csv")
            .unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        if let Some(crate::study_modules_ui::ActiveReaderDoc::Table { doc, row_idx, col_idx, .. }) =
            app.reader_lib.active.as_mut()
        {
            assert_eq!(doc.rows.len(), 2001);
            *row_idx = 2000;
            *col_idx = 1;
        }
        let last_row_out = app.handle_action(AppAction::Confirm);
        assert_eq!(last_row_out.message, "ROW_2001_OK");
        app.handle_action(AppAction::Back);

        // Open test.txt: verify line 5002 is preserved and reachable
        app.reader_lib.selected_idx = app
            .reader_lib
            .entries
            .iter()
            .position(|e| e.title == "test.txt")
            .unwrap();
        assert!(app.handle_action(AppAction::Confirm).ok);
        if let Some(crate::study_modules_ui::ActiveReaderDoc::Text { lines, scroll_line, .. }) =
            app.reader_lib.active.as_mut()
        {
            assert_eq!(lines.len(), 5002);
            *scroll_line = usize::MAX;
        }
        app.render_frame();
        let tail_lines = app.reader_visible_text_lines();
        assert!(
            tail_lines.iter().any(|l| l.contains("Line 5002")),
            "line 5002 must be visible at bottom, saw: {tail_lines:?}"
        );
        app.handle_action(AppAction::Back);
        let _ = app.close();

        // Smoke-render Reader list, wrapped Text, and Table across portrait & wide viewports at Large
        for &(w, h) in &[(320u32, 240u32), (240, 320), (720, 1280), (1280, 800)] {
            let clk = Box::new(DeterministicClock::new(1_760_001_100, 100));
            let mut rapp = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            rapp.text_scale = TextScale::Large;
            rapp.transition_activity(Activity::Reader);
            rapp.reader_lib.refresh();
            rapp.render_frame();

            rapp.reader_lib.selected_idx = rapp
                .reader_lib
                .entries
                .iter()
                .position(|e| e.title == "paragraph.md")
                .unwrap();
            assert!(rapp.handle_action(AppAction::Confirm).ok);
            rapp.handle_action(AppAction::NavDown);
            rapp.handle_action(AppAction::Back);

            rapp.reader_lib.selected_idx = rapp
                .reader_lib
                .entries
                .iter()
                .position(|e| e.title == "table.TSV")
                .unwrap();
            assert!(rapp.handle_action(AppAction::Confirm).ok);
            rapp.handle_action(AppAction::NavRight);
            rapp.handle_action(AppAction::NavDown);
            let _ = rapp.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn player_actions_and_help_modal_layout_labels_and_toast_regressions() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::process::Command;

        let mut tt = TrueTypeRenderer::load_default();
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (480, 800),
            (640, 480),
            (1024, 768),
            (1280, 720),
        ];

        // 1. Footer labels are accurate (never say Resume while paused)
        assert!(!player_actions_footer_text(true).contains("Resume"));
        assert!(!player_actions_footer_text(false).contains("Resume"));
        assert!(player_actions_footer_text(true).contains("B Close"));
        assert!(player_actions_footer_text(false).contains("B Close"));

        // 2. PlayerActions & Help layout invariants across viewports and text scales
        let active_help = controls_help_lines(true);
        let generic_help = controls_help_lines(false);
        assert!(active_help.join("\n").contains("1.25x"));
        assert!(active_help.join("\n").contains("0.5-3x"));

        for &(w, h) in &viewports {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                let play = compute_player_actions_layout(w, h, scale, 9, true);
                assert!(play.panel.x + play.panel.w <= w && play.panel.y + play.panel.h <= h);
                assert!(
                    play.title_y + (play.title_lh.ceil() as u32) < play.sub_y,
                    "PlayerActions title overlaps subtitle at {w}x{h} {scale:?}"
                );
                assert!(
                    play.sub_y + (play.sub_lh.ceil() as u32) < play.list_y,
                    "PlayerActions subtitle overlaps list at {w}x{h} {scale:?}"
                );
                let last_row_bot =
                    play.list_y + (play.max_vis as u32 - 1) * play.row_step + play.row_h;
                assert!(
                    last_row_bot < play.foot_y,
                    "PlayerActions list overlaps footer at {w}x{h} {scale:?}"
                );
                assert!(play.foot_y + play.val_lh.ceil() as u32 <= play.panel.y + play.panel.h);

                for &(is_active, title, lines) in &[
                    (true, "Controls Help (Player Active)", active_help),
                    (false, "Controls Help (Current Layout)", generic_help),
                ] {
                    let hlay = compute_help_modal_layout(w, h, scale, title, lines, |px, wt, s| {
                        tt.measure_text_width(px, wt, s)
                    });
                    assert!(hlay.panel.x + hlay.panel.w <= w && hlay.panel.y + hlay.panel.h <= h);
                    assert!(hlay.title_y + (hlay.title_lh.ceil() as u32) < hlay.body_y);
                    assert!(hlay.line_step >= hlay.line_lh.ceil() as u32);
                    assert!(hlay.body_y + (hlay.max_vis as u32) * hlay.line_step <= hlay.foot_y);
                    assert!(
                        hlay.foot_y + hlay.foot_lh.ceil() as u32 <= hlay.panel.y + hlay.panel.h
                    );
                    if is_active {
                        assert!(
                            hlay.max_vis >= lines.len(),
                            "active Help clipped rows at {w}x{h} {scale:?}: {} < {}",
                            hlay.max_vis,
                            lines.len()
                        );
                    }
                    if is_active || w >= 320 {
                        for line in lines {
                            assert_eq!(
                                tt.ellipsize_to_width(
                                    hlay.text_w as f32,
                                    hlay.line_px,
                                    400,
                                    line
                                ),
                                *line,
                                "Help line truncated at {w}x{h} {scale:?} active={is_active}: {line}"
                            );
                        }
                    }
                }
            }
        }

        // 3. Live render separation (1024x768 Default & 320x240 Large), Stop value, and no redundant speed toast
        let dir = std::env::temp_dir().join(format!(
            "gnosis_player_ui_regress_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sock = std::env::temp_dir().join(format!(
            "gnosis_player_ui_regress_{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
                let Ok(mut writer) = conn.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(conn);
                let mut line = String::new();
                let mut stop_srv = false;
                if reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let trimmed = line.trim();
                    if trimmed == "__stop__" || trimmed.contains("\"quit\"") {
                        stop_srv = true;
                    } else if !trimmed.contains("show-text") {
                        let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                        let _ = writer.flush();
                    }
                }
                if stop_srv {
                    break;
                }
            }
        });

        for &(w, h, scale) in &[
            (1024u32, 768u32, TextScale::Default),
            (320u32, 240u32, TextScale::Large),
        ] {
            let clk = Box::new(DeterministicClock::new(1_760_002_000, 100));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = scale;
            app.activity = Activity::YouTube;
            app.youtube.player.title = "Diagnostic Clip".into();
            app.youtube.player.audio_only = false;
            app.youtube.player.snapshot.running = true;
            app.youtube.player.snapshot.paused = true;
            app.youtube.player.snapshot.time_pos_secs = 0.0;
            app.youtube.player.snapshot.duration_secs = 120.0;
            app.youtube.player.snapshot.speed = 1.0;
            app.overlay = Overlay::PlayerActions;
            app.overlay_idx = 0;

            let items = app.player_actions_items();
            let stop_row = items.iter().find(|r| r.kind == PlayerActionKind::Stop).unwrap();
            assert_eq!(stop_row.value, "A", "Stop value must not claim B stops");

            app.render_frame();
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
            let lay = compute_player_actions_layout(w, h, scale, items.len(), true);
            let title_bot = lay.title_y + lay.title_lh.ceil() as u32;
            let gap_strip = DirtyRect {
                x: lay.hdr_x,
                y: title_bot,
                w: lay.hdr_w,
                h: lay.sub_y - title_bot,
            };
            assert_eq!(
                app.fb.count_non_bg_pixels(gap_strip, pal.bg_elevated),
                0,
                "PlayerActions title overlapped status subtitle at {w}x{h} {scale:?}"
            );

            // Verify any toast during PlayerActions at 320x240 avoids covering the title/status header
            let (avoid, cap) = app.collect_toast_avoid_rects(None, None);
            let tlay = compute_toast_layout(
                w,
                h,
                scale,
                "Playback control rejected",
                &avoid,
                cap,
                |px, wt, s| app.tt.measure_text_width(px, wt, s),
            )
            .expect("toast layout");
            let hdr_rect = DirtyRect {
                x: lay.panel.x,
                y: lay.panel.y,
                w: lay.panel.w,
                h: lay.list_y - lay.panel.y,
            };
            assert_eq!(
                rect_intersection_area(tlay.rect, hdr_rect),
                0,
                "toast obscured PlayerActions header at {w}x{h} {scale:?}"
            );

            if w == 320 {
                let child = Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap();
                app.youtube.player.attach_mock_ipc_for_test(child, sock.clone());
                let out = app.handle_action_deferred(AppAction::NavRight);
                assert!(out.ok);
                assert!((app.youtube.player.snapshot.speed - 1.25).abs() < 0.01);
                assert!(
                    app.toast.is_none(),
                    "speed step inside PlayerActions must not emit redundant toast: {:?}",
                    app.toast
                );
                let out_cycle = app.handle_action_deferred(AppAction::Confirm);
                assert!(out_cycle.ok);
                assert!((app.youtube.player.snapshot.speed - 1.5).abs() < 0.01);
                assert!(app.toast.is_none());
            }

            let _ = app.close();
        }

        if let Ok(mut s) = UnixStream::connect(&sock) {
            let _ = s.write_all(b"__stop__\n");
        }
        let _ = srv.join();
        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn destructive_confirm_layout_and_copy_no_clipping_across_viewports_and_scales() {
        let mut tt = TrueTypeRenderer::load_default();
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (320, 480),
            (640, 480),
            (480, 640),
            (800, 480),
            (480, 800),
            (800, 600),
            (720, 1280),
            (768, 1024),
            (1024, 768),
            (1280, 800),
        ];
        let scales = [TextScale::Small, TextScale::Default, TextScale::Large];

        let specs = [
            DestructiveConfirmSpec {
                title: "Reset deck progress?".into(),
                target_prefix: "Deck: ".into(),
                target_value: "Medicine::Year2::Cardiology::Arrhythmias::Block04_Final".into(),
                consequence: "Resets this deck & subdecks to New. Clears FSRS memory, intervals, and reps.".into(),
                cancel_label: "Cancel (keep progress)".into(),
                confirm_prefix: "Reset progress to New".into(),
                confirm_value: None,
                confirm_suffix: String::new(),
                cancel_icon: None,
                confirm_icon: None,
                destructive_error: false,
            },
            DestructiveConfirmSpec {
                title: "Forget Wi-Fi network?".into(),
                target_prefix: "Network: ".into(),
                target_value: "University_Campus_Student_Dorm_North_5G".into(),
                consequence: "Removes saved password for this network only. Re-enter password to reconnect.".into(),
                cancel_label: "Cancel (keep network)".into(),
                confirm_prefix: "Forget '".into(),
                confirm_value: Some("University_Campus_Student_Dorm_North_5G".into()),
                confirm_suffix: "'".into(),
                cancel_icon: Some("close"),
                confirm_icon: Some("trash"),
                destructive_error: true,
            },
            DestructiveConfirmSpec {
                title: "Forget all saved Wi-Fi?".into(),
                target_prefix: "All 3 saved: ".into(),
                target_value: "Campus_North_5G, Library_Study_2G, Dorm_Room_402_5G".into(),
                consequence: "Removes all 3 saved Wi-Fi passwords and disconnects. Re-enter to reconnect.".into(),
                cancel_label: "Cancel (keep all saved)".into(),
                confirm_prefix: "Forget all 3 networks".into(),
                confirm_value: None,
                confirm_suffix: String::new(),
                cancel_icon: Some("close"),
                confirm_icon: Some("trash"),
                destructive_error: true,
            },
            DestructiveConfirmSpec {
                title: "Delete file?".into(),
                target_prefix: "File: ".into(),
                target_value: "Lecture_2026_Cardiology_Arrhythmias_Notes_v2.pdf".into(),
                consequence: "Permanently deletes this file from storage. Cannot be undone.".into(),
                cancel_label: "Cancel (keep file)".into(),
                confirm_prefix: "Delete file permanently".into(),
                confirm_value: None,
                confirm_suffix: String::new(),
                cancel_icon: Some("close"),
                confirm_icon: Some("trash"),
                destructive_error: true,
            },
            DestructiveConfirmSpec {
                title: "Delete folder?".into(),
                target_prefix: "Folder: ".into(),
                target_value: "Cardiology_2026_Spring_Lectures_Block03".into(),
                consequence: "Permanently deletes this folder and all contents. Cannot be undone.".into(),
                cancel_label: "Cancel (keep folder)".into(),
                confirm_prefix: "Delete folder permanently".into(),
                confirm_value: None,
                confirm_suffix: String::new(),
                cancel_icon: Some("close"),
                confirm_icon: Some("trash"),
                destructive_error: true,
            },
        ];

        for &(w, h) in &viewports {
            for &scale in &scales {
                let lay = compute_destructive_confirm_layout(w, h, scale);
                assert!(lay.panel.x + lay.panel.w <= w, "panel x overflow at {w}x{h} {scale:?}");
                assert!(lay.panel.y + lay.panel.h <= h, "panel y overflow at {w}x{h} {scale:?}");
                assert!(lay.title_y >= lay.panel.y);
                assert!(lay.title_y + lay.title_h <= lay.target_y, "title overlaps target at {w}x{h} {scale:?}");
                assert!(lay.target_y + lay.target_h <= lay.conseq_y, "target overlaps consequences at {w}x{h} {scale:?}");
                assert!(lay.conseq_y + lay.conseq_h <= lay.row0_rect.y, "consequences overlap row0 at {w}x{h} {scale:?}");
                assert!(lay.row0_rect.y + lay.row0_rect.h <= lay.row1_rect.y, "row0 overlaps row1 at {w}x{h} {scale:?}");
                assert!(lay.row1_rect.y + lay.row1_rect.h <= lay.foot_y, "row1 overlaps footer at {w}x{h} {scale:?}");
                assert!(lay.foot_y + lay.foot_h <= lay.panel.y + lay.panel.h, "footer clips at {w}x{h} {scale:?}");
                assert!(lay.row0_rect.x >= lay.panel.x);
                assert!(lay.row0_rect.x + lay.row0_rect.w <= lay.panel.x + lay.panel.w);
                assert!(lay.row0_rect.h >= lay.row_lh.ceil() as u32);
                assert!(lay.row1_rect.h >= lay.row_lh.ceil() as u32);
                assert!(lay.row0_rect.h >= lay.icon_sz);
                assert!(lay.conseq_h >= (lay.body_lh.ceil() as u32) * 2, "consequences cramped at {w}x{h} {scale:?}");

                for spec in &specs {
                    let view = build_destructive_confirm_view(spec, &lay, |px, wt, s| {
                        tt.measure_text_width(px, wt, s)
                    });
                    let title_w = tt.measure_text_width(lay.title_px, 600, &view.title);
                    assert!(
                        title_w <= lay.inner_w as f32 + 0.5,
                        "title '{}' ({title_w}px) overflows inner_w {} at {w}x{h} {scale:?}",
                        view.title,
                        lay.inner_w
                    );
                    let target_w = tt.measure_text_width(lay.target_px, 600, &view.target_line);
                    assert!(
                        target_w <= lay.inner_w as f32 + 0.5,
                        "target '{}' ({target_w}px) overflows inner_w {} at {w}x{h} {scale:?}",
                        view.target_line,
                        lay.inner_w
                    );

                    assert!(!view.consequence_lines.is_empty());
                    assert_eq!(
                        view.consequence_lines.join(" "),
                        spec.consequence,
                        "consequence text lost or ellipsized for '{}' at {w}x{h} {scale:?}: {:?}",
                        spec.title,
                        view.consequence_lines
                    );
                    let conseq_used_h = (view.consequence_lines.len() as u32) * (lay.body_lh.ceil() as u32);
                    assert!(
                        conseq_used_h <= lay.conseq_h,
                        "consequence lines ({} lines, {conseq_used_h}px) clip conseq_h {} for '{}' at {w}x{h} {scale:?}",
                        view.consequence_lines.len(),
                        lay.conseq_h,
                        spec.title
                    );
                    for line in &view.consequence_lines {
                        let lw = tt.measure_text_width(lay.body_px, 400, line);
                        assert!(
                            lw <= lay.inner_w as f32 + 0.5,
                            "consequence line '{line}' ({lw}px) overflows inner_w {} at {w}x{h} {scale:?}",
                            lay.inner_w
                        );
                    }

                    assert!(view.cancel_label.starts_with("Cancel"));
                    let cancel_w = tt.measure_text_width(lay.row_px, 500, &view.cancel_label);
                    assert!(
                        cancel_w <= lay.row_text_width(view.cancel_icon.is_some()) + 0.5,
                        "cancel '{}' ({cancel_w}px) overflows row at {w}x{h} {scale:?}",
                        view.cancel_label
                    );
                    let confirm_w = tt.measure_text_width(lay.row_px, 500, &view.confirm_label);
                    assert!(
                        confirm_w <= lay.row_text_width(view.confirm_icon.is_some()) + 0.5,
                        "confirm '{}' ({confirm_w}px) overflows row at {w}x{h} {scale:?}",
                        view.confirm_label
                    );

                    assert!(view.footer.contains("B Back"));
                    let foot_w = tt.measure_text_width(lay.foot_px, 400, &view.footer);
                    assert!(
                        foot_w <= lay.inner_w as f32 + 0.5,
                        "footer '{}' ({foot_w}px) overflows inner_w {} at {w}x{h} {scale:?}",
                        view.footer,
                        lay.inner_w
                    );
                }
            }
        }
    }

    #[test]
    fn destructive_confirm_preserves_unique_head_tail_and_distinct_targets() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_destructive_targets_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Notes")).unwrap();
        let file_v1 = "Lecture_2026_Cardiology_Arrhythmias_Notes_v1.pdf";
        let file_v2 = "Lecture_2026_Cardiology_Arrhythmias_Notes_v2.pdf";
        let head_a = "Cardio_2026_Final_Review_Archive_Notes.pdf";
        let head_b = "Neuro__2026_Final_Review_Archive_Notes.pdf";
        std::fs::write(dir.join("Notes").join(file_v1), "v1").unwrap();
        std::fs::write(dir.join("Notes").join(file_v2), "v2").unwrap();
        std::fs::write(dir.join("Notes").join(head_a), "a").unwrap();
        std::fs::write(dir.join("Notes").join(head_b), "b").unwrap();
        std::fs::create_dir_all(dir.join("Notes/Archive")).unwrap();

        let clock = Box::new(DeterministicClock::new(1_760_002_000, 100));
        let mut app = StudyApp::open_with_size(&dir, clock, 320, 240).unwrap();
        app.text_scale = TextScale::Large;

        let build_for = |app: &mut StudyApp, w: u32, h: u32| -> DestructiveConfirmView {
            let spec = app.destructive_confirm_spec().expect("destructive spec");
            let lay = compute_destructive_confirm_layout(w, h, app.text_scale);
            let tt = &mut app.tt;
            build_destructive_confirm_view(&spec, &lay, |px, wt, s| tt.measure_text_width(px, wt, s))
        };

        // 1. 1024x768 ResetDeckConfirm must not ellipsize "Clears FSRS memory..." and normalizes U+001F
        app.overlay = Overlay::ResetDeckConfirm;
        app.pending_reset_deck = Some((
            DeckId(10),
            "Medical\u{001f}Year2\u{001f}Cardiology\u{001f}Arrhythmias".into(),
        ));
        let reset_xga = build_for(&mut app, 1024, 768);
        assert_eq!(reset_xga.target_line, "Deck: Medical::Year2::Cardiology::Arrhythmias");
        let reset_conseq_xga = reset_xga.consequence_lines.join(" ");
        assert!(reset_conseq_xga.contains("Clears FSRS memory, intervals, and reps."));
        assert!(!reset_conseq_xga.contains('…'));

        // 2. Long decks differing only at tail stay distinct with head & tail at 320x240 and 240x320 Large
        for &(w, h) in &[(320u32, 240u32), (240u32, 320u32)] {
            app.overlay = Overlay::ResetDeckConfirm;
            app.pending_reset_deck = Some((
                DeckId(11),
                "Medicine::Year2::Cardiology::Arrhythmias_Block01_Valves".into(),
            ));
            let d1 = build_for(&mut app, w, h);
            app.pending_reset_deck = Some((
                DeckId(12),
                "Medicine::Year2::Cardiology::Arrhythmias_Block02_Rhythm".into(),
            ));
            let d2 = build_for(&mut app, w, h);
            assert_ne!(d1.target_line, d2.target_line, "long decks must remain distinct at {w}x{h}");
            assert!(d1.target_line.starts_with("Deck: Med") && d1.target_line.ends_with("Valves"));
            assert!(d2.target_line.starts_with("Deck: Med") && d2.target_line.ends_with("Rhythm"));
            assert!(d1.consequence_lines.join(" ").contains("Clears FSRS memory, intervals, and reps."));

            // 3. Long files differing at tail OR at head stay distinct with head & tail preserved
            app.overlay = Overlay::DeleteConfirm;
            app.files.current_dir = std::fs::canonicalize(dir.join("Notes")).unwrap();
            app.files.refresh();
            app.files.selected_idx = app.files.entries.iter().position(|e| e.name == file_v1).unwrap();
            let fv1 = build_for(&mut app, w, h);
            app.files.selected_idx = app.files.entries.iter().position(|e| e.name == file_v2).unwrap();
            let fv2 = build_for(&mut app, w, h);
            assert_ne!(fv1.target_line, fv2.target_line, "long files differing at tail must stay distinct at {w}x{h}");
            assert!(fv1.target_line.starts_with("File: Lec") && fv1.target_line.ends_with("v1.pdf"));
            assert!(fv2.target_line.starts_with("File: Lec") && fv2.target_line.ends_with("v2.pdf"));

            app.files.selected_idx = app.files.entries.iter().position(|e| e.name == head_a).unwrap();
            let fa = build_for(&mut app, w, h);
            app.files.selected_idx = app.files.entries.iter().position(|e| e.name == head_b).unwrap();
            let fb = build_for(&mut app, w, h);
            assert_ne!(fa.target_line, fb.target_line, "long files differing at head must stay distinct at {w}x{h}");
            assert!(fa.target_line.starts_with("File: Car") && fa.target_line.ends_with(".pdf"));
            assert!(fb.target_line.starts_with("File: Neu") && fb.target_line.ends_with(".pdf"));

            // Folder vs file scope clearly distinguished
            app.files.selected_idx = app.files.entries.iter().position(|e| e.is_dir && e.name == "Archive").unwrap();
            let fdir = build_for(&mut app, w, h);
            assert_eq!(fdir.title, "Delete folder?");
            assert_eq!(fdir.target_line, "Folder: Archive");
            assert!(fdir.consequence_lines.join(" ").contains("folder and all contents"));
            assert_ne!(fdir.title, fv1.title);
            assert_ne!(fdir.confirm_label, fv1.confirm_label);

            // 4. Wi-Fi single (long SSIDs differing at tail) vs ALL saved networks clearly distinct
            app.overlay = Overlay::ForgetWifiConfirm;
            app.pending_forget_wifi = Some(WifiForgetTarget::Single(
                "University_Campus_Student_Dorm_North_5G".into(),
            ));
            let w5 = build_for(&mut app, w, h);
            app.pending_forget_wifi = Some(WifiForgetTarget::Single(
                "University_Campus_Student_Dorm_North_2G".into(),
            ));
            let w2 = build_for(&mut app, w, h);
            assert_ne!(w5.target_line, w2.target_line, "long SSIDs must stay distinct at {w}x{h}");
            assert_ne!(w5.confirm_label, w2.confirm_label, "confirm button SSIDs must stay distinct at {w}x{h}");
            assert!(w5.target_line.starts_with("Network: Uni") && w5.target_line.ends_with("5G"));
            assert!(w2.target_line.starts_with("Network: Uni") && w2.target_line.ends_with("2G"));
            assert!(w5.confirm_label.starts_with("Forget '") && w5.confirm_label.ends_with("5G'"));
            assert!(w2.confirm_label.starts_with("Forget '") && w2.confirm_label.ends_with("2G'"));

            app.pending_forget_wifi = Some(WifiForgetTarget::All(vec![
                "University_Campus_Student_Dorm_North_5G".into(),
                "Library_Study_Floor_3".into(),
            ]));
            let wall = build_for(&mut app, w, h);
            assert_ne!(w5.title, wall.title, "single vs all Wi-Fi titles must differ");
            assert_ne!(w5.target_line, wall.target_line, "single vs all Wi-Fi targets must differ");
            assert_ne!(w5.confirm_label, wall.confirm_label, "single vs all Wi-Fi confirm buttons must differ");
            assert!(wall.target_line.starts_with("All 2 saved: "));
            assert!(wall.consequence_lines.join(" ").contains("all 2 saved"));
            assert!(w5.consequence_lines.join(" ").contains("this network only"));
        }

        // 5. Multi-byte Unicode target middle-ellipsizes safely without panicking
        let uni = format_framed_middle_ellipsis(
            "Deck: ",
            "解剖学::神経系::第03回_最終試験_β版_2026",
            "",
            140.0,
            &mut |s| s.chars().count() as f32 * 8.0,
        );
        assert!(uni.starts_with("Deck: 解"));
        assert!(uni.ends_with("2026"));
        assert!(uni.contains('…'));
        let uni_tt = format_framed_middle_ellipsis(
            "Deck: ",
            "αβγ_Cardiology_Arrhythmias_Long_Medical_Topic_μV_2026",
            "",
            140.0,
            &mut |s| app.tt.measure_text_width(12.5, 600, s),
        );
        assert!(uni_tt.starts_with("Deck: αβ"));
        assert!(uni_tt.ends_with("2026"));
        assert!(uni_tt.contains('…'));

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn destructive_confirm_live_render_smoke_across_scales_and_orientations() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_destructive_render_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Notes/Old_Semester_Folder_2026")).unwrap();
        let long_file = "Lecture_2026_Cardiology_Arrhythmias_Notes_v2.pdf";
        std::fs::write(dir.join("Notes").join(long_file), "study notes").unwrap();

        let cases = [
            (320u32, 240u32, TextScale::Small),
            (320, 240, TextScale::Default),
            (320, 240, TextScale::Large),
            (240, 320, TextScale::Large),
            (1024, 768, TextScale::Large),
            (720, 1280, TextScale::Large),
        ];
        for &(w, h, scale) in &cases {
            let clk = Box::new(DeterministicClock::new(1_760_002_500, 100));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = scale;
            app.toast = None;
            app.toast_until = None;
            app.files.current_dir = std::fs::canonicalize(dir.join("Notes")).unwrap();
            app.files.refresh();
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
            let lay = compute_destructive_confirm_layout(w, h, app.text_scale);

            let assert_all_regions_visible = |app: &mut StudyApp, tag: &str| {
                app.overlay_idx = 0; // Cancel-first default
                app.render_frame();
                let title_r = DirtyRect { x: lay.panel.x + lay.pad, y: lay.title_y, w: lay.inner_w, h: lay.title_h };
                let target_r = DirtyRect { x: lay.panel.x + lay.pad, y: lay.target_y, w: lay.inner_w, h: lay.target_h };
                let conseq_r = DirtyRect { x: lay.panel.x + lay.pad, y: lay.conseq_y, w: lay.inner_w, h: lay.conseq_h };
                let foot_r = DirtyRect { x: lay.panel.x + lay.pad, y: lay.foot_y, w: lay.inner_w, h: lay.foot_h };
                assert!(app.fb.count_non_bg_pixels(title_r, pal.bg_elevated) > 0, "{tag} title blank at {w}x{h}");
                assert!(app.fb.count_non_bg_pixels(target_r, pal.bg_elevated) > 0, "{tag} target blank at {w}x{h}");
                assert!(app.fb.count_non_bg_pixels(conseq_r, pal.bg_elevated) > 0, "{tag} consequences blank at {w}x{h}");
                let row0_focused = app.fb.count_non_bg_pixels(lay.row0_rect, pal.bg_elevated);
                let row1_unfocused = app.fb.count_non_bg_pixels(lay.row1_rect, pal.bg_elevated);
                assert!(row0_focused > 0, "{tag} cancel row blank at {w}x{h}");
                assert!(row1_unfocused > 0, "{tag} affirmative row blank at {w}x{h}");
                assert!(app.fb.count_non_bg_pixels(foot_r, pal.bg_elevated) > 0, "{tag} footer blank at {w}x{h}");

                // Moving focus to row 1 visibly highlights the affirmative row
                app.overlay_idx = 1;
                app.render_frame();
                let row1_focused = app.fb.count_non_bg_pixels(lay.row1_rect, pal.bg_elevated);
                assert!(row1_focused > row1_unfocused, "{tag} affirmative focus highlight missing at {w}x{h}");
            };

            app.overlay = Overlay::ResetDeckConfirm;
            app.pending_reset_deck = Some((DeckId(1), "Medical::Year2::Cardiology::Final".into()));
            assert_all_regions_visible(&mut app, "ResetDeckConfirm");

            app.overlay = Overlay::ForgetWifiConfirm;
            app.pending_forget_wifi = Some(WifiForgetTarget::Single("University_Campus_North_5G".into()));
            assert_all_regions_visible(&mut app, "ForgetWifiConfirm::Single");

            app.pending_forget_wifi = Some(WifiForgetTarget::All(vec![
                "University_Campus_North_5G".into(),
                "HomeStudy_2G".into(),
            ]));
            assert_all_regions_visible(&mut app, "ForgetWifiConfirm::All");

            app.overlay = Overlay::DeleteConfirm;
            app.files.selected_idx = app.files.entries.iter().position(|e| !e.is_dir && e.name == long_file).unwrap();
            assert_all_regions_visible(&mut app, "DeleteConfirm::File");

            app.files.selected_idx = app
                .files
                .entries
                .iter()
                .position(|e| e.is_dir && e.name == "Old_Semester_Folder_2026")
                .unwrap();
            assert_all_regions_visible(&mut app, "DeleteConfirm::Folder");

            let _ = app.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_inbox_youtube_layout_and_tab_strip_invariants() {
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (320, 480),
            (480, 480),
            (640, 480),
            (480, 640),
            (720, 720),
            (800, 600),
            (720, 1280),
            (768, 1024),
            (1024, 768),
            (1280, 720),
            (1280, 800),
        ];
        let mut tt = TrueTypeRenderer::load_default();
        let media_tabs: Vec<&str> = crate::study_modules_ui::MediaTab::ALL
            .iter()
            .map(|t| t.label())
            .collect();
        let yt_tabs: Vec<&str> = crate::youtube::YouTubeTab::ALL
            .iter()
            .map(|t| t.label())
            .collect();

        for &(w, h) in &viewports {
            let status_bottom = if w < 520 || h < 360 { 30u32 } else { 56u32 };
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                for &has_tabs in &[false, true] {
                    let lay = compute_browse_screen_layout(w, h, scale, has_tabs);
                    assert!(lay.margin_x + lay.avail_w <= w, "avail_w clips at {w}x{h} {scale:?}");
                    assert!(lay.hdr_y >= status_bottom, "header overlaps status at {w}x{h} {scale:?}");
                    if has_tabs {
                        assert!(lay.hdr_y + lay.hdr_h <= lay.tabs_y);
                        assert!(lay.tabs_y + lay.tabs_h <= lay.content_y);
                    } else {
                        assert!(lay.hdr_y + lay.hdr_h <= lay.content_y);
                    }
                    assert!(lay.content_y + lay.content_h <= lay.content_bottom);
                    assert!(lay.content_bottom < lay.foot_y, "content touches footer at {w}x{h} {scale:?}");
                    assert!(lay.foot_y + lay.foot_h <= h, "footer clips bottom at {w}x{h} {scale:?}");

                    // Two-line cards (Inbox Receive & YouTube Search results) never clip title/sub
                    assert!(
                        lay.two_line_row_h
                            >= lay.two_line_pad_y * 2
                                + (lay.row_lh.ceil() as u32)
                                + lay.two_line_inner_gap
                                + (lay.meta_lh.ceil() as u32),
                        "two-line card clips at {w}x{h} {scale:?}"
                    );
                    assert!(
                        fit_row_count(lay.content_h, lay.single_row_h, lay.row_gap) >= 1,
                        "Media list shows zero rows at {w}x{h} {scale:?}"
                    );
                    let after_rx = lay
                        .content_h
                        .saturating_sub(lay.two_line_row_h + lay.section_gap);
                    assert!(
                        fit_row_count(after_rx, lay.single_row_h, lay.row_gap) >= 1,
                        "Inbox staged list shows zero rows at {w}x{h} {scale:?}"
                    );
                    let after_search_banner_and_r0 = lay
                        .content_h
                        .saturating_sub(lay.banner_h + lay.section_gap + lay.compact_row_h + lay.row_gap);
                    assert!(
                        fit_row_count(after_search_banner_and_r0, lay.two_line_row_h, lay.row_gap) >= 1,
                        "YouTube search results show zero rows with banner at {w}x{h} {scale:?}"
                    );

                    if has_tabs {
                        for labels in [&media_tabs[..], &yt_tabs[..]] {
                            let widths: Vec<u32> = labels
                                .iter()
                                .map(|l| tt.measure_text_width(lay.tabs_px, 600, l).ceil() as u32 + 2)
                                .collect();
                            let side_w = tt
                                .measure_text_width(lay.tabs_px, 600, "L1")
                                .max(tt.measure_text_width(lay.tabs_px, 600, "R1"))
                                .ceil() as u32
                                + lay.tabs_pad_x * 2
                                + 2;
                            match compute_tab_strip_plan(
                                lay.avail_w,
                                lay.tabs_gap,
                                lay.tabs_pad_x,
                                side_w,
                                &widths,
                            ) {
                                TabStripPlan::All(slots) => {
                                    assert_eq!(slots.len(), labels.len());
                                    let mut prev_end = 0u32;
                                    for (i, &(dx, tw)) in slots.iter().enumerate() {
                                        assert!(dx >= prev_end, "tab overlap at {w}x{h} {scale:?}");
                                        assert!(dx + tw <= lay.avail_w, "tab overflow at {w}x{h} {scale:?}");
                                        let inner = tw.saturating_sub(lay.tabs_pad_x * 2) as f32;
                                        let fitted = tt.ellipsize_to_width(inner, lay.tabs_px, 600, labels[i]);
                                        assert_eq!(
                                            fitted, labels[i],
                                            "tab '{}' truncated to '{}' at {w}x{h} {scale:?}",
                                            labels[i], fitted
                                        );
                                        prev_end = dx + tw;
                                    }
                                }
                                TabStripPlan::Single {
                                    left_w,
                                    center_x,
                                    center_w,
                                    right_x,
                                    right_w,
                                } => {
                                    assert!(left_w + lay.tabs_gap <= center_x);
                                    assert!(center_x + center_w + lay.tabs_gap <= right_x);
                                    assert!(right_x + right_w <= lay.avail_w);
                                    let inner = center_w.saturating_sub(lay.tabs_pad_x * 2) as f32;
                                    for (i, &lbl) in labels.iter().enumerate() {
                                        let titled = format!("{} ({}/{})", lbl, i + 1, labels.len());
                                        let fitted = tt.ellipsize_to_width(inner, lay.tabs_px, 600, &titled);
                                        assert_eq!(
                                            fitted, titled,
                                            "focused tab '{}' truncated to '{}' at {w}x{h} {scale:?}",
                                            titled, fitted
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Focused cue window always includes focused cue (0, middle, last, OOB) within avail_h
        for &(total, focused, avail_h, focused_h, unfoc_h, gap) in &[
            (10usize, 0usize, 100u32, 51u32, 21u32, 2u32),
            (10, 5, 100, 51, 21, 2),
            (10, 9, 100, 51, 21, 2),
            (10, 25, 100, 51, 21, 2),
            (10, 9, 51, 51, 21, 2),
        ] {
            let (s, e) = compute_cue_window(total, focused, avail_h, focused_h, unfoc_h, gap);
            let clamped = focused.min(total - 1);
            assert!(s <= clamped && clamped < e, "cue {clamped} not in [{s}, {e})");
            let used = focused_h + ((e - s).saturating_sub(1) as u32) * (unfoc_h + gap);
            assert!(used <= avail_h, "cue window height {used} > {avail_h}");
        }
    }

    #[test]
    fn media_inbox_youtube_live_render_regressions() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_media_inbox_yt_regressions_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for &(w, h) in &[
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (480, 480),
            (720, 1280),
            (1024, 768),
        ] {
            let clk = Box::new(DeterministicClock::new(1_760_002_000, 100));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = TextScale::Large;
            app.toast = None;
            app.toast_until = None;
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
            let lay_tabs = compute_browse_screen_layout(w, h, app.text_scale, true);
            let lay_notabs = compute_browse_screen_layout(w, h, app.text_scale, false);

            // 1. Media list: 8 lectures with last selected
            app.activity = Activity::Media;
            app.media_lib.tab = crate::study_modules_ui::MediaTab::Downloads;
            app.media_lib.active = None;
            app.media_lib.entries = (0..8usize)
                .map(|i| crate::study_modules_ui::MediaEntry {
                    title: format!("Lecture {i:02} Cardiovascular Hemodynamics Overview"),
                    path: dir.join(format!("lec_{i:02}.mp3")),
                    kind: if i % 3 == 0 { "Transcript" } else { "Audio" },
                    size_bytes: 2_000_000,
                    transcript_path: Some(dir.join(format!("lec_{i:02}.srt"))),
                })
                .collect();
            app.media_lib.selected_idx = 7;
            app.render_frame();

            let m_vis = fit_row_count(lay_tabs.content_h, lay_tabs.single_row_h, lay_tabs.row_gap).max(1);
            let m_last_y = lay_tabs.content_y
                + ((m_vis.min(8) - 1) as u32) * (lay_tabs.single_row_h + lay_tabs.row_gap);
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect { x: lay_tabs.margin_x, y: m_last_y, w: lay_tabs.avail_w, h: lay_tabs.single_row_h },
                    pal.bg_canvas
                ) > 20,
                "Media selected last lecture missing at {w}x{h}"
            );
            assert_eq!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: lay_tabs.margin_x,
                        y: lay_tabs.content_bottom,
                        w: lay_tabs.avail_w,
                        h: lay_tabs.foot_y - lay_tabs.content_bottom,
                    },
                    pal.bg_canvas
                ),
                0,
                "Media list overlapped footer gap at {w}x{h}"
            );

            // 2. Media active transcript: long focused last cue wraps cleanly with zero hint collision
            app.media_lib.active = Some(crate::study_modules_ui::ActiveMediaSession {
                entry: app.media_lib.entries[0].clone(),
                transcript: crate::transcript::TranscriptIndex {
                    cues: (0..10u64)
                        .map(|i| crate::transcript::TranscriptCue {
                            start_ms: i * 15_000,
                            end_ms: (i + 1) * 15_000,
                            speaker: Some("Prof".into()),
                            text: format!(
                                "Cue {i:02} explains ventricular depolarization and autonomic baroreceptor reflex compensation in detail."
                            ),
                        })
                        .collect(),
                },
                cue_idx: 9,
                manual_transcript_browse: true,
            });
            app.render_frame();
            assert_eq!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: lay_tabs.margin_x,
                        y: lay_tabs.content_bottom,
                        w: lay_tabs.avail_w,
                        h: lay_tabs.foot_y - lay_tabs.content_bottom,
                    },
                    pal.bg_canvas
                ),
                0,
                "Media transcript cues collided with footer hint at {w}x{h}"
            );
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: lay_tabs.margin_x,
                        y: lay_tabs.foot_y,
                        w: lay_tabs.avail_w,
                        h: lay_tabs.foot_h,
                    },
                    pal.bg_canvas
                ) > 8,
                "Media transcript footer missing at {w}x{h}"
            );

            // 3. YouTube Search results: last selected item visible (with & without banner) + Account renderer intact
            app.activity = Activity::YouTube;
            app.youtube.tab = crate::youtube::YouTubeTab::Search;
            app.youtube.search_query = "cardiology".into();
            app.youtube.search_results = (0..10usize)
                .map(|i| crate::youtube::YouTubeSearchResult {
                    video_id: format!("vid_{i:02}"),
                    title: format!("ECG Interpretation Part {i:02} - Bundle Branch Blocks"),
                    channel: "MedLectures".into(),
                    duration_secs: 615 + i as u64 * 30,
                    url: format!("https://www.youtube.com/watch?v=vid_{i:02}"),
                })
                .collect();
            app.youtube.selected_idx = 10; // last search result (Row 0 = New Search)
            for &with_banner in &[false, true] {
                app.youtube.busy_status = if with_banner {
                    Some("Searching YouTube...".into())
                } else {
                    None
                };
                app.render_frame();

                let mut res_top = lay_tabs.content_y;
                if with_banner {
                    res_top += lay_tabs.banner_h + lay_tabs.section_gap;
                }
                res_top += lay_tabs.compact_row_h + lay_tabs.row_gap;
                let res_avail = lay_tabs.content_bottom.saturating_sub(res_top);
                let vis = fit_row_count(res_avail, lay_tabs.two_line_row_h, lay_tabs.row_gap).max(1);
                let last_y = res_top
                    + ((vis.min(10) - 1) as u32) * (lay_tabs.two_line_row_h + lay_tabs.row_gap);
                assert!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect {
                            x: lay_tabs.margin_x,
                            y: last_y,
                            w: lay_tabs.avail_w,
                            h: lay_tabs.two_line_row_h.min(res_avail),
                        },
                        pal.bg_canvas
                    ) > 20,
                    "YouTube selected last search result invisible at {w}x{h} banner={with_banner}"
                );
                assert_eq!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect {
                            x: lay_tabs.margin_x,
                            y: lay_tabs.content_bottom,
                            w: lay_tabs.avail_w,
                            h: lay_tabs.foot_y - lay_tabs.content_bottom,
                        },
                        pal.bg_canvas
                    ),
                    0,
                    "YouTube search overlapped footer gap at {w}x{h} banner={with_banner}"
                );
            }
            app.youtube.busy_status = None;
            app.youtube.tab = crate::youtube::YouTubeTab::Account;
            app.youtube.selected_idx = 0;
            app.render_frame();

            // 4. Inbox: Receive title unclipped even at 1024x768 Large + last staged row visible
            app.activity = Activity::Inbox;
            app.inbox_ui.staged = (0..10usize)
                .map(|i| crate::inbox::StagedInboxItem {
                    file_name: format!("Neuroanatomy_Week_{i:02}_Notes.pdf"),
                    staged_path: dir.join(format!("neuro_{i:02}.pdf")),
                    size_bytes: 4096 * (i as u64 + 1),
                    route: if i % 2 == 0 {
                        crate::inbox::InboxRoute::Slides
                    } else {
                        crate::inbox::InboxRoute::Media
                    },
                    sender: "local".into(),
                })
                .collect();
            app.inbox_ui.selected_idx = 10; // last staged item
            app.render_frame();

            let rx_title_band = DirtyRect {
                x: lay_notabs.margin_x + lay_notabs.row_pad_x + lay_notabs.icon_sz + lay_notabs.icon_gap,
                y: lay_notabs.content_y + lay_notabs.two_line_pad_y,
                w: lay_notabs.avail_w.saturating_sub(
                    lay_notabs.row_pad_x * 2 + lay_notabs.icon_sz + lay_notabs.icon_gap,
                ),
                h: lay_notabs.row_lh.ceil() as u32,
            };
            assert!(
                app.fb.count_non_bg_pixels(rx_title_band, pal.bg_surface) > 15,
                "Inbox receive title missing at {w}x{h}"
            );
            let staged_top = lay_notabs.content_y + lay_notabs.two_line_row_h + lay_notabs.section_gap;
            let staged_avail = lay_notabs.content_bottom.saturating_sub(staged_top);
            let s_vis = fit_row_count(staged_avail, lay_notabs.single_row_h, lay_notabs.row_gap).max(1);
            let s_last_y = staged_top
                + ((s_vis.min(10) - 1) as u32) * (lay_notabs.single_row_h + lay_notabs.row_gap);
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: lay_notabs.margin_x,
                        y: s_last_y,
                        w: lay_notabs.avail_w,
                        h: lay_notabs.single_row_h.min(staged_avail),
                    },
                    pal.bg_canvas
                ) > 20,
                "Inbox selected last staged item missing at {w}x{h}"
            );
            assert_eq!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: lay_notabs.margin_x,
                        y: lay_notabs.content_bottom,
                        w: lay_notabs.avail_w,
                        h: lay_notabs.foot_y - lay_notabs.content_bottom,
                    },
                    pal.bg_canvas
                ),
                0,
                "Inbox overlapped footer gap at {w}x{h}"
            );

            let _ = app.close();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anki_review_empty_dock_and_flag_picker_responsive_across_profiles() {
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (320, 480),
            (640, 480),
            (480, 800),
            (720, 1280),
            (768, 1024),
            (800, 600),
            (1024, 768),
            (1280, 720),
            (1280, 800),
        ];
        let scales = [TextScale::Small, TextScale::Default, TextScale::Large];
        let mut tt = TrueTypeRenderer::load_default();
        let grade_names = ["Again", "Hard", "Good", "Easy"];
        let shoulder_caps = ["L1", "L2", "R2", "R1"];
        let interval_sets = [
            ["< 1m", "6m", "10m", "4d"],
            ["< 10m", "12h", "1.2mo", "2.5y"],
        ];

        for &(w, h) in &viewports {
            for &scale in &scales {
                // 1. EmptyReview (session complete) geometry & non-truncation invariants
                let elay = compute_empty_review_layout(w, h, scale);
                assert!(elay.icon_x + elay.icon_sz <= w, "empty icon clips x at {w}x{h} {scale:?}");
                assert!(elay.icon_y + elay.icon_sz <= elay.title_y, "empty icon overlaps title at {w}x{h} {scale:?}");
                assert!(elay.content_x + elay.content_w <= w, "empty title clips x at {w}x{h} {scale:?}");
                assert!(elay.title_y + elay.title_h <= elay.val_y, "empty title overlaps stats at {w}x{h} {scale:?}");
                assert!(elay.val_y + elay.val_h <= elay.cap_y, "empty values overlap captions at {w}x{h} {scale:?}");
                assert!(elay.cap_y + elay.cap_h <= elay.btn_rect.y, "empty captions overlap button at {w}x{h} {scale:?}");
                assert!(elay.btn_rect.x + elay.btn_rect.w <= w, "empty button clips x at {w}x{h} {scale:?}");
                assert!(elay.btn_rect.y + elay.btn_rect.h <= h, "empty button clips y at {w}x{h} {scale:?}");
                assert!(elay.col_x[0] + elay.col_w <= elay.col_x[1]);
                assert!(elay.col_x[1] + elay.col_w <= elay.col_x[2]);
                assert!(elay.col_x[2] + elay.col_w <= w);

                let title_px = fit_single_line_px(&mut tt, elay.content_w as f32, elay.title_px, 14.0, 600, "Session complete");
                assert_eq!(tt.ellipsize_to_width(elay.content_w as f32, title_px, 600, "Session complete"), "Session complete");
                for (val, cap) in [("42", "Reviews"), ("18 min", "Study time"), ("89%", "Retention")] {
                    let vpx = fit_single_line_px(&mut tt, elay.col_w as f32, elay.val_px, 11.0, 600, val);
                    let cpx = fit_single_line_px(&mut tt, elay.col_w as f32, elay.cap_px, 9.5, 400, cap);
                    assert_eq!(tt.ellipsize_to_width(elay.col_w as f32, vpx, 600, val), val, "stat value truncated at {w}x{h} {scale:?}");
                    assert_eq!(tt.ellipsize_to_width(elay.col_w as f32, cpx, 400, cap), cap, "stat caption truncated at {w}x{h} {scale:?}");
                }
                let btn_inner = elay.btn_rect.w.saturating_sub(16).max(40) as f32;
                let bpx = fit_single_line_px(&mut tt, btn_inner, elay.btn_px, 12.0, 600, "Back to decks");
                assert_eq!(tt.ellipsize_to_width(btn_inner, bpx, 600, "Back to decks"), "Back to decks");

                // 2. Revealed Rating Dock geometry, stable L1->L2->R2->R1 order, full names & intervals
                for intervals in &interval_sets {
                    let mut dock = compute_review_dock_layout(w, h, scale, false);
                    if !dock.separate_interval {
                        let needs_split = grade_names.iter().enumerate().any(|(i, name)| {
                            let combined = format!("{name} · {}", intervals[i]);
                            tt.measure_text_width(dock.name_px, 600, &combined) > dock.text_w as f32
                        });
                        if needs_split {
                            dock = compute_review_dock_layout(w, h, scale, true);
                        }
                    }
                    let dock_y = dock.pill_rects[0].y;
                    assert!(dock.vp_top >= 0 && dock.vp_bot <= dock_y as i32, "dock overlaps lesson at {w}x{h} {scale:?}");
                    assert!(
                        dock.vp_bot - dock.vp_top >= (h as i32 * 55) / 100,
                        "active lesson viewport too small ({}) at {w}x{h} {scale:?}",
                        dock.vp_bot - dock.vp_top
                    );
                    for i in 0..4usize {
                        let pill = dock.pill_rects[i];
                        let cap = dock.cap_rects[i];
                        assert!(pill.x + pill.w <= w && pill.y + pill.h <= h, "pill {i} clips at {w}x{h} {scale:?}");
                        assert_eq!(pill.y, dock_y, "pill {i} row drift at {w}x{h} {scale:?}");
                        if i > 0 {
                            let prev = dock.pill_rects[i - 1];
                            assert!(prev.x + prev.w < pill.x, "pills out of left-to-right order at {w}x{h} {scale:?}");
                        }
                        assert!(cap.x >= pill.x && cap.x + cap.w <= pill.x + pill.w);
                        assert!(cap.y >= pill.y && cap.y + cap.h <= dock.name_y);
                        assert_eq!(
                            tt.ellipsize_to_width(cap.w as f32, dock.cap_px, 600, shoulder_caps[i]),
                            shoulder_caps[i],
                            "shoulder cap {} truncated at {w}x{h} {scale:?}",
                            shoulder_caps[i]
                        );
                    }
                    if dock.separate_interval {
                        let pill0 = dock.pill_rects[0];
                        assert!(dock.name_y + (dock.name_lh as u32) <= dock.ivl_y, "name overlaps interval at {w}x{h} {scale:?}");
                        assert!(dock.ivl_y + (dock.ivl_lh as u32) <= pill0.y + pill0.h, "interval clips pill bottom at {w}x{h} {scale:?}");
                        let mut npx = dock.name_px;
                        let mut ipx = dock.ivl_px;
                        for i in 0..4usize {
                            npx = fit_single_line_px(&mut tt, dock.text_w as f32, npx, dock.min_name_px, 600, grade_names[i]);
                            ipx = fit_single_line_px(&mut tt, dock.text_w as f32, ipx, dock.min_ivl_px, 400, intervals[i]);
                        }
                        for i in 0..4usize {
                            assert_eq!(
                                tt.ellipsize_to_width(dock.text_w as f32, npx, 600, grade_names[i]),
                                grade_names[i],
                                "grade name {} truncated at {w}x{h} {scale:?}",
                                grade_names[i]
                            );
                            assert_eq!(
                                tt.ellipsize_to_width(dock.text_w as f32, ipx, 400, intervals[i]),
                                intervals[i],
                                "interval {} truncated at {w}x{h} {scale:?}",
                                intervals[i]
                            );
                        }
                    } else {
                        for i in 0..4usize {
                            let combined = format!("{} · {}", grade_names[i], intervals[i]);
                            assert_eq!(
                                tt.ellipsize_to_width(dock.text_w as f32, dock.name_px, 600, &combined),
                                combined,
                                "single-line grade '{combined}' truncated at {w}x{h} {scale:?}"
                            );
                        }
                    }
                }

                // 3. FlagPicker geometry, focused visibility across all 8 choices & non-truncation
                for idx in 0..FLAG_PICKER_COUNT {
                    let flay = compute_flag_picker_layout(w, h, scale, idx);
                    assert!(flay.panel.x + flay.panel.w <= w && flay.panel.y + flay.panel.h <= h, "flag panel clips at {w}x{h} {scale:?}");
                    assert_eq!(flay.focused_idx, idx);
                    assert!(
                        flay.focused_idx >= flay.start_idx && flay.focused_idx < flay.start_idx + flay.max_vis,
                        "focused flag {idx} not visible (start={}, vis={}) at {w}x{h} {scale:?}",
                        flay.start_idx,
                        flay.max_vis
                    );
                    assert_eq!(tt.ellipsize_to_width(flay.title_w as f32, flay.title_px, 600, "Flag card"), "Flag card");
                    let end_idx = (flay.start_idx + flay.max_vis).min(FLAG_PICKER_COUNT);
                    for (slot, item_i) in (flay.start_idx..end_idx).enumerate() {
                        let ry = flay.rows_start_y + (slot as u32) * flay.row_step;
                        assert!(ry + flay.row_h <= flay.panel.y + flay.panel.h, "flag row {item_i} clips panel at {w}x{h} {scale:?}");
                        let lbl = flag_picker_label(item_i);
                        assert_eq!(
                            tt.ellipsize_to_width(flay.text_w as f32, flay.row_px, 400, lbl),
                            lbl,
                            "flag label '{lbl}' truncated at {w}x{h} {scale:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn anki_review_empty_revealed_and_flag_picker_render_and_preserve_semantics() {
        let dir = std::env::temp_dir().join(format!("gnosis_review_ui_reg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();

        // Smoke-render EmptyReview, active Question/Answer, and FlagPicker across compact, portrait & wide Large
        for &(w, h) in &[(320u32, 240u32), (240, 320), (720, 1280), (1280, 800)] {
            let clk = Box::new(DeterministicClock::new(now, 1));
            let mut app = StudyApp::open_with_size(&dir, clk, w, h).unwrap();
            app.text_scale = TextScale::Large;
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);

            // EmptyReview renders visible title, 3 stat columns, and exit button; Confirm exits to DeckSelect
            app.transition_activity(Activity::AnkiReview);
            app.current_card = None;
            app.cached_stats.reviews_today = 24;
            app.cached_stats.study_mins_today = 15;
            app.cached_stats.retention_pct = Some(91);
            app.render_frame();
            let elay = compute_empty_review_layout(w, h, app.text_scale);
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect { x: elay.content_x, y: elay.title_y, w: elay.content_w, h: elay.title_h },
                    pal.bg_canvas
                ) > 0,
                "EmptyReview title missing pixels at {w}x{h}"
            );
            for col in 0..3usize {
                assert!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect { x: elay.col_x[col], y: elay.val_y, w: elay.col_w, h: elay.val_h },
                        pal.bg_canvas
                    ) > 0,
                    "EmptyReview stat value col {col} missing pixels at {w}x{h}"
                );
                assert!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect { x: elay.col_x[col], y: elay.cap_y, w: elay.col_w, h: elay.cap_h },
                        pal.bg_canvas
                    ) > 0,
                    "EmptyReview stat caption col {col} missing pixels at {w}x{h}"
                );
            }
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect {
                        x: elay.btn_rect.x + 6,
                        y: elay.btn_rect.y + 4,
                        w: elay.btn_rect.w.saturating_sub(12),
                        h: elay.btn_rect.h.saturating_sub(8),
                    },
                    pal.focus_fill
                ) > 0,
                "EmptyReview Back to decks button label missing pixels at {w}x{h}"
            );
            assert!(app.handle_action(AppAction::Confirm).ok);
            assert_eq!(app.activity, Activity::DeckSelect);
            let _ = app.close();
        }

        // Verify live card reveal, rendered dock pixels, FlagPicker focused choice + flag mutation, and grading semantics
        let clk = Box::new(DeterministicClock::new(now + 10, 1));
        let mut app = StudyApp::open_with_size(&dir, clk, 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        let did = app.backend.seed_synthetic_deck("CompactReviewDeck", 3).unwrap();
        app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
        app.backend.select_deck(did).unwrap();
        app.refresh_current_card().unwrap();
        app.transition_activity(Activity::AnkiReview);
        let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);

        // Question state renders without arming grading
        app.render_frame();
        assert!(!app.is_grade_eligible());

        // Reveal answer -> renders active lesson + all 4 dock pills (cap, name, interval)
        assert!(app.handle_action(AppAction::Reveal).ok);
        app.render_frame();
        let dock = compute_review_dock_layout(320, 240, app.text_scale, false);
        assert!(dock.separate_interval);
        assert!(
            app.fb.count_non_bg_pixels(
                DirtyRect { x: 0, y: dock.vp_top as u32, w: 320, h: (dock.vp_bot - dock.vp_top) as u32 },
                pal.bg_canvas
            ) > 0,
            "active lesson missing pixels on revealed 320x240"
        );
        let pill_bgs = [pal.grade_again_bg, pal.grade_hard_bg, pal.grade_good_bg, pal.grade_easy_bg];
        for i in 0..4usize {
            let pill = dock.pill_rects[i];
            let bg = pill_bgs[i];
            assert!(app.fb.count_non_bg_pixels(dock.cap_rects[i], bg) > 0, "pill {i} cap missing pixels");
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect { x: pill.x + dock.text_pad, y: dock.name_y, w: dock.text_w, h: dock.name_lh as u32 },
                    bg
                ) > 0,
                "pill {i} grade name missing pixels"
            );
            assert!(
                app.fb.count_non_bg_pixels(
                    DirtyRect { x: pill.x + dock.text_pad, y: dock.ivl_y, w: dock.text_w, h: dock.ivl_lh as u32 },
                    bg
                ) > 0,
                "pill {i} interval missing pixels"
            );
        }

        // Open FlagPicker, navigate to last item (7 = Clear flag) and 5 (Turquoise), verify rendered focus + flag update
        app.overlay = Overlay::FlagPicker;
        app.overlay_idx = 0;
        for _ in 0..5 {
            assert!(app.handle_action(AppAction::NavDown).ok);
        }
        assert_eq!(app.overlay_idx, 5);
        app.render_frame();
        let flay = compute_flag_picker_layout(320, 240, app.text_scale, app.overlay_idx);
        let focus_slot = (flay.focused_idx - flay.start_idx) as u32;
        let focus_ry = flay.rows_start_y + focus_slot * flay.row_step;
        assert!(
            app.fb.count_non_bg_pixels(
                DirtyRect { x: flay.text_x, y: focus_ry + 2, w: flay.text_w, h: flay.row_h.saturating_sub(4) },
                pal.focus_fill
            ) > 0,
            "FlagPicker focused Turquoise label missing pixels on 320x240"
        );
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.current_card.as_ref().unwrap().flag, 6);

        // Clear flag via item 7 on 320x240
        app.overlay = Overlay::FlagPicker;
        app.overlay_idx = 7;
        app.render_frame();
        let flay7 = compute_flag_picker_layout(320, 240, app.text_scale, 7);
        let slot7 = (flay7.focused_idx - flay7.start_idx) as u32;
        let ry7 = flay7.rows_start_y + slot7 * flay7.row_step;
        assert!(
            app.fb.count_non_bg_pixels(
                DirtyRect { x: flay7.text_x, y: ry7 + 2, w: flay7.text_w, h: flay7.row_h.saturating_sub(4) },
                pal.focus_fill
            ) > 0,
            "FlagPicker focused Clear flag label missing pixels on 320x240"
        );
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.current_card.as_ref().unwrap().flag, 0);

        // Re-render answer frame without overlay, present frame, and verify grading semantics stay intact
        let card_before = app.current_card.as_ref().unwrap().card_id;
        app.render_frame();
        app.mark_frame_presented();
        assert!(app.is_grade_eligible());
        assert!(app.handle_action(AppAction::Grade(StudyGrade::Good)).ok);
        assert_ne!(app.current_card.as_ref().map(|c| c.card_id), Some(card_before));

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_modal_safety_and_power_hud_regressions() {
        let mut tt = TrueTypeRenderer::load_default();
        let viewports = [
            (320u32, 240u32),
            (240, 320),
            (480, 320),
            (480, 800),
            (640, 480),
            (1024, 768),
            (1280, 720),
        ];

        for &(w, h) in &viewports {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                // PowerConfirm: Cancel, Restart, and Power off all fit; Cancel visible initially
                let pwr = compute_modal_viewport_layout(w, h, scale, 620, 68, 6, 3, false, false, true);
                assert!(pwr.panel.x + pwr.panel.w <= w && pwr.panel.y + pwr.panel.h <= h);
                assert_eq!(pwr.max_vis, 3, "PowerConfirm hid option at {w}x{h} {scale:?}");
                assert_eq!(compute_visible_window(3, 0, pwr.max_vis), (0, 3));
                assert!(pwr.title_y + pwr.title_lh.ceil() as u32 <= pwr.list_y);
                assert!(pwr.list_y + 2 * pwr.row_step + pwr.row_h <= pwr.panel.y + pwr.panel.h);

                // FileActions: bounded viewport + scrolling window keeps every action (0..6) visible
                let fa = compute_modal_viewport_layout(w, h, scale, 560, 58, 4, 6, false, false, false);
                assert!(fa.panel.x + fa.panel.w <= w && fa.panel.y + fa.panel.h <= h);
                assert!(fa.max_vis >= 1 && fa.max_vis <= 6);
                let last_fa_bot = fa.list_y + (fa.max_vis as u32 - 1) * fa.row_step + fa.row_h;
                assert!(last_fa_bot <= fa.panel.y + fa.panel.h);
                for idx in 0..6usize {
                    let (s, e) = compute_visible_window(6, idx, fa.max_vis);
                    assert!(idx >= s && idx < e, "FileActions idx {idx} out of window at {w}x{h} {scale:?}");
                }

                // SyncConflict: all 3 options fit, Cancel visible initially, consequences untruncated
                let sc = compute_modal_viewport_layout(w, h, scale, 760, 58, 8, 3, true, false, true);
                assert!(sc.panel.x + sc.panel.w <= w && sc.panel.y + sc.panel.h <= h);
                assert_eq!(sc.max_vis, 3, "SyncConflict hid Upload at {w}x{h} {scale:?}");
                assert!(sc.title_y + sc.title_lh.ceil() as u32 <= sc.sub_y);
                assert!(sc.sub_y + sc.sub_lh.ceil() as u32 <= sc.list_y);
                assert!(sc.list_y + 2 * sc.row_step + sc.row_h <= sc.panel.y + sc.panel.h);
                let (sub_txt, opts, sub_px, opt_px, row_pad_x) =
                    resolve_sync_conflict_display(&sc, |px, wt, s| tt.measure_text_width(px, wt, s));
                let hdr_w = sc.inner_w.saturating_sub(if sc.compact { 0 } else { 16 }).max(80) as f32;
                let row_text_w = sc.inner_w.saturating_sub(row_pad_x.saturating_mul(2)).max(80) as f32;
                assert_eq!(tt.ellipsize_to_width(hdr_w, sub_px, 400, sub_txt), sub_txt);
                assert!(opts[0].contains("Cancel"));
                assert!(opts[1].contains("Download") && opts[1].contains("replace"));
                assert!(opts[2].contains("Upload") && opts[2].contains("replace server"));
                for lbl in opts {
                    assert_eq!(
                        tt.ellipsize_to_width(row_text_w, opt_px, 500, lbl),
                        lbl,
                        "SyncConflict truncated consequence at {w}x{h} {scale:?}: {lbl}"
                    );
                }

                // CardInfo: all 6 metadata rows + close footer fit inside panel
                let ci = compute_modal_viewport_layout(w, h, scale, 760, 44, 8, 6, false, true, true);
                assert!(ci.panel.x + ci.panel.w <= w && ci.panel.y + ci.panel.h <= h);
                assert_eq!(ci.max_vis, 6, "CardInfo clipped metadata rows at {w}x{h} {scale:?}");
                assert!(ci.list_y + 5 * ci.row_step + ci.row_h < ci.foot_y);
                assert!(ci.foot_y + ci.foot_lh.ceil() as u32 <= ci.panel.y + ci.panel.h);

                // PowerHud: all 7 diagnostic rows and right-aligned value column stay inside viewport
                let hud = compute_power_hud_layout(w, h, scale, 7);
                assert!(hud.title_y + hud.title_lh.ceil() as u32 <= hud.rows_y);
                assert!(hud.rows_y + 7 * hud.row_step <= h, "PowerHud rows overflowed {w}x{h} {scale:?}");
                assert!(hud.key_x + hud.key_w < hud.val_x);
                assert!(hud.val_x + hud.val_w <= w, "PowerHud values off-screen at {w}x{h} {scale:?}");
            }
        }

        // Live 320x240 Large smoke render confirming pixels appear in every target region
        let dir = std::env::temp_dir().join(format!("gnosis_modal_hud_safety_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clk = Box::new(DeterministicClock::new(1_760_003_000, 100));
        let mut app = StudyApp::open_with_size(&dir, clk, 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);

        // 1. PowerConfirm: Power off (row 2) is drawn on screen
        app.overlay = Overlay::PowerConfirm;
        app.overlay_idx = 0;
        app.render_frame();
        let pwr = compute_modal_viewport_layout(320, 240, TextScale::Large, 620, 68, 6, 3, false, false, true);
        for i in 0..3u32 {
            let r = DirtyRect { x: pwr.panel.x + pwr.pad_x, y: pwr.list_y + i * pwr.row_step, w: pwr.inner_w, h: pwr.row_h };
            assert!(app.fb.count_non_bg_pixels(r, pal.bg_elevated) > 0, "PowerConfirm row {i} blank");
        }

        // 2. FileActions: scrolling focus to Delete (index 5) renders inside the panel
        app.overlay = Overlay::FileActions;
        app.overlay_idx = 5;
        app.render_frame();
        let fa = compute_modal_viewport_layout(320, 240, TextScale::Large, 560, 58, 4, 6, false, false, false);
        let (s, _) = compute_visible_window(6, 5, fa.max_vis);
        let del_slot = (5 - s) as u32;
        let del_r = DirtyRect { x: fa.panel.x + fa.pad_x, y: fa.list_y + del_slot * fa.row_step, w: fa.inner_w, h: fa.row_h };
        assert!(app.fb.count_non_bg_pixels(del_r, pal.bg_elevated) > 0, "FileActions Delete row blank");

        // 3. SyncConflict: Cancel, Download, and Upload rows all render on screen
        app.overlay = Overlay::SyncConflict;
        app.overlay_idx = 0;
        app.render_frame();
        let sc = compute_modal_viewport_layout(320, 240, TextScale::Large, 760, 58, 8, 3, true, false, true);
        for i in 0..3u32 {
            let r = DirtyRect { x: sc.panel.x + sc.pad_x, y: sc.list_y + i * sc.row_step, w: sc.inner_w, h: sc.row_h };
            assert!(app.fb.count_non_bg_pixels(r, pal.bg_elevated) > 0, "SyncConflict row {i} blank");
        }

        // 4. CardInfo: non-empty beyond header both without and with metadata cache
        app.overlay = Overlay::CardInfo;
        app.card_info_cache = None;
        app.render_frame();
        let ci = compute_modal_viewport_layout(320, 240, TextScale::Large, 760, 44, 8, 6, false, true, true);
        let ci_body = DirtyRect { x: ci.panel.x + ci.pad_x, y: ci.list_y, w: ci.inner_w, h: ci.panel.y + ci.panel.h - ci.list_y };
        assert!(app.fb.count_non_bg_pixels(ci_body, pal.bg_elevated) > 0, "CardInfo empty when cache is None");
        app.card_info_cache = Some(ultrax_anki_adapter::CardInfoSummary {
            card_id: 1,
            deck_name: "Biology::Cell".into(),
            notetype_name: "Basic".into(),
            queue_label: "Review".into(),
            reps: 12,
            lapses: 2,
            interval_days: 14,
            ease_pct: 250,
            fsrs_stability: Some(14.2),
            fsrs_difficulty: Some(5.30),
            flag: 0,
            revlog_count: 12,
        });
        app.render_frame();
        let last_ci_r = DirtyRect { x: ci.panel.x + ci.pad_x, y: ci.list_y + 5 * ci.row_step, w: ci.inner_w, h: ci.row_h };
        let foot_ci_r = DirtyRect { x: ci.panel.x + ci.pad_x, y: ci.foot_y, w: ci.inner_w, h: ci.foot_lh.ceil() as u32 };
        assert!(app.fb.count_non_bg_pixels(last_ci_r, pal.bg_elevated) > 0, "CardInfo row 6 blank");
        assert!(app.fb.count_non_bg_pixels(foot_ci_r, pal.bg_elevated) > 0, "CardInfo footer blank");

        // 5. PowerHud: first and last diagnostic values render inside value column at 320x240 Large
        app.overlay = Overlay::None;
        app.activity = Activity::PowerHud;
        app.last_telemetry.mem_total_kib = 1_048_576;
        app.last_telemetry.mem_available_kib = 524_288;
        app.last_telemetry.battery_capacity_pct = Some(82);
        app.last_telemetry.battery_power_mw = Some(1450);
        app.last_telemetry.cpu_governor = Some("schedutil".into());
        app.render_frame();
        let hud = compute_power_hud_layout(320, 240, TextScale::Large, 7);
        for row_i in [0u32, 6u32] {
            let val_r = DirtyRect {
                x: hud.val_x,
                y: hud.rows_y + row_i * hud.row_step,
                w: hud.val_w,
                h: hud.row_h.saturating_sub(1),
            };
            assert!(app.fb.count_non_bg_pixels(val_r, pal.bg_canvas) > 0, "PowerHud row {row_i} value blank");
        }

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_and_media_rows_middle_ellipsize_long_filenames() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_inbox_media_middle_ellipsis_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let clk = Box::new(DeterministicClock::new(1_760_002_600, 100));
        let mut app = StudyApp::open_with_size(&dir, clk, 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        app.toast = None;
        app.toast_until = None;

        let row_pixels = |fb: &Framebuffer, x: u32, y: u32, rw: u32, rh: u32| -> Vec<u8> {
            let stride = fb.width() as usize * 4;
            let px = fb.pixels();
            let mut out = Vec::with_capacity((rw * rh * 4) as usize);
            for dy in 0..rh {
                let start = ((y + dy) as usize) * stride + (x as usize) * 4;
                let end = start + (rw as usize) * 4;
                out.extend_from_slice(&px[start..end]);
            }
            out
        };

        // 1. Inbox 320x240 Large: 4 shared-prefix lecture PDFs with Slides right meta
        let lay_inbox = compute_browse_screen_layout(320, 240, app.text_scale, false);
        let route_lbl = compact_inbox_route_label(crate::inbox::InboxRoute::Slides);
        let left_x = lay_inbox.margin_x + lay_inbox.row_pad_x;
        let right_edge = lay_inbox.margin_x + lay_inbox.avail_w.saturating_sub(lay_inbox.row_pad_x);
        let measured_meta = app.tt.measure_text_width(lay_inbox.meta_px, 400, route_lbl).ceil() as u32 + 2;
        let max_meta_w = (lay_inbox.avail_w.saturating_mul(42) / 100).max(40);
        let avail_for_meta = right_edge.saturating_sub(left_x + lay_inbox.col_gap + 32);
        let meta_w = measured_meta.min(max_meta_w).min(avail_for_meta);
        let title_right = if meta_w >= 16 {
            right_edge.saturating_sub(meta_w).saturating_sub(lay_inbox.col_gap)
        } else {
            right_edge
        };
        let inbox_title_w = title_right.saturating_sub(left_x).max(16) as f32;

        let names: Vec<String> = (1..=4usize)
            .map(|n| format!("Anatomy lecture on the autonomic nervous system - Section {n:02}.pdf"))
            .collect();
        let mut formatted = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let fitted = format_framed_middle_ellipsis(
                "",
                name,
                "",
                inbox_title_w,
                &mut |s| app.tt.measure_text_width(lay_inbox.row_px, 500, s),
            );
            assert!(fitted.starts_with("Anatomy"), "head lost: {fitted}");
            assert!(fitted.contains('…'), "expected middle ellipsis: {fitted}");
            assert!(
                fitted.ends_with(&format!("{:02}.pdf", i + 1)),
                "section number + extension lost: {fitted}"
            );
            assert_eq!(
                app.tt.ellipsize_to_width(inbox_title_w, lay_inbox.row_px, 500, &fitted),
                fitted,
                "middle-ellipsized Inbox title should not be re-ellipsized: {fitted}"
            );
            formatted.push(fitted);
        }
        for i in 0..formatted.len() {
            for j in (i + 1)..formatted.len() {
                assert_ne!(formatted[i], formatted[j], "Inbox names collided: {}", formatted[i]);
            }
        }

        // Short filename fits verbatim without ellipsis
        let short_name = "Week01_Notes.pdf";
        let short_fitted = format_framed_middle_ellipsis(
            "",
            short_name,
            "",
            inbox_title_w,
            &mut |s| app.tt.measure_text_width(lay_inbox.row_px, 500, s),
        );
        assert_eq!(short_fitted, short_name);

        // Multi-byte Unicode filenames middle-ellipsize cleanly without panicking
        let uni_cjk = format_framed_middle_ellipsis(
            "",
            "解剖学_自律神経系_講義資料_第01回_最終版.pdf",
            "",
            160.0,
            &mut |s| s.chars().count() as f32 * 8.0,
        );
        assert!(uni_cjk.starts_with("解剖") && uni_cjk.contains('…') && uni_cjk.ends_with(".pdf"));
        let uni_med_1 = "αβγ_Anatomy_Autonomic_Nervous_System_μV_Section_01.pdf";
        let uni_med_2 = "αβγ_Anatomy_Autonomic_Nervous_System_μV_Section_02.pdf";
        let uni_fit_1 = format_framed_middle_ellipsis(
            "",
            uni_med_1,
            "",
            inbox_title_w,
            &mut |s| app.tt.measure_text_width(lay_inbox.row_px, 500, s),
        );
        let uni_fit_2 = format_framed_middle_ellipsis(
            "",
            uni_med_2,
            "",
            inbox_title_w,
            &mut |s| app.tt.measure_text_width(lay_inbox.row_px, 500, s),
        );
        assert!(uni_fit_1.starts_with("αβ") && uni_fit_1.ends_with("01.pdf"));
        assert!(uni_fit_2.starts_with("αβ") && uni_fit_2.ends_with("02.pdf"));
        assert_ne!(uni_fit_1, uni_fit_2);

        // Live render Inbox on 320x240 Large: all 4 unfocused staged rows are pixel-distinct
        app.activity = Activity::Inbox;
        app.inbox_ui.selected_idx = 0; // Receive row focused; all 4 staged rows unfocused
        app.inbox_ui.staged = names
            .iter()
            .enumerate()
            .map(|(i, name)| crate::inbox::StagedInboxItem {
                file_name: name.clone(),
                staged_path: dir.join(format!("sec_{}.pdf", i + 1)),
                size_bytes: 8192,
                route: crate::inbox::InboxRoute::Slides,
                sender: "local".into(),
            })
            .collect();
        app.render_frame();

        let staged_top = lay_inbox.content_y
            + lay_inbox.two_line_row_h.min(lay_inbox.content_h)
            + lay_inbox.section_gap;
        let staged_avail = lay_inbox.content_bottom.saturating_sub(staged_top);
        let inbox_row_h = lay_inbox.single_row_h.min(staged_avail);
        let inbox_rows: Vec<Vec<u8>> = (0..4u32)
            .map(|i| {
                let y = staged_top + i * (inbox_row_h + lay_inbox.row_gap);
                assert!(y + inbox_row_h <= lay_inbox.content_bottom);
                row_pixels(&app.fb, lay_inbox.margin_x, y, lay_inbox.avail_w, inbox_row_h)
            })
            .collect();
        for i in 0..inbox_rows.len() {
            for j in (i + 1)..inbox_rows.len() {
                assert_ne!(
                    inbox_rows[i], inbox_rows[j],
                    "Inbox rows {i} and {j} rendered identically on 320x240 Large"
                );
            }
        }

        // Live render Inbox with multi-byte Unicode filenames (no panic, pixel-distinct)
        app.inbox_ui.staged = vec![
            crate::inbox::StagedInboxItem {
                file_name: uni_med_1.into(),
                staged_path: dir.join("uni_1.pdf"),
                size_bytes: 4096,
                route: crate::inbox::InboxRoute::Slides,
                sender: "local".into(),
            },
            crate::inbox::StagedInboxItem {
                file_name: uni_med_2.into(),
                staged_path: dir.join("uni_2.pdf"),
                size_bytes: 4096,
                route: crate::inbox::InboxRoute::Slides,
                sender: "local".into(),
            },
        ];
        app.render_frame();
        let u0 = row_pixels(&app.fb, lay_inbox.margin_x, staged_top, lay_inbox.avail_w, inbox_row_h);
        let u1 = row_pixels(
            &app.fb,
            lay_inbox.margin_x,
            staged_top + inbox_row_h + lay_inbox.row_gap,
            lay_inbox.avail_w,
            inbox_row_h,
        );
        assert_ne!(u0, u1, "Unicode Inbox rows should render distinctly");

        // 2. Media filename rows on 320x240 Large: unfocused shared-prefix rows are pixel-distinct
        let lay_tabs = compute_browse_screen_layout(320, 240, app.text_scale, true);
        let tab_row_h = lay_tabs.single_row_h.min(lay_tabs.content_h);
        app.activity = Activity::Media;
        app.media_lib.tab = crate::study_modules_ui::MediaTab::Downloads;
        app.media_lib.active = None;
        app.media_lib.selected_idx = 0; // row 0 focused; rows 1 & 2 unfocused
        app.media_lib.entries = (1..=3usize)
            .map(|n| crate::study_modules_ui::MediaEntry {
                title: format!("Anatomy lecture on the autonomic nervous system - Section {n:02}"),
                path: dir.join(format!("sec_{n:02}.mp3")),
                kind: "Audio",
                size_bytes: 1_048_576,
                transcript_path: None,
            })
            .collect();
        app.render_frame();
        let m1 = row_pixels(
            &app.fb,
            lay_tabs.margin_x,
            lay_tabs.content_y + (tab_row_h + lay_tabs.row_gap),
            lay_tabs.avail_w,
            tab_row_h,
        );
        let m2 = row_pixels(
            &app.fb,
            lay_tabs.margin_x,
            lay_tabs.content_y + 2 * (tab_row_h + lay_tabs.row_gap),
            lay_tabs.avail_w,
            tab_row_h,
        );
        assert_ne!(m1, m2, "Media filename rows should middle-ellipsize distinctly");

        // 3. YouTube Downloads (local video files) also middle-ellipsize distinctly
        app.activity = Activity::YouTube;
        app.youtube.tab = crate::youtube::YouTubeTab::Downloads;
        app.youtube.busy_status = None;
        app.youtube.selected_idx = 0; // row 0 focused; rows 1 & 2 unfocused
        app.youtube.downloads = (1..=3usize)
            .map(|n| crate::youtube::LocalVideoEntry {
                title: format!("Anatomy lecture on the autonomic nervous system - Section {n:02}"),
                path: dir.join(format!("yt_{n:02}.mp4")),
                size_bytes: 1_048_576,
            })
            .collect();
        app.render_frame();
        let y1 = row_pixels(
            &app.fb,
            lay_tabs.margin_x,
            lay_tabs.content_y + (tab_row_h + lay_tabs.row_gap),
            lay_tabs.avail_w,
            tab_row_h,
        );
        let y2 = row_pixels(
            &app.fb,
            lay_tabs.margin_x,
            lay_tabs.content_y + 2 * (tab_row_h + lay_tabs.row_gap),
            lay_tabs.avail_w,
            tab_row_h,
        );
        assert_ne!(y1, y2, "YouTube Downloads filename rows should middle-ellipsize distinctly");

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anki_review_vertical_scroll_clamps_without_blanking_or_breaking_long_cards() {
        let dir = std::env::temp_dir().join(format!("gnosis_scroll_clamp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();
        let clk = Box::new(DeterministicClock::new(now, 1));
        let mut app = StudyApp::open_with_size(&dir, clk, 320, 240).unwrap();
        let did = app.backend.seed_synthetic_deck("ScrollClampDeck", 2).unwrap();
        app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
        app.backend.select_deck(did).unwrap();
        app.refresh_current_card().unwrap();
        app.transition_activity(Activity::AnkiReview);
        let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
        let dock = compute_review_dock_layout(320, 240, app.text_scale, false);
        let vp = DirtyRect {
            x: 0,
            y: dock.vp_top as u32,
            w: 320,
            h: (dock.vp_bot - dock.vp_top) as u32,
        };
        let vp_start = (dock.vp_top as usize) * 320 * 4;
        let vp_end = (dock.vp_bot as usize) * 320 * 4;

        // Reveal on 320x240 and press D-pad Down 14 times: must clamp (never 1008) with visible content
        assert!(app.handle_action(AppAction::Reveal).ok);
        for _ in 0..14 {
            assert!(app.handle_action(AppAction::NavDown).ok);
        }
        let clamped_short = app.scroll_y;
        assert!(clamped_short < 1008, "short card overscrolled to {clamped_short}");
        assert!(app.is_grade_eligible(), "grade eligibility must remain intact");
        assert!(
            app.fb.count_non_bg_pixels(vp, pal.bg_canvas) > 0,
            "viewport went blank after 14 NavDown presses"
        );
        // Overshoot repaint must leave zero ghosts (identical to a clean render at clamped scroll_y)
        let after_overshoot = app.fb.pixels()[vp_start..vp_end].to_vec();
        app.render_frame();
        assert_eq!(
            &app.fb.pixels()[vp_start..vp_end],
            after_overshoot.as_slice(),
            "overshoot repaint left ghost pixels in viewport"
        );
        // NavUp after clamping stays visible and never goes negative
        assert!(app.handle_action(AppAction::NavUp).ok);
        assert!(app.scroll_y <= clamped_short && app.scroll_y >= 0);
        assert!(app.fb.count_non_bg_pixels(vp, pal.bg_canvas) > 0);

        // Stick vertical scroll: clamping on downward overshoot and no-op upward at top
        app.cached_doc = Some(ultrax_render::parse_html_document("<p>Short answer</p>", "", false));
        app.scroll_y = 0;
        app.render_frame();
        assert!(!app.handle_sticks(0, -100, 0, 0));
        assert_eq!(app.scroll_y, 0);
        assert!(app.handle_sticks(0, 100, 0, 0));
        app.render_frame();
        assert_eq!(app.scroll_y, 0);
        assert!(app.fb.count_non_bg_pixels(vp, pal.bg_canvas) > 0);

        // Long document still scrolls down, clamps at true height, and scrolls back up immediately
        let long_html: String = (0..20)
            .map(|i| format!("<p>Paragraph {i}: clinical study content for scrolling</p>"))
            .collect();
        app.cached_doc = Some(ultrax_render::parse_html_document(&long_html, "", false));
        app.scroll_y = 0;
        app.render_frame();
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.scroll_y, 72);
        for _ in 0..50 {
            assert!(app.handle_action(AppAction::NavDown).ok);
        }
        let max_long = app.scroll_y;
        assert!(max_long > 72 && max_long < 50 * 72, "unexpected long max_scroll={max_long}");
        assert!(
            app.fb.count_non_bg_pixels(vp, pal.bg_canvas) > 0,
            "long card viewport went blank at bottom"
        );
        assert!(app.handle_action(AppAction::NavDown).ok);
        assert_eq!(app.scroll_y, max_long);
        assert!(app.handle_action(AppAction::NavUp).ok);
        assert_eq!(app.scroll_y, (max_long - 72).max(0));
        assert!(app.fb.count_non_bg_pixels(vp, pal.bg_canvas) > 0);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn card_actions_quick_controls_and_saved_wifi_compact_list_regressions() {
        let mut tt = TrueTypeRenderer::load_default();
        for &(w, h) in &[(240u32, 320u32), (320, 240), (480, 320), (1024, 768)] {
            for &scale in &[TextScale::Default, TextScale::Large] {
                let ca = compute_modal_viewport_layout(w, h, scale, 760, 58, 4, 12, false, false, false);
                assert!(ca.max_vis >= 5 && ca.title_y + ca.title_lh.ceil() as u32 <= ca.list_y);
                assert!(ca.list_y + (ca.max_vis as u32 - 1) * ca.row_step + ca.row_h <= ca.panel.y + ca.panel.h);
                let (cs, ce) = compute_visible_window(12, 11, ca.max_vis);
                assert!(11 >= cs && 11 < ce);

                let qc = compute_modal_viewport_layout(w, h, scale, 760, 54, 4, 7, false, false, false);
                assert!(qc.max_vis >= 5 && qc.list_y + (qc.max_vis as u32 - 1) * qc.row_step + qc.row_h <= qc.panel.y + qc.panel.h);
                let (qs, qe) = compute_visible_window(7, 6, qc.max_vis);
                assert!(6 >= qs && 6 < qe);
                if w == 1024 && h == 768 {
                    assert_eq!(qc.max_vis, 7);
                    assert!(qc.panel.h + 112 <= h - 32);
                }
                let q_narrow = qc.tiny && w < 280;
                let q_rpx = if q_narrow { qc.row_px.min(12.5) } else { qc.row_px };
                let q_vpx = if q_narrow { qc.sub_px.min(11.0) } else { qc.sub_px };
                let q_pad = if qc.tiny { 8u32 } else if qc.compact { 12 } else { 18 };
                let q_gap = if qc.tiny { 6u32 } else if qc.compact { 10 } else { 14 };
                let q_avail = qc.inner_w.saturating_sub(q_pad * 2 + qc.icon_sz + q_gap);
                let open_w = tt.measure_text_width(q_vpx, 400, "Open >").ceil() as u32 + 2;
                for lbl in ["Return to Home", "Power & restart"] {
                    let lw = tt.measure_text_width(q_rpx, 500, lbl).ceil() as u32 + 2;
                    assert!(lw + (if qc.tiny { 6 } else { 10 }) + open_w <= q_avail, "{lbl} clipped at {w}x{h} {scale:?}");
                }

                let sw = compute_saved_wifi_layout(w, h, scale);
                assert!(sw.max_vis >= 5 && sw.title_y + sw.title_lh.ceil() as u32 <= sw.content_top);
                assert!(sw.content_top + (sw.max_vis as u32 - 1) * sw.row_step + sw.row_h <= h);
                let (ws, we) = compute_visible_window(6, 5, sw.max_vis);
                assert!(5 >= ws && 5 < we);
                let sw_avail = sw.avail_w.saturating_sub(sw.ic_pad * 2 + sw.icon_sz + sw.ic_gap);
                let act_w = tt.measure_text_width(sw.meta_px, 400, "Forget >").ceil() as u32 + 2;
                let name_w = sw_avail.saturating_sub(act_w + sw.col_gap);
                let s1 = format_framed_middle_ellipsis("", "Medical-Campus-Clinic-North-5G", "", name_w as f32, &mut |s| tt.measure_text_width(sw.row_px, 500, s));
                let s2 = format_framed_middle_ellipsis("", "Medical-Campus-Clinic-South-2G", "", name_w as f32, &mut |s| tt.measure_text_width(sw.row_px, 500, s));
                assert!(s1.starts_with("Med") && s1.ends_with("-5G") && s2.ends_with("-2G") && s1 != s2);
                assert_eq!(tt.ellipsize_to_width(name_w as f32, sw.row_px, 500, &s1), s1);
                let cands = [("Forget all saved networks", "4 networks >"), ("Forget all saved", "4 networks >"), ("Forget all", "4 networks >"), ("Forget all", "4 >")];
                let (fl, fv) = fit_saved_wifi_pair(sw_avail, sw.col_gap, sw.row_px, sw.meta_px, &cands, |px, wt, s| tt.measure_text_width(px, wt, s));
                assert!(fl.contains("all") && fv.ends_with('>'));
                if w == 1024 {
                    assert_eq!(fl, "Forget all saved networks");
                }
            }
        }

        let dir = std::env::temp_dir().join(format!("gnosis_list_repair_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = StudyApp::open_with_size(&dir, Box::new(DeterministicClock::new(1_760_003_100, 100)), 320, 240).unwrap();
        app.text_scale = TextScale::Large;
        let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);

        app.overlay = Overlay::CardActions;
        app.overlay_idx = 11;
        app.render_frame();
        let ca = compute_modal_viewport_layout(320, 240, TextScale::Large, 760, 58, 4, 12, false, false, false);
        assert!(app.fb.count_non_bg_pixels(DirtyRect { x: ca.panel.x + ca.pad_x, y: ca.list_y + (ca.max_vis as u32 - 1) * ca.row_step, w: ca.inner_w, h: ca.row_h }, pal.bg_elevated) > 0);

        app.overlay = Overlay::QuickControls;
        app.overlay_idx = 6;
        app.render_frame();
        let qc = compute_modal_viewport_layout(320, 240, TextScale::Large, 760, 54, 4, 7, false, false, false);
        assert!(app.fb.count_non_bg_pixels(DirtyRect { x: qc.panel.x + qc.pad_x, y: qc.list_y + (qc.max_vis as u32 - 1) * qc.row_step, w: qc.inner_w, h: qc.row_h }, pal.bg_elevated) > 0);

        app.overlay = Overlay::None;
        app.activity = Activity::Settings;
        app.settings_page = SettingsPage::SavedWifi;
        app.saved_wifi_ssids = vec!["Medical-Campus-Hospital-Wing-01".into(), "Medical-Campus-Hospital-Wing-02".into(), "Medical-Campus-Hospital-Wing-03".into()];
        app.settings_sub_idx = 3;
        app.render_frame();
        let sw = compute_saved_wifi_layout(320, 240, TextScale::Large);
        let row_px_bytes = |fb: &Framebuffer, y: u32| -> Vec<u8> {
            let stride = fb.width() as usize * 4;
            (0..sw.row_h).flat_map(|dy| fb.pixels()[((y + dy) as usize * stride + sw.margin_x as usize * 4)..((y + dy) as usize * stride + (sw.margin_x + sw.avail_w) as usize * 4)].iter().copied()).collect()
        };
        let r0 = row_px_bytes(&app.fb, sw.content_top);
        let r1 = row_px_bytes(&app.fb, sw.content_top + sw.row_step);
        assert_ne!(r0, r1, "shared-prefix SavedWifi SSIDs must render distinctly");
        assert!(app.fb.count_non_bg_pixels(DirtyRect { x: sw.margin_x, y: sw.content_top + 3 * sw.row_step, w: sw.avail_w, h: sw.row_h }, pal.bg_canvas) > 0);
        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deck_options_back_save_failure_preserves_dirty_ui_and_permits_retry() {
        let dir = std::env::temp_dir().join(format!("gnosis_deck_opts_save_retry_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();
        let mut app = StudyApp::open_with_size(&dir, Box::new(DeterministicClock::new(now, 1)), 480, 320).unwrap();
        let did = app.backend.seed_synthetic_deck("SaveRetryDeck", 2).unwrap();
        app.open_deck_options_for(did, Activity::DeckSelect).unwrap();

        let (orig_pid, orig_new) = {
            let ui = app.deck_options_ui.as_ref().unwrap();
            (ui.snap.preset_id, ui.snap.new_per_day)
        };
        assert!(app.handle_action(AppAction::NavRight).ok);
        let edited_new = orig_new + 5;
        {
            let ui = app.deck_options_ui.as_mut().unwrap();
            assert!(ui.dirty);
            assert_eq!(ui.snap.new_per_day, edited_new);
            ui.switch_tab(crate::deck_options::DeckOptionsTab::Fsrs);
            ui.row_idx = 2;
            // Force deterministic save error (nonexistent preset id)
            ui.snap.preset_id = 999_999;
        }

        let fail = app.handle_action(AppAction::Back);
        assert!(!fail.ok, "B with broken preset id must fail");
        assert!(fail.message.contains("Save failed") && fail.message.contains("[B]"));
        assert_eq!(app.toast.as_deref(), Some(fail.message.as_str()));
        assert_eq!(app.activity, Activity::DeckOptions, "must stay in DeckOptions on save failure");
        {
            let ui = app.deck_options_ui.as_ref().expect("dirty UI must not be lost on save failure");
            assert!(ui.dirty);
            assert_eq!(ui.tab, crate::deck_options::DeckOptionsTab::Fsrs);
            assert_eq!(ui.row_idx, 2);
            assert_eq!(ui.snap.new_per_day, edited_new);
        }

        // Resolve fault and retry [B]: must persist edits and close cleanly
        app.deck_options_ui.as_mut().unwrap().snap.preset_id = orig_pid;
        let retry = app.handle_action(AppAction::Back);
        assert!(retry.ok, "retry [B] should succeed: {}", retry.message);
        assert_eq!(app.activity, Activity::DeckSelect);
        assert!(app.deck_options_ui.is_none());
        assert_eq!(app.toast.as_deref(), Some("Saved deck options"));
        assert_eq!(app.backend.get_deck_options(did).unwrap().new_per_day, edited_new);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deck_options_dirty_preset_switch_blocked_without_auto_saving_shared_preset() {
        let dir = std::env::temp_dir().join(format!("gnosis_deck_opts_switch_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemStudyClock::new().wall_unix_secs();
        let mut app = StudyApp::open_with_size(&dir, Box::new(DeterministicClock::new(now, 1)), 480, 320).unwrap();
        let did = app.backend.seed_synthetic_deck("SwitchGuardDeck", 2).unwrap();
        app.open_deck_options_for(did, Activity::DeckSelect).unwrap();

        let (orig_pid, orig_new) = {
            let ui = app.deck_options_ui.as_ref().unwrap();
            (ui.snap.preset_id, ui.snap.new_per_day)
        };
        let other_pid = orig_pid + 100;
        {
            let ui = app.deck_options_ui.as_mut().unwrap();
            ui.snap.preset_use_count = 2;
            ui.snap.all_presets.push((other_pid, "AltPreset".into(), 1));
        }

        // Dirty an option, then move to Presets -> Active preset (row 0)
        assert!(app.handle_action(AppAction::NavRight).ok);
        let edited_new = orig_new + 5;
        {
            let ui = app.deck_options_ui.as_mut().unwrap();
            ui.switch_tab(crate::deck_options::DeckOptionsTab::Presets);
            ui.row_idx = 0;
        }

        for act in [AppAction::NavLeft, AppAction::NavRight, AppAction::Confirm] {
            let out = app.handle_action(act);
            assert!(!out.ok, "{act:?} must be blocked while dirty");
            assert!(out.message.contains("Save changes to preset"), "missing guidance: {}", out.message);
            assert_eq!(app.toast.as_deref(), Some(out.message.as_str()));
            let ui = app.deck_options_ui.as_ref().unwrap();
            assert!(ui.dirty);
            assert_eq!(ui.snap.preset_id, orig_pid);
            assert_eq!(ui.snap.new_per_day, edited_new);
            assert_eq!(
                app.backend.get_deck_options(did).unwrap().new_per_day,
                orig_new,
                "must not auto-save dirty edits to shared preset"
            );
        }

        // Defense-in-depth: direct SwitchPreset effect is also blocked while dirty
        let direct = app.handle_deck_options_effect(crate::deck_options::DeckOptionsEffect::SwitchPreset(other_pid));
        assert!(direct.is_err());
        assert!(app.deck_options_ui.as_ref().unwrap().dirty);
        assert_eq!(app.backend.get_deck_options(did).unwrap().new_per_day, orig_new);

        // Save via row 1 ("Save changes to preset"), then clean switch succeeds
        assert!(app.handle_action(AppAction::NavDown).ok);
        let saved = app.handle_action(AppAction::Confirm);
        assert!(saved.ok, "explicit save should succeed: {}", saved.message);
        assert!(!app.deck_options_ui.as_ref().unwrap().dirty);
        assert_eq!(app.backend.get_deck_options(did).unwrap().new_per_day, edited_new);
        let clean_sw = app.handle_deck_options_effect(crate::deck_options::DeckOptionsEffect::SwitchPreset(orig_pid));
        assert!(clean_sw.is_ok(), "clean preset switch should succeed: {clean_sw:?}");

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_empty_downloads_confirm_cancel_non_empty_and_footers() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_empty_dl_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = StudyApp::open_with_size(
            &dir,
            Box::new(DeterministicClock::new(1_760_005_000, 100)),
            320,
            240,
        )
        .unwrap();
        app.youtube.cookies_path = dir.join("private_secrets/youtube/cookies.txt");
        app.youtube.record_search_history("cardiology");

        // Entry stays on empty Downloads with opt-in keep_screen_on=false and zero network jobs
        app.transition_activity(Activity::YouTube);
        assert_eq!(app.youtube.tab, crate::youtube::YouTubeTab::Downloads);
        assert!(app.youtube.downloads.is_empty());
        assert!(!app.youtube.keep_screen_on_video);
        assert!(app.youtube.active_job.is_none());

        // Confirm on empty Downloads opens the normal Search keyboard
        let confirm = app.handle_action(AppAction::Confirm);
        assert!(confirm.ok, "empty Downloads Confirm should open Search: {}", confirm.message);
        assert_ne!(confirm.message, "No offline video selected");
        assert_eq!(app.overlay, Overlay::Osk);
        assert_eq!(
            app.osk.as_ref().map(|o| &o.purpose),
            Some(&crate::osk::OskPurpose::YouTubeSearch)
        );
        assert_eq!(app.youtube.tab, crate::youtube::YouTubeTab::Search);
        assert_eq!(app.youtube.selected_idx, 0);
        assert!(app.youtube.active_job.is_none());

        // Cancel leaves Search available without submitting or clearing history
        let cancel = app.handle_action(AppAction::Back);
        assert!(cancel.ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.osk.is_none());
        assert_eq!(app.activity, Activity::YouTube);
        assert_eq!(app.youtube.tab, crate::youtube::YouTubeTab::Search);
        assert_eq!(app.youtube.selected_idx, 0);
        assert!(app.youtube.active_job.is_none());
        assert_eq!(app.youtube.search_history, vec!["cardiology".to_string()]);

        // Tab controls and B Back from empty Downloads still work
        assert!(app.handle_action(AppAction::NavRight).ok);
        assert_eq!(app.youtube.tab, crate::youtube::YouTubeTab::Downloads);
        assert!(app.handle_action(AppAction::Back).ok);
        assert_eq!(app.activity, Activity::Home);

        // Non-empty Downloads still attempts playback instead of opening Search OSK
        app.transition_activity(Activity::YouTube);
        app.youtube.tab = crate::youtube::YouTubeTab::Downloads;
        app.youtube.downloads.push(crate::youtube::LocalVideoEntry {
            title: "Offline Lecture".into(),
            path: dir.join("Videos/offline_lecture.mp4"),
            size_bytes: 1024,
        });
        let play = app.handle_action(AppAction::Confirm);
        assert_ne!(app.overlay, Overlay::Osk);
        assert!(app.osk.is_none());
        assert_eq!(app.youtube.tab, crate::youtube::YouTubeTab::Downloads);
        assert_ne!(play.message, "No offline video selected");
        app.youtube.player.stop();

        // Copy & footer invariants (no hardcoded paths, no Screen On: OFF, no misleading history heading)
        for tiny in [true, false] {
            let msg = youtube_empty_downloads_message(tiny);
            assert!(msg.contains("Search") && msg.contains("Y") && msg.to_ascii_lowercase().contains("download"));
            assert!(!msg.contains("/data/") && !msg.contains("/Videos"));
        }
        for w in [320u32, 640u32] {
            let hdr = youtube_search_history_heading(w);
            assert!(!hdr.contains("Filter Downloads") && !hdr.contains("Y Clear"));
        }

        // Check idle footers for empty Downloads, populated Downloads, and Search states
        app.youtube.tab = crate::youtube::YouTubeTab::Downloads;
        let pop_dl_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(pop_dl_foot[0].contains("A Play") && pop_dl_foot[0].contains("Y Actions"));
        app.youtube.downloads.clear();
        let empty_dl_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(empty_dl_foot[0].contains("A Search") && !empty_dl_foot[0].contains("Open/Play"));

        app.youtube.tab = crate::youtube::YouTubeTab::Search;
        app.youtube.selected_idx = 0;
        let hist_row0_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(hist_row0_foot[0].contains("A New Search"));
        app.youtube.selected_idx = 1;
        let hist_row1_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(hist_row1_foot[0].contains("A Search Again"));

        app.youtube.search_results.push(crate::youtube::YouTubeSearchResult {
            video_id: "abc123".into(),
            title: "ECG Basics".into(),
            channel: "Med".into(),
            duration_secs: 120,
            url: "https://www.youtube.com/watch?v=abc123".into(),
        });
        let res_row1_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(res_row1_foot[0].contains("A Play") && res_row1_foot[0].contains("Download"));
        app.youtube.search_results.clear();
        app.youtube.search_history.clear();
        app.youtube.selected_idx = 0;
        let empty_search_foot = youtube_idle_footer_candidates(&app.youtube);
        assert!(empty_search_foot[0].contains("A Search"));

        for cands in [
            empty_dl_foot,
            pop_dl_foot,
            hist_row0_foot,
            hist_row1_foot,
            res_row1_foot,
            empty_search_foot,
        ] {
            for c in cands {
                assert!(!c.contains("Screen On") && !c.contains("Scr:"), "ambiguous footer: {c}");
            }
        }

        // Compact readability on 320x240 (Normal & Large): footer fits without overflow or overlap
        app.youtube.record_search_history("cardiology");
        let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
        for scale in [TextScale::Default, TextScale::Large] {
            app.text_scale = scale;
            let lay = compute_browse_screen_layout(320, 240, scale, true);
            for tab in [crate::youtube::YouTubeTab::Downloads, crate::youtube::YouTubeTab::Search] {
                app.youtube.tab = tab;
                app.youtube.selected_idx = 0;
                app.toast = None;
                app.render_frame();
                let cands = youtube_idle_footer_candidates(&app.youtube);
                let chosen = fit_concise_footer_text(&mut app.tt, lay.avail_w as f32, lay.foot_px, &cands);
                assert!(
                    app.tt.measure_text_width(lay.foot_px, 400, chosen) <= lay.avail_w as f32 + 1.0,
                    "footer overflowed at 320x240 {scale:?} {tab:?}: {chosen}"
                );
                assert!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect {
                            x: lay.margin_x,
                            y: lay.content_y,
                            w: lay.avail_w,
                            h: lay.content_bottom.saturating_sub(lay.content_y),
                        },
                        pal.bg_canvas
                    ) > 20
                );
                assert_eq!(
                    app.fb.count_non_bg_pixels(
                        DirtyRect {
                            x: lay.margin_x,
                            y: lay.content_bottom,
                            w: lay.avail_w,
                            h: lay.foot_y.saturating_sub(lay.content_bottom),
                        },
                        pal.bg_canvas
                    ),
                    0
                );
            }
        }

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct SharedTestClock(Arc<DeterministicClock>);

    impl StudyClock for SharedTestClock {
        fn wall_unix_secs(&self) -> i64 {
            self.0.wall_unix_secs()
        }
        fn mono_secs(&self) -> u64 {
            self.0.mono_secs()
        }
    }

    #[test]
    fn top_status_refresh_time_battery_and_minute_edge_wake() {
        let dir = std::env::temp_dir().join(format!("gnosis_status_time_batt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 1_760_000_000 % 60 == 20 (40s to next minute)
        let clk = Arc::new(DeterministicClock::new(1_760_000_000, 100));
        let mut app = StudyApp::open_with_size(&dir, Box::new(SharedTestClock(Arc::clone(&clk))), 320, 240).unwrap();
        app.display_timeout_mins = 5;
        app.last_input_at = Instant::now();
        app.timezone_idx = 0;
        app.last_telemetry.battery_capacity_pct = Some(60);
        app.transition_activity(Activity::Home);
        app.render_frame();

        // Same minute: no dirty redraw, idle 5000ms wake
        clk.advance(25); // ss = 45
        assert!(!app.tick_periodic());
        assert_eq!(app.next_wake_timeout_ms(false), 5000);

        // Near minute edge (ss = 58): bound once to 2000ms, preserving shorter toast deadlines
        clk.advance(13); // ss = 58
        assert!(!app.tick_periodic());
        assert_eq!(app.next_wake_timeout_ms(false), 2000);
        app.toast = Some("Notice".into());
        app.toast_until = Some(Instant::now() + Duration::from_millis(120));
        let toast_wake = app.next_wake_timeout_ms(false);
        assert!((1..=130).contains(&toast_wake), "toast deadline must win: {toast_wake}ms");
        app.clear_toast();

        // Minute rollover triggers one dirty refresh then returns to idle 5000ms
        clk.advance(2); // ss = 00 (next minute)
        assert!(app.tick_periodic(), "minute rollover must mark visible Home dirty");
        app.render_frame();
        assert!(!app.tick_periodic(), "must not busy-loop after render");
        assert_eq!(app.next_wake_timeout_ms(false), 5000);

        // Clock edit (backward) and timezone edit both mark visible bar dirty once
        app.manual_clock_anchor = Some((clk.wall_unix_secs() - 120, clk.mono_secs()));
        assert!(app.tick_periodic(), "backward manual clock edit must refresh status bar");
        app.render_frame();
        assert!(!app.tick_periodic());
        app.timezone_idx = 1;
        assert!(app.tick_periodic(), "timezone edit must refresh status bar");
        app.render_frame();
        assert!(!app.tick_periodic());

        // Cached telemetry update without battery % change must not redraw Home; % drop must
        app.last_telemetry.battery_power_mw = Some(1450);
        assert!(!app.tick_periodic(), "unchanged battery % must not redraw Home");
        app.last_telemetry.battery_capacity_pct = Some(59);
        assert!(app.tick_periodic(), "battery % change must refresh visible Home");
        app.render_frame();
        assert!(!app.tick_periodic());

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn top_status_refresh_wifi_icons_hidden_surfaces_and_screen_idle() {
        use crate::sys_tools::WifiConnectionState;

        let dir = std::env::temp_dir().join(format!("gnosis_status_wifi_idle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 1_760_000_038 % 60 == 58 (2s to next minute)
        let clk = Arc::new(DeterministicClock::new(1_760_000_038, 100));
        let mut app = StudyApp::open_with_size(&dir, Box::new(SharedTestClock(Arc::clone(&clk))), 320, 240).unwrap();
        app.display_timeout_mins = 5;
        app.last_input_at = Instant::now();
        app.last_telemetry.battery_capacity_pct = Some(60);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Scanning;
        app.transition_activity(Activity::Home);
        app.render_frame();
        assert_eq!(app.next_wake_timeout_ms(false), 2000);

        // Same-icon transient Wi-Fi transitions must not redraw; visual icon transitions must
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Joining { ssid: "saved network".into() };
        assert!(!app.tick_periodic());
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Joining { ssid: "Lab".into() };
        assert!(!app.tick_periodic());

        *app.wifi_state.lock().unwrap() = WifiConnectionState::Online;
        assert!(app.tick_periodic(), "Joining -> Online icon change must refresh");
        app.render_frame();
        assert!(!app.tick_periodic());

        *app.wifi_state.lock().unwrap() = WifiConnectionState::AddressAcquired;
        assert!(app.tick_periodic(), "Online -> Local icon change must refresh");
        app.render_frame();
        *app.wifi_state.lock().unwrap() = WifiConnectionState::LocalOnly;
        assert!(!app.tick_periodic(), "AddressAcquired -> LocalOnly shares icon");

        *app.wifi_state.lock().unwrap() = WifiConnectionState::SignInRequired { portal_url: None };
        assert!(app.tick_periodic(), "Local -> Attention icon change must refresh");
        app.render_frame();
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Failed("timeout".into());
        assert!(!app.tick_periodic(), "SignInRequired -> Failed shares icon");

        *app.wifi_state.lock().unwrap() = WifiConnectionState::Off;
        assert!(app.tick_periodic(), "Attention -> Off icon change must refresh");
        app.render_frame();
        assert!(!app.tick_periodic());

        // Hidden/fullscreen surfaces keep 5000ms/1000ms wake, no redraws, OSK cache & review arm intact
        app.osk = Some(crate::osk::OskState::new(
            "Wi-Fi Password",
            crate::osk::OskPurpose::WifiPassphrase { ssid: "Lab".into() },
            "abc",
            true,
        ));
        app.overlay = Overlay::Osk;
        app.render_frame();
        assert_eq!(app.next_wake_timeout_ms(false), 5000);
        clk.advance(60);
        app.last_telemetry.battery_capacity_pct = Some(55);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Online;
        assert!(!app.tick_periodic(), "OSK must ignore hidden status bar changes");
        let full_before = app.full_frame_renders;
        let partial_before = app.osk_partial_renders;
        assert!(app.handle_action(AppAction::NavRight).ok);
        assert_eq!(app.full_frame_renders, full_before);
        assert_eq!(app.osk_partial_renders, partial_before + 1);
        app.overlay = Overlay::None;
        app.osk = None;

        // AnkiReview (no status strip): preserves armed grading and 5000ms idle wake
        let did = app.backend.seed_synthetic_deck("StatusReview", 1).unwrap();
        app.backend.select_deck(did).unwrap();
        app.refresh_current_card().unwrap();
        app.transition_activity(Activity::AnkiReview);
        assert!(app.handle_action(AppAction::Reveal).ok);
        app.render_frame();
        app.mark_frame_presented();
        assert!(app.is_grade_eligible());
        assert_eq!(app.next_wake_timeout_ms(false), 5000);
        clk.advance(60);
        app.last_telemetry.battery_capacity_pct = Some(54);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Off;
        assert!(!app.tick_periodic());
        assert!(app.is_grade_eligible());

        // Fullscreen Slides & fullscreen YouTube video suppress status wakes/redraws
        app.transition_activity(Activity::Slides);
        app.slides.open_doc = Some(crate::slides::OpenPdfDoc {
            path: dir.join("s.pdf"),
            rel_key: "s.pdf".into(),
            title: "Deck".into(),
            page_count: 3,
            current_page: 1,
            aspect: 1.5,
            zoom: 1.0,
            pan_x: 0,
            pan_y: 0,
            night_invert: false,
            show_hud: false,
            hud_deadline: None,
        });
        assert_eq!(app.next_wake_timeout_ms(false), 5000);
        clk.advance(60);
        app.last_telemetry.battery_capacity_pct = Some(53);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Online;
        assert!(!app.tick_periodic());
        app.slides.open_doc = None;

        app.transition_activity(Activity::YouTube);
        app.youtube.player.snapshot.running = true;
        app.youtube.player.snapshot.vid_enabled = true;
        assert_eq!(app.next_wake_timeout_ms(false), 1000);
        clk.advance(60);
        app.last_telemetry.battery_capacity_pct = Some(52);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Off;
        assert!(!app.tick_periodic());
        app.youtube.player.snapshot.running = false;
        app.youtube.player.snapshot.vid_enabled = false;

        // ScreenOff on Home: no redraws and 5000ms idle wake
        app.transition_activity(Activity::Home);
        app.render_frame();
        app.display_state = DisplayPowerState::ScreenOff;
        let renders_before = app.full_frame_renders;
        clk.advance(60);
        app.last_telemetry.battery_capacity_pct = Some(51);
        *app.wifi_state.lock().unwrap() = WifiConnectionState::Online;
        assert_eq!(app.next_wake_timeout_ms(false), 5000);
        assert!(!app.tick_periodic());
        assert_eq!(app.full_frame_renders, renders_before);

        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_controls_footer_context_hints_and_metrics_all_profiles() {
        let mut tt = TrueTypeRenderer::load_default();
        let kinds = [
            QuickControlKind::Brightness,
            QuickControlKind::Volume,
            QuickControlKind::AudioOutput,
            QuickControlKind::Theme,
            QuickControlKind::Network,
            QuickControlKind::Home,
            QuickControlKind::Power,
        ];
        let profiles = [
            (240u32, 320u32),
            (320, 240),
            (480, 320),
            (480, 800),
            (640, 480),
            (1024, 768),
            (1280, 720),
        ];
        for &(w, h) in &profiles {
            for &scale in &[TextScale::Small, TextScale::Default, TextScale::Large] {
                let lay = compute_modal_viewport_layout(w, h, scale, 760, 54, 4, kinds.len(), false, false, false);
                assert!(lay.max_vis >= 5, "lost visible rows at {w}x{h} {scale:?}");
                for &kind in &kinds {
                    let qf = compute_quick_controls_footer_layout(h, &lay, kind, |px, wt, s| {
                        tt.measure_text_width(px, wt, s)
                    });
                    assert!(!qf.lines.is_empty(), "hidden footer at {w}x{h} {scale:?} {kind:?}");
                    assert!(qf.foot_px >= 10.5 && (!lay.compact || qf.foot_px <= 16.0));
                    if !lay.compact {
                        assert!(qf.foot_px >= 16.0, "footer too small at {w}x{h} {scale:?}");
                    }
                    assert!(qf.panel.x + qf.panel.w <= w && qf.panel.y + qf.panel.h <= h);
                    let last_row_bot = qf.list_y + (lay.max_vis as u32 - 1) * lay.row_step + lay.row_h;
                    assert!(last_row_bot < qf.divider_y, "row overlaps divider at {w}x{h} {scale:?} {kind:?}");
                    assert!(qf.divider_y < qf.foot_y, "divider overlaps footer at {w}x{h} {scale:?} {kind:?}");
                    let foot_bot = qf.foot_y + (qf.lines.len() as u32 - 1) * qf.line_step + qf.foot_lh.ceil() as u32;
                    assert!(foot_bot <= qf.panel.y + qf.panel.h, "footer clips panel at {w}x{h} {scale:?} {kind:?}");
                    for &line in &qf.lines {
                        let mw = tt.measure_text_width(qf.foot_px, 400, line);
                        assert!(mw <= lay.inner_w as f32, "overflow '{line}' ({mw:.1} > {}) at {w}x{h} {scale:?}", lay.inner_w);
                        assert_eq!(
                            tt.ellipsize_to_width(lay.inner_w as f32, qf.foot_px, 400, line),
                            line,
                            "ellipsized '{line}' at {w}x{h} {scale:?} {kind:?}"
                        );
                    }
                    let joined = qf.lines.join(" ");
                    assert!(
                        !joined.contains("L1") && !joined.contains("START") && !joined.contains("FN") && !joined.contains("Reset Zoom"),
                        "unrelated shortcut leaked: {joined}"
                    );
                    assert!(joined.contains("Close") && joined.contains("B/") && (joined.contains("SELECT") || joined.contains("SEL")));
                    match kind {
                        QuickControlKind::Brightness | QuickControlKind::Volume => {
                            assert!(joined.contains("Left/Right") || joined.contains("L/R"));
                            assert!(joined.contains("A/B/"), "A closes slider rows, must not claim A adjusts: {joined}");
                            assert!(!joined.contains("A Adjust") && !joined.contains("A Toggle") && !joined.contains("A Confirm"));
                        }
                        QuickControlKind::AudioOutput | QuickControlKind::Theme | QuickControlKind::Network => {
                            assert!((joined.contains("Left/Right") || joined.contains("L/R")) && joined.contains("A "));
                        }
                        QuickControlKind::Home | QuickControlKind::Power => {
                            assert!(joined.contains("A "));
                            assert!(!joined.contains("Left/Right") && !joined.contains("L/R"), "no-op L/R leaked: {joined}");
                        }
                    }
                }
            }
        }

        // Smoke-render across themes at 1024x768 Large and 320x240 Large + verify A behavior on Brightness
        let dir = std::env::temp_dir().join(format!("gnosis_qc_footer_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = StudyApp::open_with_size(&dir, Box::new(DeterministicClock::new(1_760_004_100, 100)), 1024, 768).unwrap();
        app.text_scale = TextScale::Large;
        for &mode in &[ThemeMode::Light, ThemeMode::Dark, ThemeMode::PureLight, ThemeMode::TrueBlack] {
            app.theme_mode = mode;
            let pal = ThemePalette::for_mode_and_accent(app.theme_mode, app.accent_color);
            let lay = compute_modal_viewport_layout(1024, 768, TextScale::Large, 760, 54, 4, 7, false, false, false);
            for idx in 0..7 {
                app.overlay = Overlay::QuickControls;
                app.overlay_idx = idx;
                app.render_frame();
                let kind = app.quick_controls_items()[idx].kind;
                let qf = compute_quick_controls_footer_layout(768, &lay, kind, |px, wt, s| tt.measure_text_width(px, wt, s));
                let foot_r = DirtyRect {
                    x: qf.panel.x + lay.pad_x,
                    y: qf.foot_y,
                    w: lay.inner_w,
                    h: (qf.panel.y + qf.panel.h).saturating_sub(qf.foot_y),
                };
                assert!(app.fb.count_non_bg_pixels(foot_r, pal.bg_elevated) > 0, "empty footer at 1024x768 {mode:?} row {idx}");
            }
        }
        app.overlay = Overlay::QuickControls;
        app.overlay_idx = 0;
        let b_before = app.brightness_pct;
        assert!(app.handle_action(AppAction::Confirm).ok);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.brightness_pct, b_before);
        let _ = app.close();

        let mut small = StudyApp::open_with_size(&dir, Box::new(DeterministicClock::new(1_760_004_200, 100)), 320, 240).unwrap();
        small.text_scale = TextScale::Large;
        small.overlay = Overlay::QuickControls;
        small.overlay_idx = 4;
        small.render_frame();
        let pal_s = ThemePalette::for_mode_and_accent(small.theme_mode, small.accent_color);
        let lay_s = compute_modal_viewport_layout(320, 240, TextScale::Large, 760, 54, 4, 7, false, false, false);
        let qf_s = compute_quick_controls_footer_layout(240, &lay_s, QuickControlKind::Network, |px, wt, s| tt.measure_text_width(px, wt, s));
        let foot_s = DirtyRect {
            x: qf_s.panel.x + lay_s.pad_x,
            y: qf_s.foot_y,
            w: lay_s.inner_w,
            h: (qf_s.panel.y + qf_s.panel.h).saturating_sub(qf_s.foot_y),
        };
        assert!(small.fb.count_non_bg_pixels(foot_s, pal_s.bg_elevated) > 0, "empty footer on 320x240 Large");
        let _ = small.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
