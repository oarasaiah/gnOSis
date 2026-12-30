#![allow(dead_code)]
//! Real optional YouTube module (§15):
//! - Async background Discovery/Search & Signed-In Feeds via `yt-dlp` (zero UI-thread freezes, instant cancel)
//! - H.264 <=480p + 2ch stereo AAC format preference tuned for RK3326 + 2ch ALSA codecs
//! - Offline Search History persisted atomically in `/data/study/youtube_search_history.json`
//! - Optional on-device Login via private `cookies.txt` stored `0600` in `/data/secrets/youtube/cookies.txt`
//!   (excluded from Files, backups, and logs; deleted cleanly on Sign Out or module Disable)
//! - Supervised `mpv` IPC playback isolated from local Media playback
//! - Complete process-group teardown on Disable (reaps both `yt-dlp` and `mpv`, zero sockets/timers left behind)

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::mpv_ipc::{classify_ytdlp_stderr_reason, MpvController, MpvPollUpdate};
use crate::sys_tools::AudioOutput;

static YTDLP_AVAILABLE_CACHE: OnceLock<bool> = OnceLock::new();
static NEXT_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default)]
struct ProcessState {
    cancelled: bool,
    pid: Option<u32>,
}

/// Synchronized cancellation and process-group kill control for a single `yt-dlp` job.
/// Prevents missed kills before PID registration and prevents publication after cancel/disable.
#[derive(Clone)]
struct ProcessCancelGate {
    state: Arc<Mutex<ProcessState>>,
    cancel_flag: Arc<AtomicBool>,
    legacy_pid_slot: Arc<Mutex<Option<u32>>>,
}

impl ProcessCancelGate {
    fn new() -> Self {
        Self::with_legacy_pid_slot(Arc::new(Mutex::new(None)))
    }

    fn with_legacy_pid_slot(legacy_pid_slot: Arc<Mutex<Option<u32>>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ProcessState::default())),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            legacy_pid_slot,
        }
    }

    fn is_cancelled(&self) -> bool {
        if self.cancel_flag.load(Ordering::SeqCst) {
            return true;
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }

    fn cancel_and_kill(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        let pid_to_kill = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            g.cancelled = true;
            g.pid.take()
        };
        if let Some(pid) = pid_to_kill {
            kill_process_group(pid);
        }
        kill_pid_slot(&self.legacy_pid_slot);
    }
}

struct DoneGuard(Arc<AtomicBool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Exclusive per-download staging directory under `<videos_dir>/.yt_staging/tmp/` that isolates
/// temporary storage (beyond Media's depth-2 scan) and cleans up all staged files and intermediate
/// `yt-dlp` fragments automatically on exit, error, or cancel.
struct UniqueStagingDir {
    dir: PathBuf,
}

impl UniqueStagingDir {
    fn create(videos_dir: &Path) -> Result<Self, String> {
        let base = videos_dir.join(".yt_staging").join("tmp");
        let pid = std::process::id();
        for _ in 0..128 {
            std::fs::create_dir_all(&base).map_err(|e| format!("mkdir staging: {e}"))?;
            let seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = base.join(format!("job_{pid}_{seq}_{ts}"));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        || e.kind() == std::io::ErrorKind::NotFound =>
                {
                    continue;
                }
                Err(e) => return Err(format!("mkdir unique staging dir: {e}")),
            }
        }
        Err("Could not allocate unique staging directory".into())
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for UniqueStagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        if let Some(tmp_dir) = self.dir.parent() {
            let _ = std::fs::remove_dir(tmp_dir);
            if let Some(staging_root) = tmp_dir.parent() {
                let _ = std::fs::remove_dir(staging_root);
            }
        }
    }
}

pub const DEFAULT_YOUTUBE_COOKIES_PATH: &str = "/data/secrets/youtube/cookies.txt";
pub const MAX_SEARCH_HISTORY: usize = 50;
pub const MAX_COOKIES_BYTES: usize = 512 * 1024;
pub const METADATA_JOB_TIMEOUT: Duration = Duration::from_secs(60);

const YTDLP_METADATA_TIMEOUT_ARGS: &[&str] = &[
    "--socket-timeout",
    "12",
    "--retries",
    "1",
    "--extractor-retries",
    "1",
];

/// Prefer H.264 (`avc1`) <=480p + 2-channel stereo AAC (`mp4a`) for smooth RK3326 playback
/// and native 2ch ALSA output, falling back gracefully to muxed mp4 or generic <=480p.
pub const VIDEO_480P_FMT: &str = "bv*[height<=480][vcodec^=avc1]+ba[acodec^=mp4a][audio_channels<=2]/bv*[height<=480][vcodec^=avc1]+ba[audio_channels<=2]/bv*[height<=480][vcodec^=avc1]+ba/b[height<=480][ext=mp4]/bv*[height<=480]+ba/b[height<=480]/b";
pub const AUDIO_ONLY_FMT: &str = "ba[acodec^=mp4a][audio_channels<=2]/ba[audio_channels<=2]/ba[ext=m4a]/ba/b";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeTab {
    Home,
    Subscriptions,
    Search,
    Downloads,
    Account,
}

impl YouTubeTab {
    pub const ALL: [YouTubeTab; 5] = [
        YouTubeTab::Home,
        YouTubeTab::Subscriptions,
        YouTubeTab::Search,
        YouTubeTab::Downloads,
        YouTubeTab::Account,
    ];

