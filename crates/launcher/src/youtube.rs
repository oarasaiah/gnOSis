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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use crate::mpv_ipc::MpvController;
use crate::sys_tools::AudioOutput;

static YTDLP_AVAILABLE_CACHE: OnceLock<bool> = OnceLock::new();

pub const DEFAULT_YOUTUBE_COOKIES_PATH: &str = "/data/secrets/youtube/cookies.txt";
pub const MAX_SEARCH_HISTORY: usize = 50;
pub const MAX_COOKIES_BYTES: usize = 512 * 1024;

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

pub struct YouTubeBgJob {
    pub label: String,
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
        };
        st.refresh_downloads();
        st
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

    pub fn is_signed_in(&self) -> bool {
        std::fs::metadata(&self.cookies_path)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
    }

    pub fn cookie_count(&self) -> usize {
        std::fs::read(&self.cookies_path)
            .ok()
            .and_then(|raw| validate_youtube_cookies(&raw).ok())
            .unwrap_or(0)
    }

    /// Validates and installs a Netscape `cookies.txt` payload into private `0600` storage (§15).
    /// Never logs cookie values.
    pub fn import_cookies_bytes(&mut self, raw: &[u8]) -> Result<usize, String> {
        let count = validate_youtube_cookies(raw)?;
        ultrax_storage::write_atomic_durable_private(&self.cookies_path, raw)
            .map_err(|e| format!("save private YouTube cookies: {e}"))?;
        self.status_message = format!("Signed in ({count} YouTube cookies saved privately)");
        Ok(count)
    }

    /// Imports cookies from a staged file, writes privately (`0600`), and deletes the staged source.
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
        let _ = std::fs::remove_file(src);
        Ok(count)
    }

    /// Signs out locally: deletes private `cookies.txt`, clears session feeds, cancels pending jobs.
    pub fn sign_out(&mut self) -> Result<(), String> {
        self.cancel_active_job();
        if self.cookies_path.exists() {
            std::fs::remove_file(&self.cookies_path)
                .map_err(|e| format!("remove private cookies: {e}"))?;
        }
        self.home_results.clear();
        self.subs_results.clear();
        self.selected_idx = 0;
        self.status_message = "Signed out — local session cookies deleted".into();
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
            YouTubeTab::Account => if self.is_signed_in() { 3 } else { 2 },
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
        let Some(job) = self.active_job.take() else {
            self.busy_status = None;
            return false;
        };
        job.cancel.store(true, Ordering::SeqCst);
        kill_pid_slot(&job.child_pid);
        self.busy_status = None;
        self.status_message = "Cancelled YouTube request".into();
        true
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
        let q_owned = q.to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        let pid_slot = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        let cancel_bg = Arc::clone(&cancel);
        let pid_bg = Arc::clone(&pid_slot);

        std::thread::spawn(move || {
            let res = run_ytdlp_flat_list(
                &format!("ytsearch10:{q_owned}"),
                cookies.as_deref(),
                None,
                &pid_bg,
            );
            if !cancel_bg.load(Ordering::SeqCst) {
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
            cancel,
            child_pid: pid_slot,
            rx,
        });
        Ok(msg)
    }

    /// Fetches signed-in Home (`:ytrecommended`) or Subscriptions (`:ytsubs`) asynchronously.
    pub fn start_fetch_feed_async(&mut self, tab: YouTubeTab) -> Result<String, String> {
        if !self.is_signed_in() {
            return Err("Sign in on the Account tab first to load personal feeds".into());
        }
        let target = match tab {
            YouTubeTab::Home => ":ytrecommended",
            YouTubeTab::Subscriptions => ":ytsubs",
            _ => return Err("Feed fetch only applies to Home or Subs".into()),
        };
        self.cancel_active_job();
        let cookies = self.cookies_path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let pid_slot = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        let cancel_bg = Arc::clone(&cancel);
        let pid_bg = Arc::clone(&pid_slot);

        std::thread::spawn(move || {
            let res = run_ytdlp_flat_list(target, Some(&cookies), Some(15), &pid_bg);
            if !cancel_bg.load(Ordering::SeqCst) {
                let _ = tx.send(YouTubeBgOutcome::FeedDone { tab, results: res });
            }
        });

        let msg = format!("Loading YouTube {}...", tab.label());
        self.busy_status = Some(msg.clone());
        self.status_message = msg.clone();
        self.active_job = Some(YouTubeBgJob {
            label: msg.clone(),
            cancel,
            child_pid: pid_slot,
            rx,
        });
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
            self.status_message = format!("Playing offline: {}", v.title);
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
        let cancel = Arc::new(AtomicBool::new(false));
        let pid_slot = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        let cancel_bg = Arc::clone(&cancel);
        let pid_bg = Arc::clone(&pid_slot);
        let url = item.url.clone();
        let title = item.title.clone();

        std::thread::spawn(move || {
            let resolved = resolve_stream_info(&url, audio_only, cookies.as_deref(), &pid_bg);
            if !cancel_bg.load(Ordering::SeqCst) {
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
            cancel,
            child_pid: pid_slot,
            rx,
        });
        Ok(msg)
    }

    /// Starts a background download of the focused online item into `/data/study/Videos`.
    pub fn start_download_selected_async(&mut self, audio_only: bool) -> Result<String, String> {
        let Some(item) = self.selected_online_item().cloned() else {
            return Err("Select a YouTube video first".into());
        };
        let vdir = self.videos_dir.clone();
        let pid_slot = Arc::clone(&self.active_download_pid);
        let cookies = if self.is_signed_in() {
            Some(self.cookies_path.clone())
        } else {
            None
        };
        let title = item.title.clone();
        let url = item.url.clone();
        let (tx, rx) = mpsc::channel();
        self.active_download_rx = Some(rx);

        std::thread::spawn(move || {
            let res = Self::download_item_blocking_with_cookies(
                &vdir,
                &url,
                &title,
                audio_only,
                cookies.as_deref(),
                &pid_slot,
            );
            let _ = tx.send(YouTubeBgOutcome::DownloadDone {
                title,
                audio_only,
                result: res,
            });
        });

        let msg = format!(
            "Downloading {}: {}...",
            if audio_only { "audio" } else { "480p video" },
            item.title
        );
        self.status_message = msg.clone();
        Ok(msg)
    }

    /// Polls any completed async YouTube job (search, feed, resolve-and-play, download).
    /// Returns `Some(toast_msg)` when state changed and UI should redraw.
    pub fn poll_bg_jobs(&mut self) -> Option<String> {
        let mut toast_out = None;

        if let Some(job) = self.active_job.as_ref() {
            match job.rx.try_recv() {
                Ok(outcome) => {
                    self.active_job = None;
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
                                            "Playing {}: {title}",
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
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active_job = None;
                    self.busy_status = None;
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
        let staging = videos_dir.join(".yt_staging");
        std::fs::create_dir_all(&staging).map_err(|e| format!("mkdir staging: {e}"))?;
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
        let staged = staging.join(format!("{stem}.{ext}"));
        let _ = std::fs::remove_file(&staged);
        let fmt = if audio_only {
            AUDIO_ONLY_FMT
        } else {
            VIDEO_480P_FMT
        };

        let mut cmd = Command::new("yt-dlp");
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

        let out = spawn_tracked_ytdlp(cmd, pid_slot)?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&staged);
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Download failed: {err}"));
        }
        if !staged.exists() || std::fs::metadata(&staged).map(|m| m.len()).unwrap_or(0) == 0 {
            let _ = std::fs::remove_file(&staged);
            return Err("Download produced empty output".into());
        }
        std::fs::create_dir_all(videos_dir).map_err(|e| format!("mkdir Videos: {e}"))?;
        let final_path = videos_dir.join(format!("{stem}.{ext}"));
        std::fs::rename(&staged, &final_path).map_err(|e| format!("publish download: {e}"))?;
        Ok(final_path)
    }

    /// Clean module disable (§15): immediately kills & reaps YouTube's `mpv` AND any active `yt-dlp`
    /// job/download process groups, clears transient feeds/results, and leaves local Media untouched.
    pub fn shutdown_and_reap_all(&mut self) {
        self.cancel_active_job();
        self.player.stop();
        kill_pid_slot(&self.active_download_pid);
        self.active_download_rx = None;
        self.search_results.clear();
        self.home_results.clear();
        self.subs_results.clear();
        self.status_message = "YouTube stopped & cleaned up".into();
    }
}

fn kill_pid_slot(pid_slot: &Arc<Mutex<Option<u32>>>) {
    if let Ok(mut g) = pid_slot.lock() {
        if let Some(pid) = g.take() {
            #[cfg(unix)]
            unsafe {
                extern "C" {
                    fn kill(pid: i32, sig: i32) -> i32;
                }
                let _ = kill(-(pid as i32), 9);
                let _ = kill(pid as i32, 9);
            }
        }
    }
}

fn spawn_tracked_ytdlp(
    mut cmd: Command,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<std::process::Output, String> {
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
    let child: Child = cmd.spawn().map_err(|e| format!("spawn yt-dlp: {e}"))?;
    if let Ok(mut g) = pid_slot.lock() {
        *g = Some(child.id());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wait yt-dlp: {e}"))?;
    if let Ok(mut g) = pid_slot.lock() {
        *g = None;
    }
    Ok(out)
}

fn run_ytdlp_flat_list(
    target: &str,
    cookies: Option<&Path>,
    playlist_end: Option<usize>,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<Vec<YouTubeSearchResult>, String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "-4",
            "--ignore-config",
        "--no-warnings",
        "--flat-playlist",
        "--dump-single-json",
    ]);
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

    let out = spawn_tracked_ytdlp(cmd, pid_slot)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "YouTube request failed (check Wi-Fi)".into()
        } else {
            format!("YouTube request failed: {err}")
        });
    }
    parse_ytdlp_search_json(&String::from_utf8_lossy(&out.stdout))
}

pub fn resolve_stream_info(
    video_url: &str,
    audio_only: bool,
    cookies: Option<&Path>,
    pid_slot: &Arc<Mutex<Option<u32>>>,
) -> Result<ResolvedStream, String> {
    let fmt = if audio_only {
        AUDIO_ONLY_FMT
    } else {
        VIDEO_480P_FMT
    };
    let mut cmd = Command::new("yt-dlp");
    cmd.args([
        "-4",
            "--ignore-config",
        "--no-warnings",
        "--no-playlist",
        "-f",
        fmt,
        "--dump-single-json",
    ]);
    if let Some(cpath) = cookies {
        cmd.arg("--cookies").arg(cpath);
    }
    cmd.arg("--")
        .arg(video_url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = spawn_tracked_ytdlp(cmd, pid_slot)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("Could not resolve stream: {err}"));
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
}