    pub fn label(self) -> &'static str {
        match self {
            YouTubeTab::Home => "Home",
            YouTubeTab::Subscriptions => "Subs",
            YouTubeTab::Search => "Search",
            YouTubeTab::Downloads => "Downloads",
            YouTubeTab::Account => "Account",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeAccountAction {
    ImportLocalCookies,
    LoadHomeFeed,
    DeleteLocalCookies,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YouTubeAccountRow {
    pub action: YouTubeAccountAction,
    pub label: &'static str,
    pub destructive: bool,
}

#[derive(Debug, Clone)]
pub struct LocalVideoEntry {
    pub title: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct YouTubeSearchResult {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub duration_secs: u64,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub video_url: String,
    pub audio_url: Option<String>,
    pub user_agent: Option<String>,
}

pub enum YouTubeBgOutcome {
    SearchDone {
        query: String,
        results: Result<Vec<YouTubeSearchResult>, String>,
    },
    FeedDone {
        tab: YouTubeTab,
        results: Result<Vec<YouTubeSearchResult>, String>,
    },
    ResolveDone {
        title: String,
        audio_only: bool,
        audio_out: AudioOutput,
        resolved: Result<ResolvedStream, String>,
    },
    DownloadDone {
        title: String,
        audio_only: bool,
        result: Result<PathBuf, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeMetadataJobKind {
    Search,
    Feed,
    Resolve,
}

impl YouTubeMetadataJobKind {
    fn timeout_message(self) -> &'static str {
        match self {
            Self::Search => "YouTube search timed out — check Wi-Fi and retry",
            Self::Feed => "YouTube feed timed out — check Wi-Fi and retry",
            Self::Resolve => "YouTube stream lookup timed out — check Wi-Fi and retry",
        }
    }

    fn disconnected_message(self) -> &'static str {
        match self {
            Self::Search => "YouTube search stopped unexpectedly — retry",
            Self::Feed => "YouTube feed stopped unexpectedly — retry",
            Self::Resolve => "YouTube stream lookup stopped unexpectedly — retry",
        }
    }
}

pub struct YouTubeBgJob {
    pub label: String,
    pub kind: YouTubeMetadataJobKind,
    pub deadline: Instant,
    pub cancel: Arc<AtomicBool>,
    pub child_pid: Arc<Mutex<Option<u32>>>,
    pub rx: mpsc::Receiver<YouTubeBgOutcome>,
}

pub struct YouTubeState {
    pub videos_dir: PathBuf,
    pub history_path: PathBuf,
    pub cookies_path: PathBuf,
    pub tab: YouTubeTab,
    pub selected_idx: usize,
    pub search_query: String,
    pub search_history: Vec<String>,
    pub search_results: Vec<YouTubeSearchResult>,
    pub home_results: Vec<YouTubeSearchResult>,
    pub subs_results: Vec<YouTubeSearchResult>,
    pub downloads: Vec<LocalVideoEntry>,
    pub status_message: String,
    pub busy_status: Option<String>,
    pub player: MpvController,
    pub active_job: Option<YouTubeBgJob>,
    pub active_download_pid: Arc<Mutex<Option<u32>>>,
    pub active_download_rx: Option<mpsc::Receiver<YouTubeBgOutcome>>,
    pub keep_screen_on_video: bool,
    active_job_gate: Option<ProcessCancelGate>,
    active_download_gate: Option<ProcessCancelGate>,
    active_download_done: Option<Arc<AtomicBool>>,
    active_download_used_cookies: bool,
    #[cfg(test)]
    test_ytdlp_bin: Option<String>,
}

impl YouTubeState {
    pub fn new(videos_dir: PathBuf) -> Self {
        let history_path = videos_dir
            .parent()
            .unwrap_or(&videos_dir)
            .join("youtube_search_history.json");
        Self::with_paths(
            videos_dir,
            history_path,
            PathBuf::from(DEFAULT_YOUTUBE_COOKIES_PATH),
        )
    }

    pub fn with_paths(videos_dir: PathBuf, history_path: PathBuf, cookies_path: PathBuf) -> Self {
        let search_history = load_search_history(&history_path);
        let mut st = Self {
            videos_dir,
            history_path,
            cookies_path,
            tab: YouTubeTab::Downloads,
            selected_idx: 0,
            search_query: String::new(),
            search_history,
            search_results: Vec::new(),
            home_results: Vec::new(),
            subs_results: Vec::new(),
            downloads: Vec::new(),
            status_message: String::new(),
            busy_status: None,
            player: MpvController::new(),
            active_job: None,
            active_download_pid: Arc::new(Mutex::new(None)),
            active_download_rx: None,
            keep_screen_on_video: false, // Default OFF (§12)
            active_job_gate: None,
            active_download_gate: None,
            active_download_done: None,
            active_download_used_cookies: false,
            #[cfg(test)]
            test_ytdlp_bin: None,
        };
        st.refresh_downloads();
        st
    }

    fn ytdlp_bin(&self) -> String {
        #[cfg(test)]
        if let Some(ref b) = self.test_ytdlp_bin {
            return b.clone();
        }
        "yt-dlp".to_string()
    }

    /// Cached check for `yt-dlp` availability (probed ONCE per process — NEVER inside render loops!).
    pub fn ytdlp_available() -> bool {
        *YTDLP_AVAILABLE_CACHE.get_or_init(|| {
            // Fast path: check standard executable paths before spawning Python zipapp
            for p in ["/usr/local/bin/yt-dlp", "/usr/bin/yt-dlp"] {
                if Path::new(p).is_file() {
                    return true;
                }
            }
            Command::new("yt-dlp")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
    }

    /// Returns true when a non-empty regular private cookie file is present locally.
    /// File existence does NOT verify that the online YouTube session is active or valid.
    pub fn has_local_cookies(&self) -> bool {
        std::fs::symlink_metadata(&self.cookies_path)
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
            .unwrap_or(false)
    }

    /// Compatibility alias for `has_local_cookies()` (local file presence only; unverified online).
    pub fn is_signed_in(&self) -> bool {
        self.has_local_cookies()
    }

    /// Single source of truth for Account tab row labels, focus count, and actions.
    pub fn account_rows(&self) -> Vec<YouTubeAccountRow> {
        if self.has_local_cookies() {
            vec![
                YouTubeAccountRow {
                    action: YouTubeAccountAction::ImportLocalCookies,
                    label: "Replace local cookies",
                    destructive: false,
                },
                YouTubeAccountRow {
                    action: YouTubeAccountAction::LoadHomeFeed,
                    label: "Load Home feed",
                    destructive: false,
                },
                YouTubeAccountRow {
                    action: YouTubeAccountAction::DeleteLocalCookies,
                    label: "Delete local cookies",
                    destructive: true,
                },
            ]
        } else {
            vec![YouTubeAccountRow {
                action: YouTubeAccountAction::ImportLocalCookies,
                label: "Import staged cookies",
                destructive: false,
            }]
        }
    }

    pub fn cookie_count(&self) -> usize {
        std::fs::read(&self.cookies_path)
            .ok()
            .and_then(|raw| validate_youtube_cookies(&raw).ok())
            .unwrap_or(0)
    }

    /// Validates and installs a Netscape `cookies.txt` payload into private `0600` storage (§15).
    /// Never logs cookie values or claims verified online sign-in from file presence alone.
    pub fn import_cookies_bytes(&mut self, raw: &[u8]) -> Result<usize, String> {
        let count = validate_youtube_cookies(raw)?;
        ultrax_storage::write_atomic_durable_private(&self.cookies_path, raw)
            .map_err(|e| format!("save private YouTube cookies: {e}"))?;
        self.status_message = format!("Saved {count} local YouTube cookies privately (0600, unverified)");
        Ok(count)
    }

    /// Imports cookies from an owner-staged file, writes privately (`0600`), and deletes the staged source.
    /// Reports source cleanup failures explicitly after persisting the private `0600` copy.
    pub fn import_cookies_from_file(&mut self, src: &Path) -> Result<usize, String> {
        let meta = std::fs::symlink_metadata(src).map_err(|e| format!("stat cookie file: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("Refusing non-regular or symlink cookie file".into());
        }
        if meta.len() as usize > MAX_COOKIES_BYTES {
            return Err("Cookie file exceeds 512 KiB limit".into());
        }
        let raw = std::fs::read(src).map_err(|e| format!("read cookie file: {e}"))?;
        let count = self.import_cookies_bytes(&raw)?;
        let same_file = match (
            std::fs::canonicalize(src),
            std::fs::canonicalize(&self.cookies_path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => src == self.cookies_path,
        };
        if !same_file {
            if let Err(e) = std::fs::remove_file(src) {
                let msg = format!(
                    "Saved {count} local YouTube cookies privately (0600), but failed to remove staged source file ({e}); delete it manually"
                );
                self.status_message = msg.clone();
                return Err(msg);
            }
        }
        Ok(count)
    }

    /// Imports cookies from a previously fingerprinted staged file after verifying it has not
    /// changed since confirmation opened, writes privately (`0600`), and deletes the staged source.
    pub fn import_verified_staged_cookie_file(
        &mut self,
        expected: &crate::inbox::StagedFileFingerprint,
    ) -> Result<usize, String> {
        let raw = expected.read_verified(MAX_COOKIES_BYTES)?;
        let count = self.import_cookies_bytes(&raw)?;
        let same_file = match (
            std::fs::canonicalize(&expected.path),
            std::fs::canonicalize(&self.cookies_path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => expected.path == self.cookies_path,
        };
        if !same_file {
            if let Err(e) = std::fs::remove_file(&expected.path) {
                let msg = format!(
                    "Saved {count} local YouTube cookies privately (0600), but failed to remove staged source file ({e}); delete it manually"
                );
                self.status_message = msg.clone();
                return Err(msg);
            }
        }
        Ok(count)
    }

    /// Deletes local private `cookies.txt`, clears session feeds, and cancels pending jobs
    /// (including any credential-using background download).
    pub fn sign_out(&mut self) -> Result<(), String> {
        self.cancel_active_job();
        if self.active_download_used_cookies {
            self.cancel_active_download();
        }
        if self.cookies_path.exists() {
            std::fs::remove_file(&self.cookies_path)
                .map_err(|e| format!("remove private cookies: {e}"))?;
        }
        self.home_results.clear();
        self.subs_results.clear();
        self.selected_idx = 0;
        self.clamp_selection();
        self.status_message = "Local YouTube cookies deleted".into();
        Ok(())
    }

    pub fn record_search_history(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            return;
        }
        let q_low = q.to_ascii_lowercase();
        self.search_history.retain(|h| h.to_ascii_lowercase() != q_low);
        self.search_history.insert(0, q.to_string());
        self.search_history.truncate(MAX_SEARCH_HISTORY);
        let _ = save_search_history(&self.history_path, &self.search_history);
    }

    pub fn clear_search_history(&mut self) {
        self.search_history.clear();
        let _ = save_search_history(&self.history_path, &self.search_history);
        self.status_message = "Cleared offline search history".into();
    }

    pub fn remove_search_history_at(&mut self, idx: usize) {
        if idx < self.search_history.len() {
            self.search_history.remove(idx);
            let _ = save_search_history(&self.history_path, &self.search_history);
        }
    }

    /// Offline helper: filters local downloaded videos matching a saved search query.
    pub fn filter_downloads_for_query(&self, query: &str) -> Vec<LocalVideoEntry> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.downloads.clone();
        }
        self.downloads
            .iter()
            .filter(|d| d.title.to_ascii_lowercase().contains(&q))
            .cloned()
            .collect()
    }

    pub fn refresh_downloads(&mut self) {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.videos_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "mp4" | "mkv" | "webm" | "m4a" | "opus" | "mp3") {
                        let title = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Video")
                            .to_string();
                        let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                        out.push(LocalVideoEntry {
                            title,
                            path: p,
                            size_bytes,
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        self.downloads = out;
        self.clamp_selection();
    }

    /// Number of selectable rows on the active tab.
    pub fn current_list_len(&self) -> usize {
        match self.tab {
            YouTubeTab::Downloads => self.downloads.len(),
            YouTubeTab::Search => {
                // Row 0 is always "New Search..."
                if !self.search_results.is_empty() {
                    1 + self.search_results.len()
                } else {
                    1 + self.search_history.len()
                }
            }
            YouTubeTab::Home => self.home_results.len(),
            YouTubeTab::Subscriptions => self.subs_results.len(),
            YouTubeTab::Account => self.account_rows().len(),
        }
    }

    pub fn clamp_selection(&mut self) {
        let len = self.current_list_len();
        if len == 0 {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
        }
    }

    pub fn nav_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn nav_down(&mut self) {
        let len = self.current_list_len();
        if len > 0 {
            self.selected_idx = (self.selected_idx + 1).min(len - 1);
        }
    }

    /// Returns the currently focused online YouTube result across Home / Subs / Search tabs.
    pub fn selected_online_item(&self) -> Option<&YouTubeSearchResult> {
        match self.tab {
            YouTubeTab::Search => {
                if self.selected_idx == 0 {
                    None
                } else {
                    self.search_results.get(self.selected_idx - 1)
                }
            }
            YouTubeTab::Home => self.home_results.get(self.selected_idx),
            YouTubeTab::Subscriptions => self.subs_results.get(self.selected_idx),
            _ => None,
        }
    }

    /// Cancels any active background search / resolve / feed job and reaps its `yt-dlp` process group.
    pub fn cancel_active_job(&mut self) -> bool {
        self.cancel_active_job_with_message("Cancelled YouTube request".into())
    }

    fn cancel_active_job_with_message(&mut self, msg: String) -> bool {
        let gate = self.active_job_gate.take();
        let job = self.active_job.take();
        if gate.is_none() && job.is_none() {
            self.busy_status = None;
            return false;
        }
        if let Some(g) = gate {
            g.cancel_and_kill();
        }
        if let Some(j) = job {
            j.cancel.store(true, Ordering::SeqCst);
            kill_pid_slot(&j.child_pid);
        }
        self.busy_status = None;
        self.status_message = msg;
        true
    }

    /// Returns true if a background download task is currently running.
    pub fn is_download_in_progress(&self) -> bool {
        if let Some(done) = self.active_download_done.as_ref() {
            !done.load(Ordering::SeqCst)
        } else {
            self.active_download_rx.is_some()
        }
    }

    /// Cancels any active background download (even before PID registration), kills its process
    /// group, prevents post-cancel publication, and detaches state so future downloads can start.
    pub fn cancel_active_download(&mut self) -> bool {
        let had = self.active_download_gate.is_some()
            || self.active_download_rx.is_some()
            || self.active_download_done.is_some();
        if let Some(gate) = self.active_download_gate.take() {
            gate.cancel_and_kill();
        }
        kill_pid_slot(&self.active_download_pid);
        self.active_download_pid = Arc::new(Mutex::new(None));
        self.active_download_rx = None;
        self.active_download_done = None;
        self.active_download_used_cookies = false;
        had
    }

    fn drain_finished_download(&mut self) {
        if let Some(rx) = self.active_download_rx.take() {
            if let Ok(YouTubeBgOutcome::DownloadDone { result: Ok(_), .. }) = rx.try_recv() {
                self.refresh_downloads();
            }
        }
        self.active_download_gate = None;
        self.active_download_done = None;
        self.active_download_used_cookies = false;
        self.active_download_pid = Arc::new(Mutex::new(None));
    }

    /// Starts an asynchronous YouTube search (zero UI stall) and immediately records offline history.
    pub fn start_search_async(&mut self, query: &str) -> Result<String, String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("Search query is empty".into());
        }
        self.record_search_history(q);
        self.search_query = q.to_string();
        self.cancel_active_job();

        let cookies = if self.is_signed_in() {
            Some(self.cookies_path.clone())
        } else {
            None
        };
        let ytdlp_bin = self.ytdlp_bin();
        let q_owned = q.to_string();
        let gate = ProcessCancelGate::new();
        let (tx, rx) = mpsc::channel();
        let gate_bg = gate.clone();

        std::thread::spawn(move || {
            let res = run_ytdlp_flat_list_controlled(
                &ytdlp_bin,
                &format!("ytsearch10:{q_owned}"),
                cookies.as_deref(),
                None,
                &gate_bg,
            );
            if !gate_bg.is_cancelled() {
                let _ = tx.send(YouTubeBgOutcome::SearchDone {
                    query: q_owned,
                    results: res,
                });
            }
        });

        let msg = format!("Searching YouTube for '{q}'...");
        self.busy_status = Some(msg.clone());
        self.status_message = msg.clone();
        self.active_job = Some(YouTubeBgJob {
            label: msg.clone(),
            kind: YouTubeMetadataJobKind::Search,
            deadline: Instant::now() + METADATA_JOB_TIMEOUT,
            cancel: Arc::clone(&gate.cancel_flag),
            child_pid: Arc::clone(&gate.legacy_pid_slot),
            rx,
        });
        self.active_job_gate = Some(gate);
        Ok(msg)
    }

    /// Fetches signed-in Home (`:ytrecommended`) or Subscriptions (`:ytsubs`) asynchronously.
    pub fn start_fetch_feed_async(&mut self, tab: YouTubeTab) -> Result<String, String> {
        if !self.has_local_cookies() {
            return Err("Import local cookies on Account first to load personal feeds".into());
        }
        let target = match tab {
            YouTubeTab::Home => ":ytrecommended",
            YouTubeTab::Subscriptions => ":ytsubs",
            _ => return Err("Feed fetch only applies to Home or Subs".into()),
        };
        self.cancel_active_job();
        let cookies = self.cookies_path.clone();
        let ytdlp_bin = self.ytdlp_bin();
        let gate = ProcessCancelGate::new();
        let (tx, rx) = mpsc::channel();
        let gate_bg = gate.clone();

        std::thread::spawn(move || {
            let res =
                run_ytdlp_flat_list_controlled(&ytdlp_bin, target, Some(&cookies), Some(15), &gate_bg);
            if !gate_bg.is_cancelled() {
                let _ = tx.send(YouTubeBgOutcome::FeedDone { tab, results: res });
            }
        });

        let msg = format!("Loading YouTube {}...", tab.label());
        self.busy_status = Some(msg.clone());
        self.status_message = msg.clone();
        self.active_job = Some(YouTubeBgJob {
            label: msg.clone(),
            kind: YouTubeMetadataJobKind::Feed,
            deadline: Instant::now() + METADATA_JOB_TIMEOUT,
            cancel: Arc::clone(&gate.cancel_flag),
            child_pid: Arc::clone(&gate.legacy_pid_slot),
            rx,
        });
        self.active_job_gate = Some(gate);
        Ok(msg)
    }

    /// Plays a local download immediately, OR resolves an online stream asynchronously (zero UI stall).
    pub fn start_play_selected_async(
        &mut self,
        audio_only: bool,
        audio_out: AudioOutput,
    ) -> Result<String, String> {
        if self.tab == YouTubeTab::Downloads {
            let Some(v) = self.downloads.get(self.selected_idx).cloned() else {
                return Err("No offline video selected".into());
            };
            self.player.start(
                &v.path.to_string_lossy(),
                &v.title,
                audio_only,
                0.0,
                1.0,
                audio_out,
                None,
                None,
            )?;
            self.status_message = format!("Starting offline: {}", v.title);
            return Ok(self.status_message.clone());
        }

        let Some(item) = self.selected_online_item().cloned() else {
            return Err("No video selected".into());
        };
        self.cancel_active_job();

        let cookies = if self.is_signed_in() {
            Some(self.cookies_path.clone())
        } else {
            None
        };
        let ytdlp_bin = self.ytdlp_bin();
        let gate = ProcessCancelGate::new();
        let (tx, rx) = mpsc::channel();
        let gate_bg = gate.clone();
        let url = item.url.clone();
        let title = item.title.clone();

        std::thread::spawn(move || {
            let resolved =
                resolve_stream_info_controlled(&ytdlp_bin, &url, audio_only, cookies.as_deref(), &gate_bg);
            if !gate_bg.is_cancelled() {
                let _ = tx.send(YouTubeBgOutcome::ResolveDone {
                    title,
                    audio_only,
                    audio_out,
                    resolved,
                });
            }
        });

        let msg = format!(
            "Loading {}: {}...",
            if audio_only { "audio" } else { "480p video" },
            item.title
        );
        self.busy_status = Some(msg.clone());
        self.status_message = msg.clone();
        self.active_job = Some(YouTubeBgJob {
            label: msg.clone(),
            kind: YouTubeMetadataJobKind::Resolve,
            deadline: Instant::now() + METADATA_JOB_TIMEOUT,
            cancel: Arc::clone(&gate.cancel_flag),
            child_pid: Arc::clone(&gate.legacy_pid_slot),
            rx,
        });
        self.active_job_gate = Some(gate);
        Ok(msg)
    }

    /// Starts a background download of the focused online item into `/data/study/Videos`.
    /// Rejects starting a second download while another transfer is still in progress.
    pub fn start_download_selected_async(&mut self, audio_only: bool) -> Result<String, String> {
        let Some(item) = self.selected_online_item().cloned() else {
            return Err("Select a YouTube video first".into());
        };
        if self.is_download_in_progress() {
            let msg = "A YouTube download is already in progress — wait for it to finish".to_string();
            self.status_message = msg.clone();
            return Err(msg);
        }
        if self.active_download_rx.is_some() || self.active_download_done.is_some() {
            self.drain_finished_download();
        }

        let vdir = self.videos_dir.clone();
        let pid_slot = Arc::new(Mutex::new(None));
        let gate = ProcessCancelGate::with_legacy_pid_slot(Arc::clone(&pid_slot));
        let done = Arc::new(AtomicBool::new(false));
        let cookies = if self.has_local_cookies() {
            Some(self.cookies_path.clone())
        } else {
            None
        };
        let used_cookies = cookies.is_some();
        let ytdlp_bin = self.ytdlp_bin();
        let title = item.title.clone();
        let url = item.url.clone();
        let (tx, rx) = mpsc::channel();

        // Retain cancellation/status handles BEFORE spawning the worker thread.
        self.active_download_pid = pid_slot;
        self.active_download_gate = Some(gate.clone());
        self.active_download_done = Some(Arc::clone(&done));
        self.active_download_used_cookies = used_cookies;
        self.active_download_rx = Some(rx);

        std::thread::spawn(move || {
            let _done_guard = DoneGuard(done);
            let res = Self::download_item_blocking_inner(
                &ytdlp_bin,
                &vdir,
                &url,
                &title,
                audio_only,
                cookies.as_deref(),
                &gate,
            );
            if !gate.is_cancelled() {
                let _ = tx.send(YouTubeBgOutcome::DownloadDone {
                    title,
                    audio_only,
                    result: res,
                });
            }
        });

        let msg = format!(
            "Downloading {}: {}...",
            if audio_only { "audio" } else { "480p video" },
            item.title
        );
        self.status_message = msg.clone();
        Ok(msg)
    }

    /// Polls supervised YouTube `mpv` clock, diagnostics, and shutdown events (shared with Media).
    pub fn poll_player(&mut self) -> MpvPollUpdate {
        let upd = self.player.poll_status(std::time::Duration::from_secs(1));
        if let Some(ref exit) = upd.exit {
            self.status_message = exit.message.clone();
        }
        upd
    }

    /// Polls any completed async YouTube job (search, feed, resolve-and-play, download).
    /// Returns `Some(toast_msg)` when state changed and UI should redraw.
    pub fn poll_bg_jobs(&mut self) -> Option<String> {
        self.poll_bg_jobs_at(Instant::now())
    }

    fn poll_bg_jobs_at(&mut self, now: Instant) -> Option<String> {
        let mut toast_out = None;

        let active_poll = self
            .active_job
            .as_ref()
            .map(|job| (job.rx.try_recv(), job.deadline, job.kind));
        if let Some((res, deadline, kind)) = active_poll {
            match res {
                Ok(outcome) => {
                    self.active_job = None;
                    self.active_job_gate = None;
                    self.busy_status = None;
                    match outcome {
                        YouTubeBgOutcome::SearchDone { query, results } => match results {
                            Ok(list) => {
                                let n = list.len();
                                self.search_query = query.clone();
                                self.search_results = list;
                                self.selected_idx = if n > 0 { 1 } else { 0 };
                                let msg = format!("Found {n} results for '{query}'");
                                self.status_message = msg.clone();
                                toast_out = Some(msg);
                            }
                            Err(e) => {
                                self.status_message = e.clone();
                                toast_out = Some(e);
                            }
                        },
                        YouTubeBgOutcome::FeedDone { tab, results } => match results {
                            Ok(list) => {
                                let n = list.len();
                                match tab {
                                    YouTubeTab::Home => self.home_results = list,
                                    YouTubeTab::Subscriptions => self.subs_results = list,
                                    _ => {}
                                }
                                self.selected_idx = 0;
                                let msg = format!("Loaded {n} items in {}", tab.label());
                                self.status_message = msg.clone();
                                toast_out = Some(msg);
                            }
                            Err(e) => {
                                self.status_message = e.clone();
                                toast_out = Some(e);
                            }
                        },
                        YouTubeBgOutcome::ResolveDone {
                            title,
                            audio_only,
                            audio_out,
                            resolved,
                        } => match resolved {
                            Ok(stream) => {
                                match self.player.start_with_headers(
                                    &stream.video_url,
                                    &title,
                                    audio_only,
                                    0.0,
                                    1.0,
                                    audio_out,
                                    None,
                                    stream.audio_url.as_deref(),
                                    stream.user_agent.as_deref(),
                                ) {
                                    Ok(()) => {
                                        let msg = format!(
                                            "Starting {}: {title}",
                                            if audio_only { "audio" } else { "480p video" }
                                        );
                                        self.status_message = msg.clone();
                                        toast_out = Some(msg);
                                    }
                                    Err(e) => {
                                        self.status_message = e.clone();
                                        toast_out = Some(e);
                                    }
                                }
                            }
                            Err(e) => {
                                self.status_message = e.clone();
                                toast_out = Some(e);
                            }
                        },
                        YouTubeBgOutcome::DownloadDone { .. } => {}
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    if now >= deadline {
                        let msg = kind.timeout_message().to_string();
                        self.cancel_active_job_with_message(msg.clone());
                        toast_out = Some(msg);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let msg = kind.disconnected_message().to_string();
                    self.cancel_active_job_with_message(msg.clone());
                    toast_out = Some(msg);
                }
            }
        }

        if let Some(rx) = self.active_download_rx.as_ref() {
            match rx.try_recv() {
                Ok(YouTubeBgOutcome::DownloadDone {
                    title,
                    audio_only,
                    result,
                }) => {
                    self.active_download_rx = None;
                    self.active_download_gate = None;
                    self.active_download_done = None;
                    self.active_download_used_cookies = false;
                    self.active_download_pid = Arc::new(Mutex::new(None));
                    match result {
                        Ok(_) => {
                            self.refresh_downloads();
                            let msg = format!(
                                "Saved {}: {title}",
                                if audio_only { "audio" } else { "video" }
                            );
                            self.status_message = msg.clone();
                            toast_out = Some(msg);
                        }
                        Err(e) => {
                            self.status_message = e.clone();
                            toast_out = Some(e);
                        }
                    }
                }
                Ok(_) | Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_download_rx = None;
                    self.active_download_gate = None;
                    self.active_download_done = None;
                    self.active_download_used_cookies = false;
                    self.active_download_pid = Arc::new(Mutex::new(None));
                }
            }
        }

        toast_out
    }

    /// Synchronous helper retained for direct CLI/test usage.
    pub fn run_search(&mut self, query: &str) -> Result<usize, String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("Search query is empty".into());
        }
        self.record_search_history(q);
        self.search_query = q.to_string();
        let cookies = if self.is_signed_in() {
            Some(self.cookies_path.as_path())
        } else {
            None
        };
        let dummy_pid = Arc::new(Mutex::new(None));
        let results = run_ytdlp_flat_list(&format!("ytsearch10:{q}"), cookies, None, &dummy_pid)?;
        let n = results.len();
        self.search_results = results;
        self.selected_idx = if n > 0 { 1 } else { 0 };
        self.status_message = format!("Found {n} results for '{q}'");
        Ok(n)
    }

    /// Resolves a direct stream URL via `yt-dlp` (H.264 <=480p + 2ch stereo AAC, or stereo audio-only).
    pub fn resolve_stream_urls(
        video_url: &str,
        audio_only: bool,
    ) -> Result<(String, Option<String>), String> {
        let dummy = Arc::new(Mutex::new(None));
        let info = resolve_stream_info(video_url, audio_only, None, &dummy)?;
        Ok((info.video_url, info.audio_url))
    }

    /// Downloads a selected video (<=480p H.264 mp4) or audio-only track into private staging, then
    /// publishes atomically into `/data/study/Videos` so it replays completely offline (§15).
    pub fn download_item_blocking(
        videos_dir: &Path,
        video_url: &str,
        title: &str,
        audio_only: bool,
        pid_slot: &Arc<Mutex<Option<u32>>>,
    ) -> Result<PathBuf, String> {
        Self::download_item_blocking_with_cookies(
            videos_dir, video_url, title, audio_only, None, pid_slot,
        )
    }

    pub fn download_item_blocking_with_cookies(
        videos_dir: &Path,
        video_url: &str,
        title: &str,
        audio_only: bool,
        cookies: Option<&Path>,
        pid_slot: &Arc<Mutex<Option<u32>>>,
    ) -> Result<PathBuf, String> {
        let gate = ProcessCancelGate::with_legacy_pid_slot(Arc::clone(pid_slot));
        Self::download_item_blocking_inner(
            "yt-dlp",
            videos_dir,
            video_url,
            title,
            audio_only,
            cookies,
            &gate,
        )
    }

    fn download_item_blocking_inner(
        ytdlp_bin: &str,
        videos_dir: &Path,
        video_url: &str,
        title: &str,
        audio_only: bool,
        cookies: Option<&Path>,
        gate: &ProcessCancelGate,
    ) -> Result<PathBuf, String> {
        if gate.is_cancelled() {
            return Err("Download cancelled".into());
        }
        let staging_dir = UniqueStagingDir::create(videos_dir)?;
        let safe_stem: String = title
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect::<String>()
            .trim()
            .to_string();
        let stem = if safe_stem.is_empty() {
            "youtube_clip".to_string()
        } else {
            safe_stem
        };
        let ext = if audio_only { "m4a" } else { "mp4" };
        let staged = staging_dir.path().join(format!("{stem}.{ext}"));
        let fmt = if audio_only {
            AUDIO_ONLY_FMT
        } else {
            VIDEO_480P_FMT
        };

        let mut cmd = Command::new(ytdlp_bin);
        cmd.args([
            "-4",
            "--ignore-config",
            "--no-warnings",
            "--no-playlist",
            "--no-part",
            "--merge-output-format",
            "mp4",
            "-f",
            fmt,
        ]);
        if let Some(cpath) = cookies {
            cmd.arg("--cookies").arg(cpath);
        }
        cmd.arg("-o")
            .arg(&staged)
            .arg("--")
            .arg(video_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let out = spawn_tracked_ytdlp_controlled(cmd, gate)?;
        if gate.is_cancelled() {
            return Err("Download cancelled".into());
        }
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(classify_ytdlp_stderr_reason(&err, "YouTube download failed"));
        }
        let sm = std::fs::symlink_metadata(&staged)
            .map_err(|_| "Download produced empty output".to_string())?;
        if sm.file_type().is_symlink() || !sm.is_file() || sm.len() == 0 {
            return Err("Download produced empty output".into());
        }

        // Sync staged data and ensure destination directory exists BEFORE taking the cancel lock
        // so cancellation / disable is never blocked on disk I/O.
        std::fs::create_dir_all(videos_dir).map_err(|e| format!("mkdir Videos: {e}"))?;
        sync_file_path(&staged)?;

        // Synchronize final cancel check with fast atomic no-replace metadata publication so
        // shutdown_and_reap_all() / sign_out() can never race with publishing a delayed file.
        let published = {
            let g = gate.state.lock().unwrap_or_else(|e| e.into_inner());
            if g.cancelled || gate.cancel_flag.load(Ordering::SeqCst) {
                return Err("Download cancelled".into());
            }
            publish_staged_no_clobber(&staged, videos_dir, &stem, ext)?
        };

        // Sync parent directory AFTER releasing the cancel lock.
        sync_parent_dir(videos_dir)?;
        Ok(published)
    }

    /// Clean module disable (§15): immediately kills & reaps YouTube's `mpv` AND any active `yt-dlp`
    /// job/download process groups, clears transient feeds/results, and leaves local Media untouched.
    pub fn shutdown_and_reap_all(&mut self) {
        self.cancel_active_job();
        self.cancel_active_download();
        self.player.stop();
        self.search_results.clear();
        self.home_results.clear();
        self.subs_results.clear();
        self.status_message = "YouTube stopped & cleaned up".into();
    }
}

fn sync_file_path(path: &Path) -> Result<(), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("open staged file for sync: {e}"))?;
    f.sync_all().map_err(|e| format!("sync staged file: {e}"))
}

fn sync_parent_dir(dir: &Path) -> Result<(), String> {
    let d = std::fs::File::open(dir).map_err(|e| format!("open Videos dir for sync: {e}"))?;
    match d.sync_all() {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(format!("sync Videos dir: {e}")),
    }
}

fn is_renameat2_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) || matches!(e.raw_os_error(), Some(22 | 38 | 95))
}

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64"
    )
))]
pub(crate) fn atomic_noreplace_rename(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::ffi::{c_char, c_long, CString};
    use std::os::unix::ffi::OsStrExt;

    #[cfg(target_arch = "x86_64")]
    const SYS_RENAMEAT2: c_long = 316;
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
    const SYS_RENAMEAT2: c_long = 276;
    #[cfg(target_arch = "x86")]
    const SYS_RENAMEAT2: c_long = 353;
    #[cfg(target_arch = "arm")]
    const SYS_RENAMEAT2: c_long = 382;

    const AT_FDCWD: c_long = -100;
    const RENAME_NOREPLACE: c_long = 1;

    extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
    }

    let c_src = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in source path")
    })?;
    let c_dst = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "NUL byte in destination path",
        )
    })?;
    let rc = unsafe {
        syscall(
            SYS_RENAMEAT2,
            AT_FDCWD,
            c_src.as_ptr() as *const c_char,
            AT_FDCWD,
            c_dst.as_ptr() as *const c_char,
            RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64"
    )
)))]
pub(crate) fn atomic_noreplace_rename(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "renameat2 RENAME_NOREPLACE unavailable on this platform",
    ))
}

/// Atomically publishes a staged file into `videos_dir` without ever clobbering an existing file
/// or exposing a partial file: uses Linux `renameat2(RENAME_NOREPLACE)` where supported, falls
/// back to atomic `hard_link` (+ staged unlink), and fails closed on unsupported filesystems.
fn publish_staged_no_clobber(
    staged: &Path,
    videos_dir: &Path,
    stem: &str,
    ext: &str,
) -> Result<PathBuf, String> {
    publish_staged_no_clobber_with(
        staged,
        videos_dir,
        stem,
        ext,
        atomic_noreplace_rename,
        |src, dst| {
            std::fs::hard_link(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        },
    )
}

fn publish_staged_no_clobber_with<FR, FL>(
    staged: &Path,
    videos_dir: &Path,
    stem: &str,
    ext: &str,
    mut rename_noreplace: FR,
    mut hard_link_publish: FL,
) -> Result<PathBuf, String>
where
    FR: FnMut(&Path, &Path) -> std::io::Result<()>,
    FL: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    std::fs::create_dir_all(videos_dir).map_err(|e| format!("mkdir Videos: {e}"))?;
    let mut use_hard_link_only = false;
    for n in 0..=9999u32 {
        let name = if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let candidate = videos_dir.join(name);
        if !use_hard_link_only {
            match rename_noreplace(staged, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(format!("publish download: staged file missing: {e}"));
                }
                Err(e) if is_renameat2_unsupported(&e) => {
                    use_hard_link_only = true;
                }
                Err(e) => {
                    return Err(format!(
                        "Could not safely publish download without overwriting existing files ({e})"
                    ));
                }
            }
        }
        match hard_link_publish(staged, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("publish download: staged file missing: {e}"));
            }
            Err(e) => {
                return Err(format!(
                    "Could not safely publish download without overwriting existing files (filesystem lacks atomic no-replace rename and hard-link support: {e})"
                ));
            }
        }
    }
    Err("publish download: too many existing files with the same name".into())
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let _ = kill(-(pid as i32), 9);
        let _ = kill(pid as i32, 9);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn kill_pid_slot(pid_slot: &Arc<Mutex<Option<u32>>>) {
    if let Ok(mut g) = pid_slot.lock() {
        if let Some(pid) = g.take() {
            kill_process_group(pid);
        }
    }
}

fn spawn_tracked_ytdlp(
    cmd: Command,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<std::process::Output, String> {
    let gate = ProcessCancelGate::with_legacy_pid_slot(Arc::clone(pid_slot));
    spawn_tracked_ytdlp_controlled(cmd, &gate)
}

fn spawn_tracked_ytdlp_controlled(
    mut cmd: Command,
    gate: &ProcessCancelGate,
) -> Result<std::process::Output, String> {
    if gate.is_cancelled() {
        return Err("YouTube request cancelled".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                extern "C" {
                    fn setsid() -> i32;
                }
                let _ = setsid();
                Ok(())
            });
        }
    }
    let mut child: Child = cmd
        .spawn()
        .map_err(|_| "yt-dlp unavailable (is yt-dlp installed?)".to_string())?;
    let child_pid = child.id();
    let cancelled_during_spawn = {
        let mut g = gate.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.cancelled || gate.cancel_flag.load(Ordering::SeqCst) {
            g.cancelled = true;
            true
        } else {
            g.pid = Some(child_pid);
            false
        }
    };
    if cancelled_during_spawn {
        kill_process_group(child_pid);
        let _ = child.wait();
        return Err("YouTube request cancelled".into());
    }
    if let Ok(mut lg) = gate.legacy_pid_slot.lock() {
        *lg = Some(child_pid);
    }

    let out = child
        .wait_with_output()
        .map_err(|_| "yt-dlp process failed".to_string())?;

    {
        let mut g = gate.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.pid == Some(child_pid) {
            g.pid = None;
        }
    }
    if let Ok(mut lg) = gate.legacy_pid_slot.lock() {
        if *lg == Some(child_pid) {
            *lg = None;
        }
    }
    if gate.is_cancelled() {
        return Err("YouTube request cancelled".into());
    }
    Ok(out)
}

fn run_ytdlp_flat_list(
    target: &str,
    cookies: Option<&Path>,
    playlist_end: Option<usize>,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<Vec<YouTubeSearchResult>, String> {
    let gate = ProcessCancelGate::with_legacy_pid_slot(Arc::clone(pid_slot));
    run_ytdlp_flat_list_controlled("yt-dlp", target, cookies, playlist_end, &gate)
}

fn run_ytdlp_flat_list_controlled(
    ytdlp_bin: &str,
    target: &str,
    cookies: Option<&Path>,
    playlist_end: Option<usize>,
    gate: &ProcessCancelGate,
) -> Result<Vec<YouTubeSearchResult>, String> {
    let mut cmd = Command::new(ytdlp_bin);
    cmd.args([
        "-4",
        "--ignore-config",
        "--no-warnings",
        "--flat-playlist",
        "--dump-single-json",
    ]);
    cmd.args(YTDLP_METADATA_TIMEOUT_ARGS);
    if let Some(lim) = playlist_end {
        cmd.arg("--playlist-end").arg(lim.to_string());
    }
    if let Some(cpath) = cookies {
        cmd.arg("--cookies").arg(cpath);
    }
    cmd.arg("--")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = spawn_tracked_ytdlp_controlled(cmd, gate)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(classify_ytdlp_stderr_reason(
            &err,
            "YouTube request failed (check Wi-Fi)",
        ));
    }
    parse_ytdlp_search_json(&String::from_utf8_lossy(&out.stdout))
}

pub fn resolve_stream_info(
    video_url: &str,
    audio_only: bool,
    cookies: Option<&Path>,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<ResolvedStream, String> {
    let gate = ProcessCancelGate::with_legacy_pid_slot(Arc::clone(pid_slot));
    resolve_stream_info_controlled("yt-dlp", video_url, audio_only, cookies, &gate)
}

fn resolve_stream_info_controlled(
    ytdlp_bin: &str,
    video_url: &str,
    audio_only: bool,
    cookies: Option<&Path>,
    gate: &ProcessCancelGate,
) -> Result<ResolvedStream, String> {
    let fmt = if audio_only {
        AUDIO_ONLY_FMT
    } else {
        VIDEO_480P_FMT
    };
    let mut cmd = Command::new(ytdlp_bin);
    cmd.args([
        "-4",
        "--ignore-config",
        "--no-warnings",
        "--no-playlist",
        "-f",
        fmt,
        "--dump-single-json",
    ]);
    cmd.args(YTDLP_METADATA_TIMEOUT_ARGS);
    if let Some(cpath) = cookies {
        cmd.arg("--cookies").arg(cpath);
    }
    cmd.arg("--")
        .arg(video_url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = spawn_tracked_ytdlp_controlled(cmd, gate)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(classify_ytdlp_stderr_reason(
            &err,
            "Could not resolve YouTube stream",
        ));
    }
    parse_resolved_stream_json(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_resolved_stream_json(raw: &str) -> Result<ResolvedStream, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("parse yt-dlp stream JSON: {e}"))?;

    if let Some(rf) = val.get("requested_formats").and_then(|v| v.as_array()) {
        let urls: Vec<(&str, Option<String>)> = rf
            .iter()
            .filter_map(|f| {
                let u = f.get("url").and_then(|v| v.as_str())?;
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    return None;
                }
                let ua = f
                    .get("http_headers")
                    .and_then(|h| h.get("User-Agent"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                Some((u, ua))
            })
            .collect();
        if let Some((first_url, first_ua)) = urls.first() {
            let second_url = urls.get(1).map(|(u, _)| (*u).to_string());
            let ua = first_ua.clone().or_else(|| {
                val.get("http_headers")
                    .and_then(|h| h.get("User-Agent"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            });
            return Ok(ResolvedStream {
                video_url: (*first_url).to_string(),
                audio_url: second_url,
                user_agent: ua,
            });
        }
    }

    if let Some(u) = val
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    {
        let ua = val
            .get("http_headers")
            .and_then(|h| h.get("User-Agent"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        return Ok(ResolvedStream {
            video_url: u.to_string(),
            audio_url: None,
            user_agent: ua,
        });
    }

    Err("yt-dlp JSON contained no playable stream URL".into())
}

pub fn parse_ytdlp_search_json(raw: &str) -> Result<Vec<YouTubeSearchResult>, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("parse yt-dlp search JSON: {e}"))?;
    let entries = val
        .get("entries")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "yt-dlp JSON missing entries array".to_string())?;
    let mut out = Vec::new();
    for e in entries {
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let title = e
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled")
            .to_string();
        let channel = e
            .get("channel")
            .or_else(|| e.get("uploader"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown")
            .to_string();
        let duration_secs = e
            .get("duration")
            .and_then(|v| v.as_f64())
            .map(|d| d.max(0.0) as u64)
            .unwrap_or(0);
        let url = e
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|u| u.starts_with("http"))
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={id}"));
        out.push(YouTubeSearchResult {
            video_id: id,
            title,
            channel,
            duration_secs,
            url,
        });
    }
    Ok(out)
}

/// Validates Netscape `cookies.txt` content for YouTube/Google entries without logging secret values.
pub fn validate_youtube_cookies(raw: &[u8]) -> Result<usize, String> {
    if raw.is_empty() {
        return Err("Cookie file is empty".into());
    }
    if raw.len() > MAX_COOKIES_BYTES {
        return Err("Cookie file exceeds 512 KiB limit".into());
    }
    let text = std::str::from_utf8(raw).map_err(|_| "Cookie file is not valid UTF-8 text".to_string())?;
    let mut yt_cookies = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() >= 7 {
            let domain = cols[0].to_ascii_lowercase();
            if domain.contains("youtube.com") || domain.contains("google.com") {
                yt_cookies += 1;
            }
        }
    }
    if yt_cookies == 0 {
        return Err("No valid Netscape youtube.com/google.com cookies found".into());
    }
    Ok(yt_cookies)
}

fn load_search_history(path: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(MAX_SEARCH_HISTORY)
        .collect()
}

fn save_search_history(path: &Path, history: &[String]) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(history)
        .map_err(|e| format!("serialize search history: {e}"))?;
    ultrax_storage::write_atomic_durable(path, &json)
        .map_err(|e| format!("save search history: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ytdlp_flat_playlist_search_results() {
        let sample = r#"{"entries":[{"id":"jNQXAC9IVRw","title":"Me at the zoo","uploader":"jawed","duration":19.0}]}"#;
        let res = parse_ytdlp_search_json(sample).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].video_id, "jNQXAC9IVRw");
        assert_eq!(res[0].title, "Me at the zoo");
        assert_eq!(res[0].url, "https://www.youtube.com/watch?v=jNQXAC9IVRw");
    }

    #[test]
    fn parses_split_and_muxed_resolved_stream_json() {
        let split = r#"{
            "requested_formats": [
                {"url": "https://example.invalid/video.mp4", "http_headers": {"User-Agent": "TestUA/1.0"}},
                {"url": "https://example.invalid/audio.m4a", "http_headers": {"User-Agent": "TestUA/1.0"}}
            ]
        }"#;
        let r = parse_resolved_stream_json(split).unwrap();
        assert_eq!(r.video_url, "https://example.invalid/video.mp4");
        assert_eq!(r.audio_url.as_deref(), Some("https://example.invalid/audio.m4a"));
        assert_eq!(r.user_agent.as_deref(), Some("TestUA/1.0"));

        let muxed = r#"{"url": "https://example.invalid/muxed.mp4", "http_headers": {"User-Agent": "MuxUA/2.0"}}"#;
        let m = parse_resolved_stream_json(muxed).unwrap();
        assert_eq!(m.video_url, "https://example.invalid/muxed.mp4");
        assert_eq!(m.audio_url, None);
        assert_eq!(m.user_agent.as_deref(), Some("MuxUA/2.0"));
    }

    #[test]
    fn offline_search_history_persists_deduplicates_and_filters() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_hist_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        std::fs::create_dir_all(&vids).unwrap();
        std::fs::write(vids.join("Cardiology Lecture 1.mp4"), b"dummy").unwrap();
        let hist_path = dir.join("youtube_search_history.json");
        let cookies_path = dir.join("secrets/youtube/cookies.txt");

        let mut yt = YouTubeState::with_paths(vids.clone(), hist_path.clone(), cookies_path.clone());
        yt.record_search_history("cardiology");
        yt.record_search_history("biochemistry");
        yt.record_search_history("Cardiology"); // case-insensitive dedup -> moves to front
        assert_eq!(yt.search_history, vec!["Cardiology", "biochemistry"]);
        assert_eq!(yt.filter_downloads_for_query("cardiology").len(), 1);

        // Reload from disk offline
        let yt2 = YouTubeState::with_paths(vids, hist_path, cookies_path);
        assert_eq!(yt2.search_history, vec!["Cardiology", "biochemistry"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_youtube_cookie_import_validates_enforces_0600_and_signs_out() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_cookie_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist_path = dir.join("youtube_search_history.json");
        let cookies_path = dir.join("secrets/youtube/cookies.txt");
        let mut yt = YouTubeState::with_paths(vids, hist_path, cookies_path.clone());

        assert!(!yt.is_signed_in());
        assert!(yt.import_cookies_bytes(b"not a cookie file").is_err());

        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_CANARY_VALUE\n";
        let cnt = yt.import_cookies_bytes(synthetic).unwrap();
        assert_eq!(cnt, 1);
        assert!(yt.is_signed_in());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cookies_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        yt.sign_out().unwrap();
        assert!(!yt.is_signed_in());
        assert!(!cookies_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_rows_focus_count_and_labels_stay_in_sync_without_wifi_receive_or_verified_claim() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_acct_rows_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist_path = dir.join("youtube_search_history.json");
        let cookies_path = dir.join("secrets/youtube/cookies.txt");
        let mut yt = YouTubeState::with_paths(vids, hist_path, cookies_path);
        yt.tab = YouTubeTab::Account;

        // Signed-out / no local cookies
        let out_rows = yt.account_rows();
        assert_eq!(out_rows.len(), 1);
        assert_eq!(yt.current_list_len(), out_rows.len());
        assert_eq!(out_rows[0].action, YouTubeAccountAction::ImportLocalCookies);
        for r in &out_rows {
            assert!(r.label.len() <= 24, "compact label expected: {}", r.label);
            assert!(!r.label.to_ascii_lowercase().contains("wi-fi"));
            assert!(!r.label.to_ascii_lowercase().contains("receive"));
            assert!(!r.label.to_ascii_lowercase().contains("signed in"));
        }

        // Import synthetic local cookies -> does not claim verified online sign-in
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_ACCT_CANARY\n";
        yt.import_cookies_bytes(synthetic).unwrap();
        assert!(yt.has_local_cookies());
        assert!(!yt.status_message.to_ascii_lowercase().contains("signed in"));
        assert!(!yt.status_message.contains("SYNTHETIC_ACCT_CANARY"));

        let in_rows = yt.account_rows();
        assert_eq!(in_rows.len(), 3);
        assert_eq!(yt.current_list_len(), in_rows.len());
        assert_eq!(in_rows[0].action, YouTubeAccountAction::ImportLocalCookies);
        assert_eq!(in_rows[1].action, YouTubeAccountAction::LoadHomeFeed);
        assert_eq!(in_rows[2].action, YouTubeAccountAction::DeleteLocalCookies);
        for r in &in_rows {
            assert!(r.label.len() <= 24, "compact label expected: {}", r.label);
            assert!(!r.label.to_ascii_lowercase().contains("wi-fi"));
            assert!(!r.label.to_ascii_lowercase().contains("receive"));
            assert!(!r.label.to_ascii_lowercase().contains("signed in"));
        }

        yt.nav_down();
        yt.nav_down();
        yt.nav_down();
        assert_eq!(yt.selected_idx, 2);

        yt.sign_out().unwrap();
        assert_eq!(yt.selected_idx, 0);
        assert_eq!(yt.current_list_len(), 1);
        assert_eq!(yt.account_rows().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_cookies_from_file_preserves_0600_and_reports_source_cleanup_failure() {
        let dir = std::env::temp_dir().join(format!("gnosis_yt_cleanup_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist_path = dir.join("youtube_search_history.json");
        let cookies_path = dir.join("secrets/youtube/cookies.txt");
        let stage_dir = dir.join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_CLEANUP_CANARY\n";

        let mut yt = YouTubeState::with_paths(vids, hist_path, cookies_path.clone());

        // Normal local staged import removes source and enforces 0600
        let staged = stage_dir.join("COOKIES.TXT");
        std::fs::write(&staged, synthetic).unwrap();
        assert_eq!(yt.import_cookies_from_file(&staged).unwrap(), 1);
        assert!(!staged.exists());
        assert!(yt.has_local_cookies());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cookies_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Source cleanup failure must be reported without leaking cookie contents
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            yt.sign_out().unwrap();
            let ro_dir = dir.join("ro_stage");
            std::fs::create_dir_all(&ro_dir).unwrap();
            let probe = ro_dir.join("probe.tmp");
            let staged_ro = ro_dir.join("YouTube_Cookies.TXT");
            std::fs::write(&probe, b"x").unwrap();
            std::fs::write(&staged_ro, synthetic).unwrap();
            std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let ro_enforced = std::fs::remove_file(&probe).is_err();
            if ro_enforced {
                let err = yt.import_cookies_from_file(&staged_ro).unwrap_err();
                assert!(err.contains("failed to remove staged source"), "got: {err}");
                assert!(!err.contains("SYNTHETIC_CLEANUP_CANARY"));
                assert!(yt.has_local_cookies());
                let mode = std::fs::metadata(&cookies_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
                assert!(staged_ro.exists());
            }
            let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn write_fake_ytdlp_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let tmp = path.with_extension("tmp_script");
        std::fs::write(&tmp, body).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, path).unwrap();
    }

    #[cfg(unix)]
    fn wait_for_cond(timeout_ms: u64, mut cond: impl FnMut() -> bool) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(timeout_ms) {
            if cond() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cond()
    }

    #[cfg(unix)]
    fn poll_until_done(yt: &mut YouTubeState, timeout_ms: u64) -> Option<String> {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(timeout_ms) {
            if let Some(msg) = yt.poll_bg_jobs() {
                return Some(msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        yt.poll_bg_jobs()
    }

    #[cfg(unix)]
    #[test]
    fn download_no_clobber_preserves_existing_file_under_races_and_cleans_temp_fragments() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_noclobber_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        std::fs::create_dir_all(&vids).unwrap();

        // Pre-existing unrelated Lesson.mp4 MUST NEVER be overwritten
        let existing = vids.join("Lesson.mp4");
        std::fs::write(&existing, b"ORIGINAL_USER_LESSON").unwrap();

        let fake_bin = dir.join("fake_ytdlp.sh");
        write_fake_ytdlp_script(
            &fake_bin,
            "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf 'TEMP_PART_FRAGMENT' > \"${out}.part\"\n\
printf 'TEMP_AUDIO_FRAG' > \"$(dirname \"$out\")/Lesson.f140.m4a\"\n\
printf 'NEW_DOWNLOAD_PAYLOAD' > \"$out\"\n\
exit 0\n",
        );

        let gate = ProcessCancelGate::new();
        let published = YouTubeState::download_item_blocking_inner(
            fake_bin.to_str().unwrap(),
            &vids,
            "https://example.invalid/watch?v=1",
            "Lesson",
            false,
            None,
            &gate,
        )
        .unwrap();

        assert_ne!(published, existing, "new download must never clobber existing Lesson.mp4");
        assert_eq!(std::fs::read(&existing).unwrap(), b"ORIGINAL_USER_LESSON");
        assert_eq!(std::fs::read(&published).unwrap(), b"NEW_DOWNLOAD_PAYLOAD");

        // Staging dir must have zero leftover job directories or temp fragments
        let staging_root = vids.join(".yt_staging");
        assert!(
            !staging_root.exists()
                || std::fs::read_dir(&staging_root)
                    .unwrap()
                    .flatten()
                    .count()
                    == 0,
            "staging directory must not leave lingering temp entries"
        );

        // Concurrent race test: 6 threads publishing same title simultaneously must produce 6 unique files
        let barrier = Arc::new(std::sync::Barrier::new(6));
        let mut handles = Vec::new();
        for i in 0..6usize {
            let b = Arc::clone(&barrier);
            let v = vids.clone();
            handles.push(std::thread::spawn(move || {
                let stg = UniqueStagingDir::create(&v).unwrap();
                let f = stg.path().join("Lesson.mp4");
                let payload = format!("CONCURRENT_PAYLOAD_{i}");
                std::fs::write(&f, payload.as_bytes()).unwrap();
                b.wait();
                let out = publish_staged_no_clobber(&f, &v, "Lesson", "mp4").unwrap();
                (out, payload)
            }));
        }
        let mut seen = std::collections::HashSet::new();
        seen.insert(existing.clone());
        seen.insert(published.clone());
        for h in handles {
            let (p, payload) = h.join().unwrap();
            assert!(seen.insert(p.clone()), "duplicate published path under race: {p:?}");
            assert_eq!(std::fs::read(&p).unwrap(), payload.as_bytes());
        }
        assert_eq!(std::fs::read(&existing).unwrap(), b"ORIGINAL_USER_LESSON");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_download_rejected_shutdown_blocks_delayed_publish_and_reenable_works() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_concurrency_cancel_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist = dir.join("history.json");
        let cookies = dir.join("secrets/cookies.txt");
        std::fs::create_dir_all(&vids).unwrap();

        let started_marker = dir.join("slow_started");
        let release_marker = dir.join("slow_release");
        let slow_bin = dir.join("slow_ytdlp.sh");
        write_fake_ytdlp_script(
            &slow_bin,
            &format!(
                "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf 'FRAG' > \"${{out}}.part\"\n\
printf '%s' \"$$\" > \"{}\"\n\
i=0\n\
while [ ! -f \"{}\" ] && [ \"$i\" -lt 300 ]; do\n\
  sleep 0.01\n\
  i=$((i + 1))\n\
done\n\
printf 'DELAYED_DATA' > \"$out\"\n\
exit 0\n",
                started_marker.display(),
                release_marker.display()
            ),
        );

        let mut yt = YouTubeState::with_paths(vids.clone(), hist, cookies);
        yt.test_ytdlp_bin = Some(slow_bin.to_string_lossy().to_string());
        yt.tab = YouTubeTab::Search;
        yt.search_results = vec![
            YouTubeSearchResult {
                video_id: "vid1".into(),
                title: "Delayed".into(),
                channel: "Ch".into(),
                duration_secs: 60,
                url: "https://example.invalid/watch?v=vid1".into(),
            },
            YouTubeSearchResult {
                video_id: "vid2".into(),
                title: "SecondAudio".into(),
                channel: "Ch".into(),
                duration_secs: 60,
                url: "https://example.invalid/watch?v=vid2".into(),
            },
        ];
        yt.selected_idx = 1; // Delayed

        // Start download #1
        assert!(yt.start_download_selected_async(false).is_ok());
        let first_done = yt.active_download_done.clone().unwrap();
        assert!(
            wait_for_cond(2000, || {
                started_marker.exists() && yt.active_download_pid.lock().unwrap().is_some()
            }),
            "first download must start and register PID"
        );
        let first_pid = *yt.active_download_pid.lock().unwrap();
        assert!(first_pid.is_some());

        // Attempting a second download while first is running MUST be rejected without stealing PID
        yt.selected_idx = 2; // SecondAudio
        assert!(yt.start_download_selected_async(true).is_err());
        assert_eq!(*yt.active_download_pid.lock().unwrap(), first_pid);

        // Disable/shutdown MUST kill download #1, clean fragments, and prevent Delayed.mp4 publication
        yt.shutdown_and_reap_all();
        assert!(!yt.is_download_in_progress());
        let _ = std::fs::write(&release_marker, b"go");
        assert!(
            wait_for_cond(2000, || first_done.load(Ordering::SeqCst)),
            "cancelled download worker must exit cleanly"
        );
        assert!(!vids.join("Delayed.mp4").exists(), "cancelled download must not publish Delayed.mp4");
        assert!(!vids.join("SecondAudio.m4a").exists());
        if let Ok(rd) = std::fs::read_dir(vids.join(".yt_staging")) {
            assert_eq!(rd.flatten().count(), 0, "staging fragments must be cleaned after shutdown");
        }

        // Re-enable / new downloads MUST work after shutdown AND after completion
        let fast_bin = dir.join("fast_ytdlp.sh");
        write_fake_ytdlp_script(
            &fast_bin,
            "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf 'OK_PAYLOAD' > \"$out\"\n\
exit 0\n",
        );
        yt.test_ytdlp_bin = Some(fast_bin.to_string_lossy().to_string());
        yt.search_results = vec![
            YouTubeSearchResult {
                video_id: "vid3".into(),
                title: "AfterReenable".into(),
                channel: "Ch".into(),
                duration_secs: 30,
                url: "https://example.invalid/watch?v=vid3".into(),
            },
            YouTubeSearchResult {
                video_id: "vid4".into(),
                title: "AfterFinish".into(),
                channel: "Ch".into(),
                duration_secs: 30,
                url: "https://example.invalid/watch?v=vid4".into(),
            },
        ];
        yt.selected_idx = 1;
        assert!(yt.start_download_selected_async(false).is_ok());
        assert!(poll_until_done(&mut yt, 2000).is_some());
        assert_eq!(std::fs::read(vids.join("AfterReenable.mp4")).unwrap(), b"OK_PAYLOAD");

        // Second download after first finished MUST succeed
        yt.selected_idx = 2;
        assert!(yt.start_download_selected_async(true).is_ok());
        assert!(poll_until_done(&mut yt, 2000).is_some());
        assert_eq!(std::fs::read(vids.join("AfterFinish.m4a")).unwrap(), b"OK_PAYLOAD");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn pre_pid_cancellation_prevents_spawn_and_publication() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_pre_pid_cancel_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        std::fs::create_dir_all(&vids).unwrap();

        let spawned_marker = dir.join("must_not_spawn");
        let fake_bin = dir.join("marker_ytdlp.sh");
        write_fake_ytdlp_script(
            &fake_bin,
            &format!(
                "#!/bin/sh\n\
printf 'SPAWNED' > \"{}\"\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf 'DATA' > \"$out\"\n\
exit 0\n",
                spawned_marker.display()
            ),
        );

        // Cancel BEFORE PID registration (gate.pid is None) -> must never spawn or publish
        let gate = ProcessCancelGate::new();
        gate.cancel_and_kill();
        let res = YouTubeState::download_item_blocking_inner(
            fake_bin.to_str().unwrap(),
            &vids,
            "https://example.invalid/watch?v=pre",
            "ShouldNotExist",
            false,
            None,
            &gate,
        );
        assert!(res.is_err());
        assert!(!spawned_marker.exists(), "pre-cancelled job must not spawn yt-dlp");
        assert!(!vids.join("ShouldNotExist.mp4").exists());

        // Async immediate cancel right after start (before PID registration) must never publish
        let delayed_bin = dir.join("delayed_pre_pid_ytdlp.sh");
        write_fake_ytdlp_script(
            &delayed_bin,
            "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
sleep 0.25\n\
printf 'DATA' > \"$out\"\n\
exit 0\n",
        );
        let mut yt = YouTubeState::with_paths(
            vids.clone(),
            dir.join("history.json"),
            dir.join("secrets/cookies.txt"),
        );
        yt.test_ytdlp_bin = Some(delayed_bin.to_string_lossy().to_string());
        yt.tab = YouTubeTab::Search;
        yt.search_results = vec![YouTubeSearchResult {
            video_id: "pre2".into(),
            title: "ImmediateCancel".into(),
            channel: "Ch".into(),
            duration_secs: 10,
            url: "https://example.invalid/watch?v=pre2".into(),
        }];
        yt.selected_idx = 1;
        assert!(yt.start_download_selected_async(false).is_ok());
        let done = yt.active_download_done.clone().unwrap();
        yt.shutdown_and_reap_all();
        assert!(wait_for_cond(2000, || done.load(Ordering::SeqCst)));
        assert!(!vids.join("ImmediateCancel.mp4").exists());
        if let Ok(rd) = std::fs::read_dir(vids.join(".yt_staging")) {
            assert_eq!(rd.flatten().count(), 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn sign_out_cancels_credential_using_download_and_prevents_publication() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_signout_jobs_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist = dir.join("history.json");
        let cookies = dir.join("secrets/youtube/cookies.txt");
        std::fs::create_dir_all(&vids).unwrap();

        let started_marker = dir.join("cred_started");
        let release_marker = dir.join("cred_release");
        let saw_cookies_marker = dir.join("saw_cookies");
        let cred_bin = dir.join("cred_ytdlp.sh");
        write_fake_ytdlp_script(
            &cred_bin,
            &format!(
                "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"--cookies\" ]; then\n\
    printf 'YES' > \"{}\"\n\
    shift\n\
  elif [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf '%s' \"$$\" > \"{}\"\n\
i=0\n\
while [ ! -f \"{}\" ] && [ \"$i\" -lt 300 ]; do\n\
  sleep 0.01\n\
  i=$((i + 1))\n\
done\n\
printf 'CRED_PAYLOAD' > \"$out\"\n\
exit 0\n",
                saw_cookies_marker.display(),
                started_marker.display(),
                release_marker.display()
            ),
        );

        let mut yt = YouTubeState::with_paths(vids.clone(), hist, cookies.clone());
        yt.test_ytdlp_bin = Some(cred_bin.to_string_lossy().to_string());
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_CRED_TEST\n";
        yt.import_cookies_bytes(synthetic).unwrap();
        assert!(yt.has_local_cookies());

        yt.tab = YouTubeTab::Search;
        yt.search_results = vec![YouTubeSearchResult {
            video_id: "cred1".into(),
            title: "CredLesson".into(),
            channel: "Ch".into(),
            duration_secs: 45,
            url: "https://example.invalid/watch?v=cred1".into(),
        }];
        yt.selected_idx = 1;

        assert!(yt.start_download_selected_async(false).is_ok());
        let cred_done = yt.active_download_done.clone().unwrap();
        assert!(
            wait_for_cond(2000, || {
                started_marker.exists() && yt.active_download_pid.lock().unwrap().is_some()
            }),
            "credentialed download must start"
        );
        assert!(saw_cookies_marker.exists(), "download should have received --cookies");

        // Sign out MUST cancel credential-using download and delete cookies
        yt.sign_out().unwrap();
        assert!(!yt.has_local_cookies());
        assert!(!cookies.exists());
        assert!(!yt.is_download_in_progress());

        let _ = std::fs::write(&release_marker, b"go");
        assert!(
            wait_for_cond(2000, || cred_done.load(Ordering::SeqCst)),
            "credentialed download worker must exit cleanly on sign-out"
        );
        assert!(!vids.join("CredLesson.mp4").exists(), "signed-out download must not publish");
        if let Ok(rd) = std::fs::read_dir(vids.join(".yt_staging")) {
            assert_eq!(rd.flatten().count(), 0, "staging dir must be clean after sign-out cancel");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn publish_hard_link_fallback_fail_closed_and_partial_failed_downloads_leave_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_publish_fail_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        std::fs::create_dir_all(&vids).unwrap();

        let existing = vids.join("Lesson.mp4");
        std::fs::write(&existing, b"EXISTING_VIDEO").unwrap();

        // 1. When renameat2 is unsupported (ENOSYS), hard_link fallback publishes atomically without overwrite
        {
            let stg = UniqueStagingDir::create(&vids).unwrap();
            let staged = stg.path().join("Lesson.mp4");
            std::fs::write(&staged, b"HARDLINK_FALLBACK_DATA").unwrap();
            sync_file_path(&staged).unwrap();
            let published = publish_staged_no_clobber_with(
                &staged,
                &vids,
                "Lesson",
                "mp4",
                |_, _| {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "simulated ENOSYS",
                    ))
                },
                |s, d| {
                    std::fs::hard_link(s, d)?;
                    let _ = std::fs::remove_file(s);
                    Ok(())
                },
            )
            .unwrap();
            sync_parent_dir(&vids).unwrap();
            assert_eq!(published, vids.join("Lesson (1).mp4"));
            assert_eq!(std::fs::read(&existing).unwrap(), b"EXISTING_VIDEO");
            assert_eq!(std::fs::read(&published).unwrap(), b"HARDLINK_FALLBACK_DATA");
        }
        assert!(
            !vids.join(".yt_staging").exists(),
            "staging dir must be cleaned up after hard_link publish"
        );

        // 2. When BOTH renameat2 and hard_link are unsupported, fail closed without copying or exposing partial files
        {
            let stg = UniqueStagingDir::create(&vids).unwrap();
            let staged = stg.path().join("Unsupported.mp4");
            std::fs::write(&staged, b"SHOULD_NOT_BE_COPIED").unwrap();
            let err = publish_staged_no_clobber_with(
                &staged,
                &vids,
                "Unsupported",
                "mp4",
                |_, _| {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "simulated ENOSYS",
                    ))
                },
                |_, _| {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "simulated EPERM on FAT",
                    ))
                },
            )
            .unwrap_err();
            assert!(
                err.contains("atomic no-replace") && err.contains("hard-link"),
                "expected clear fail-closed error, got: {err}"
            );
            assert!(!vids.join("Unsupported.mp4").exists());
            assert_eq!(std::fs::read(&existing).unwrap(), b"EXISTING_VIDEO");
        }
        assert!(
            !vids.join(".yt_staging").exists(),
            "staging dir must be cleaned up after fail-closed publish"
        );

        // 3. Partial / failed yt-dlp (exits non-zero after writing partial output & .part) must not publish or leak temps
        let partial_fail_bin = dir.join("partial_fail_ytdlp.sh");
        write_fake_ytdlp_script(
            &partial_fail_bin,
            "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf 'PARTIAL_BROKEN' > \"$out\"\n\
printf 'PART_FRAG' > \"${out}.part\"\n\
exit 1\n",
        );
        let gate = ProcessCancelGate::new();
        let fail_res = YouTubeState::download_item_blocking_inner(
            partial_fail_bin.to_str().unwrap(),
            &vids,
            "https://example.invalid/watch?v=partial",
            "PartialFail",
            false,
            None,
            &gate,
        );
        assert!(fail_res.is_err());
        assert!(!vids.join("PartialFail.mp4").exists());
        assert!(!vids.join(".yt_staging").exists());

        // 4. Empty output (exits 0 with 0-byte staged file) must fail closed and clean staging
        let empty_bin = dir.join("empty_ytdlp.sh");
        write_fake_ytdlp_script(
            &empty_bin,
            "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
: > \"$out\"\n\
exit 0\n",
        );
        let empty_res = YouTubeState::download_item_blocking_inner(
            empty_bin.to_str().unwrap(),
            &vids,
            "https://example.invalid/watch?v=empty",
            "EmptyFile",
            false,
            None,
            &gate,
        );
        assert!(empty_res.is_err());
        assert!(!vids.join("EmptyFile.mp4").exists());
        assert!(!vids.join(".yt_staging").exists());

        // 5. Missing staged file during publication fails closed without touching existing files
        let missing_err = publish_staged_no_clobber(
            &dir.join("nonexistent_staged.mp4"),
            &vids,
            "Lesson",
            "mp4",
        )
        .unwrap_err();
        assert!(missing_err.contains("staged file missing"), "got: {missing_err}");
        assert_eq!(std::fs::read(&existing).unwrap(), b"EXISTING_VIDEO");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn is_process_alive(pid: u32) -> bool {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if unsafe { kill(pid as i32, 0) } != 0 {
            return false;
        }
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some(after) = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start()) {
                if after.starts_with('Z') {
                    return false;
                }
            }
        }
        true
    }

    #[cfg(unix)]
    fn read_pid_line(path: &Path) -> Option<u32> {
        let raw = std::fs::read_to_string(path).ok()?;
        if !raw.ends_with('\n') {
            return None;
        }
        raw.trim().parse::<u32>().ok()
    }

    fn sample_search_item(id: &str, title: &str) -> YouTubeSearchResult {
        YouTubeSearchResult {
            video_id: id.into(),
            title: title.into(),
            channel: "Ch".into(),
            duration_secs: 60,
            url: format!("https://example.invalid/watch?v={id}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn metadata_ytdlp_timeout_args_apply_to_metadata_only_not_downloads() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_meta_args_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist = dir.join("history.json");
        let cookies = dir.join("secrets/youtube/cookies.txt");
        std::fs::create_dir_all(&vids).unwrap();

        let args_file = dir.join("recorded_args.txt");
        let fake_bin = dir.join("record_args_ytdlp.sh");
        write_fake_ytdlp_script(
            &fake_bin,
            &format!(
                "#!/bin/sh\n\
args_file=\"{}\"\n\
: > \"$args_file\"\n\
out=\"\"\n\
is_flat=0\n\
for a in \"$@\"; do\n\
  printf '%s\\n' \"$a\" >> \"$args_file\"\n\
  if [ \"$a\" = \"--flat-playlist\" ]; then\n\
    is_flat=1\n\
  fi\n\
done\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
if [ -n \"$out\" ]; then\n\
  printf 'DL_BYTES' > \"$out\"\n\
  exit 0\n\
fi\n\
if [ \"$is_flat\" -eq 1 ]; then\n\
  printf '{{\"entries\":[{{\"id\":\"vid1\",\"title\":\"MetaHit\",\"uploader\":\"Ch\",\"duration\":10.0}}]}}'\n\
else\n\
  printf '{{\"url\":\"https://example.invalid/stream.mp4\",\"http_headers\":{{\"User-Agent\":\"TestUA/1.0\"}}}}'\n\
fi\n\
exit 0\n",
                args_file.display()
            ),
        );

        let read_args = || -> Vec<String> {
            std::fs::read_to_string(&args_file)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect()
        };
        let has_pair = |args: &[String], k: &str, v: &str| {
            args.windows(2).any(|w| w[0] == k && w[1] == v)
        };

        let mut yt = YouTubeState::with_paths(vids.clone(), hist, cookies);
        yt.test_ytdlp_bin = Some(fake_bin.to_string_lossy().to_string());

        yt.start_search_async("anatomy").unwrap();
        assert!(poll_until_done(&mut yt, 2000).is_some());
        let args = read_args();
        assert!(has_pair(&args, "--socket-timeout", "12"));
        assert!(has_pair(&args, "--retries", "1"));
        assert!(has_pair(&args, "--extractor-retries", "1"));

        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_META_ARGS\n";
        yt.import_cookies_bytes(synthetic).unwrap();
        yt.start_fetch_feed_async(YouTubeTab::Home).unwrap();
        assert!(poll_until_done(&mut yt, 2000).is_some());
        let args = read_args();
        assert!(has_pair(&args, "--socket-timeout", "12"));
        assert!(has_pair(&args, "--retries", "1"));
        assert!(has_pair(&args, "--extractor-retries", "1"));

        let gate = ProcessCancelGate::new();
        let resolved = resolve_stream_info_controlled(
            fake_bin.to_str().unwrap(),
            "https://example.invalid/watch?v=vid1",
            false,
            None,
            &gate,
        )
        .unwrap();
        assert_eq!(resolved.video_url, "https://example.invalid/stream.mp4");
        let args = read_args();
        assert!(has_pair(&args, "--socket-timeout", "12"));
        assert!(has_pair(&args, "--retries", "1"));
        assert!(has_pair(&args, "--extractor-retries", "1"));
        assert!(has_pair(&args, "-f", VIDEO_480P_FMT));

        let published = YouTubeState::download_item_blocking_inner(
            fake_bin.to_str().unwrap(),
            &vids,
            "https://example.invalid/watch?v=vid1",
            "MetaDlCheck",
            false,
            None,
            &gate,
        )
        .unwrap();
        assert!(published.exists());
        let args = read_args();
        assert!(!args.iter().any(|a| a == "--socket-timeout"));
        assert!(!args.iter().any(|a| a == "--retries"));
        assert!(!args.iter().any(|a| a == "--extractor-retries"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn metadata_deadline_cancels_blocking_process_group_keeps_results_and_allows_retry() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_meta_timeout_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist = dir.join("history.json");
        let cookies = dir.join("secrets/youtube/cookies.txt");
        std::fs::create_dir_all(&vids).unwrap();

        let child_pid_file = dir.join("child.pid");
        let gc_pid_file = dir.join("grandchild.pid");
        let hang_bin = dir.join("hang_ytdlp.sh");
        write_fake_ytdlp_script(
            &hang_bin,
            &format!(
                "#!/bin/sh\n\
sleep 30 &\n\
gc=$!\n\
printf '%s\\n' \"$gc\" > \"{}\"\n\
printf '%s\\n' \"$$\" > \"{}\"\n\
wait\n",
                gc_pid_file.display(),
                child_pid_file.display()
            ),
        );

        let fast_bin = dir.join("fast_search_ytdlp.sh");
        write_fake_ytdlp_script(
            &fast_bin,
            "#!/bin/sh\n\
printf '{\"entries\":[{\"id\":\"retry1\",\"title\":\"RetryHit\",\"uploader\":\"Ch\",\"duration\":42.0}]}'\n\
exit 0\n",
        );

        let mut yt = YouTubeState::with_paths(vids, hist, cookies);
        yt.test_ytdlp_bin = Some(hang_bin.to_string_lossy().to_string());
        yt.tab = YouTubeTab::Search;
        yt.search_results = vec![sample_search_item("old1", "ExistingResult")];

        let wait_hang_pids = |yt: &YouTubeState| -> (u32, u32) {
            assert!(wait_for_cond(2000, || {
                read_pid_line(&child_pid_file).is_some()
                    && read_pid_line(&gc_pid_file).is_some()
                    && yt
                        .active_job
                        .as_ref()
                        .and_then(|j| *j.child_pid.lock().unwrap())
                        .is_some()
            }));
            (
                read_pid_line(&child_pid_file).unwrap(),
                read_pid_line(&gc_pid_file).unwrap(),
            )
        };

        // 1. Search hangs -> 60s monotonic deadline expiry cancels process group, clears busy, keeps results
        let before = Instant::now();
        yt.start_search_async("hang query").unwrap();
        let after = Instant::now();
        let deadline = yt.active_job.as_ref().unwrap().deadline;
        assert_eq!(METADATA_JOB_TIMEOUT, Duration::from_secs(60));
        assert!(deadline >= before + METADATA_JOB_TIMEOUT && deadline <= after + METADATA_JOB_TIMEOUT);
        let (child_pid, gc_pid) = wait_hang_pids(&yt);

        assert!(yt.poll_bg_jobs_at(after).is_none());
        assert!(yt.active_job.is_some() && yt.busy_status.is_some());

        let toast = yt.poll_bg_jobs_at(deadline).expect("expected timeout toast");
        assert_eq!(toast, yt.status_message);
        assert!(toast.to_ascii_lowercase().contains("timed out") && toast.to_ascii_lowercase().contains("retry"));
        assert!(yt.active_job.is_none() && yt.active_job_gate.is_none() && yt.busy_status.is_none());
        assert_eq!(yt.search_results.len(), 1);
        assert_eq!(yt.search_results[0].title, "ExistingResult");
        assert!(
            wait_for_cond(2000, || !is_process_alive(child_pid) && !is_process_alive(gc_pid)),
            "timed-out metadata child and grandchild process group must be terminated"
        );

        // 2. Retry after timeout succeeds cleanly with a fresh job
        yt.test_ytdlp_bin = Some(fast_bin.to_string_lossy().to_string());
        yt.start_search_async("retry query").unwrap();
        assert!(poll_until_done(&mut yt, 2000).is_some());
        assert_eq!(yt.search_results.len(), 1);
        assert_eq!(yt.search_results[0].title, "RetryHit");
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());

        // 3. Separate standalone 60s deadline for Feed preserves existing home_results
        yt.test_ytdlp_bin = Some(hang_bin.to_string_lossy().to_string());
        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_FEED_TIMEOUT\n";
        yt.import_cookies_bytes(synthetic).unwrap();
        yt.home_results = vec![sample_search_item("home0", "ExistingHome")];
        let _ = std::fs::remove_file(&child_pid_file);
        let _ = std::fs::remove_file(&gc_pid_file);
        yt.start_fetch_feed_async(YouTubeTab::Home).unwrap();
        let feed_deadline = yt.active_job.as_ref().unwrap().deadline;
        let (feed_child, feed_gc) = wait_hang_pids(&yt);
        let feed_toast = yt.poll_bg_jobs_at(feed_deadline).unwrap();
        assert!(feed_toast.contains("feed timed out") && feed_toast.contains("retry"));
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());
        assert_eq!(yt.home_results.len(), 1);
        assert_eq!(yt.home_results[0].title, "ExistingHome");
        assert!(wait_for_cond(2000, || {
            !is_process_alive(feed_child) && !is_process_alive(feed_gc)
        }));

        // 4. Separate standalone 60s deadline for Resolve preserves existing search_results
        yt.tab = YouTubeTab::Search;
        yt.selected_idx = 1;
        let _ = std::fs::remove_file(&child_pid_file);
        let _ = std::fs::remove_file(&gc_pid_file);
        yt.start_play_selected_async(false, AudioOutput::Speaker).unwrap();
        let resolve_deadline = yt.active_job.as_ref().unwrap().deadline;
        let (res_child, res_gc) = wait_hang_pids(&yt);
        let res_toast = yt.poll_bg_jobs_at(resolve_deadline).unwrap();
        assert!(res_toast.contains("stream lookup timed out") && res_toast.contains("retry"));
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());
        assert_eq!(yt.search_results.len(), 1);
        assert_eq!(yt.search_results[0].title, "RetryHit");
        assert!(wait_for_cond(2000, || {
            !is_process_alive(res_child) && !is_process_alive(res_gc)
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_bg_jobs_consumes_ready_first_ignores_late_and_reports_disconnect() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_poll_edge_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut yt = YouTubeState::with_paths(
            dir.join("Videos"),
            dir.join("history.json"),
            dir.join("secrets/cookies.txt"),
        );
        yt.search_results = vec![sample_search_item("old", "OldResult")];
        let base = Instant::now();
        let deadline = base + METADATA_JOB_TIMEOUT;

        // 1. Already-completed result is consumed first even if now >= deadline
        let gate = ProcessCancelGate::new();
        let (tx, rx) = mpsc::channel();
        tx.send(YouTubeBgOutcome::SearchDone {
            query: "ready".into(),
            results: Ok(vec![sample_search_item("r1", "ReadyResult")]),
        })
        .unwrap();
        yt.busy_status = Some("Searching...".into());
        yt.active_job_gate = Some(gate.clone());
        yt.active_job = Some(YouTubeBgJob {
            label: "Searching...".into(),
            kind: YouTubeMetadataJobKind::Search,
            deadline,
            cancel: Arc::clone(&gate.cancel_flag),
            child_pid: Arc::clone(&gate.legacy_pid_slot),
            rx,
        });
        let ready_toast = yt.poll_bg_jobs_at(deadline + Duration::from_secs(5)).unwrap();
        assert!(ready_toast.contains("Found 1 results"));
        assert!(!gate.is_cancelled());
        assert_eq!(yt.search_results[0].title, "ReadyResult");
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());

        // 2. Late result arriving after deadline expiry is ignored and existing results stay intact
        let gate2 = ProcessCancelGate::new();
        let (tx2, rx2) = mpsc::channel();
        yt.busy_status = Some("Searching...".into());
        yt.active_job_gate = Some(gate2.clone());
        yt.active_job = Some(YouTubeBgJob {
            label: "Searching...".into(),
            kind: YouTubeMetadataJobKind::Search,
            deadline,
            cancel: Arc::clone(&gate2.cancel_flag),
            child_pid: Arc::clone(&gate2.legacy_pid_slot),
            rx: rx2,
        });
        let timeout_toast = yt.poll_bg_jobs_at(deadline).unwrap();
        assert!(timeout_toast.contains("timed out") && timeout_toast.contains("retry"));
        assert!(gate2.is_cancelled());
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());
        assert!(tx2
            .send(YouTubeBgOutcome::SearchDone {
                query: "late".into(),
                results: Ok(vec![sample_search_item("late", "LateOverwrite")]),
            })
            .is_err());
        assert!(yt.poll_bg_jobs_at(deadline + Duration::from_secs(1)).is_none());
        assert_eq!(yt.search_results[0].title, "ReadyResult");
        assert_eq!(yt.status_message, timeout_toast);

        // 3. Channel disconnect clears busy, cancels gate, keeps existing results, and reports retryable error
        let gate3 = ProcessCancelGate::new();
        let (tx3, rx3) = mpsc::channel();
        drop(tx3);
        yt.busy_status = Some("Loading Home...".into());
        yt.active_job_gate = Some(gate3.clone());
        yt.active_job = Some(YouTubeBgJob {
            label: "Loading Home...".into(),
            kind: YouTubeMetadataJobKind::Feed,
            deadline,
            cancel: Arc::clone(&gate3.cancel_flag),
            child_pid: Arc::clone(&gate3.legacy_pid_slot),
            rx: rx3,
        });
        let disc_toast = yt.poll_bg_jobs_at(base).unwrap();
        assert!(disc_toast.contains("stopped unexpectedly") && disc_toast.contains("retry"));
        assert_eq!(yt.status_message, disc_toast);
        assert!(gate3.is_cancelled());
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());
        assert_eq!(yt.search_results[0].title, "ReadyResult");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn metadata_timeout_does_not_interfere_with_active_download() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_yt_meta_dl_iso_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let vids = dir.join("Videos");
        let hist = dir.join("history.json");
        let cookies = dir.join("secrets/cookies.txt");
        std::fs::create_dir_all(&vids).unwrap();

        let dl_started = dir.join("dl_started");
        let dl_release = dir.join("dl_release");
        let dl_bin = dir.join("dl_ytdlp.sh");
        write_fake_ytdlp_script(
            &dl_bin,
            &format!(
                "#!/bin/sh\n\
out=\"\"\n\
while [ \"$#\" -gt 0 ]; do\n\
  if [ \"$1\" = \"-o\" ]; then\n\
    shift\n\
    out=\"$1\"\n\
  fi\n\
  shift\n\
done\n\
printf '%s\\n' \"$$\" > \"{}\"\n\
i=0\n\
while [ ! -f \"{}\" ] && [ \"$i\" -lt 300 ]; do\n\
  sleep 0.01\n\
  i=$((i + 1))\n\
done\n\
printf 'DL_OK' > \"$out\"\n\
exit 0\n",
                dl_started.display(),
                dl_release.display()
            ),
        );

        let search_pid_file = dir.join("search.pid");
        let block_bin = dir.join("block_meta_ytdlp.sh");
        write_fake_ytdlp_script(
            &block_bin,
            &format!(
                "#!/bin/sh\n\
printf '%s\\n' \"$$\" > \"{}\"\n\
sleep 30\n",
                search_pid_file.display()
            ),
        );

        let mut yt = YouTubeState::with_paths(vids.clone(), hist, cookies);
        yt.test_ytdlp_bin = Some(dl_bin.to_string_lossy().to_string());
        yt.tab = YouTubeTab::Search;
        yt.search_results = vec![sample_search_item("dl1", "ActiveDl")];
        yt.selected_idx = 1;

        yt.start_download_selected_async(false).unwrap();
        assert!(wait_for_cond(2000, || {
            read_pid_line(&dl_started).is_some()
                && yt.active_download_pid.lock().unwrap().is_some()
        }));
        let dl_pid = (*yt.active_download_pid.lock().unwrap()).unwrap();

        yt.test_ytdlp_bin = Some(block_bin.to_string_lossy().to_string());
        yt.start_search_async("hang during dl").unwrap();
        let search_deadline = yt.active_job.as_ref().unwrap().deadline;
        assert!(wait_for_cond(2000, || {
            read_pid_line(&search_pid_file).is_some()
                && yt
                    .active_job
                    .as_ref()
                    .and_then(|j| *j.child_pid.lock().unwrap())
                    .is_some()
        }));
        let search_pid = read_pid_line(&search_pid_file).unwrap();

        let toast = yt.poll_bg_jobs_at(search_deadline).unwrap();
        assert!(toast.contains("timed out") && toast.contains("retry"));
        assert!(yt.active_job.is_none() && yt.busy_status.is_none());
        assert!(wait_for_cond(2000, || !is_process_alive(search_pid)));
        assert!(yt.is_download_in_progress());
        assert!(yt.active_download_rx.is_some());
        assert!(is_process_alive(dl_pid));

        std::fs::write(&dl_release, b"go").unwrap();
        assert!(poll_until_done(&mut yt, 2000).is_some());
        assert_eq!(std::fs::read(vids.join("ActiveDl.mp4")).unwrap(), b"DL_OK");
        assert!(yt.downloads.iter().any(|d| d.title == "ActiveDl"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
