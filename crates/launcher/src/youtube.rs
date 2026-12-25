#![allow(dead_code)]
//! Real optional YouTube module (§15):
//! - Discovery/Search via `yt-dlp --flat-playlist --dump-single-json ytsearch10:<query>` (zero API key, zero Chromium, zero phone)
//! - Format resolution & offline Video/Audio downloads into `/data/study/Videos` (staged privately, published atomically)
//! - Supervised `mpv` IPC playback isolated from local Media playback
//! - Complete process-group teardown on Disable (reaps both `yt-dlp` and `mpv`, zero sockets/timers left behind)

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::mpv_ipc::MpvController;
use crate::sys_tools::AudioOutput;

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

pub struct YouTubeState {
    pub videos_dir: PathBuf,
    pub tab: YouTubeTab,
    pub selected_idx: usize,
    pub search_query: String,
    pub search_results: Vec<YouTubeSearchResult>,
    pub downloads: Vec<LocalVideoEntry>,
    pub status_message: String,
    pub player: MpvController,
    pub active_download_pid: Arc<Mutex<Option<u32>>>,
    pub keep_screen_on_video: bool,
}

impl YouTubeState {
    pub fn new(videos_dir: PathBuf) -> Self {
        let mut st = Self {
            videos_dir,
            tab: YouTubeTab::Downloads,
            selected_idx: 0,
            search_query: String::new(),
            search_results: Vec::new(),
            downloads: Vec::new(),
            status_message: String::new(),
            player: MpvController::new(),
            active_download_pid: Arc::new(Mutex::new(None)),
            keep_screen_on_video: false, // Default OFF (§12)
        };
        st.refresh_downloads();
        st
    }

    pub fn ytdlp_available() -> bool {
        Command::new("yt-dlp")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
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
        if self.downloads.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.downloads.len() - 1);
        }
    }

    /// Searches YouTube without any API key, Chromium, or account credentials (§15).
    pub fn run_search(&mut self, query: &str) -> Result<usize, String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("Search query is empty".into());
        }
        self.search_query = q.to_string();
        let out = Command::new("yt-dlp")
            .args([
                "--ignore-config",
                "--no-warnings",
                "--flat-playlist",
                "--dump-single-json",
                &format!("ytsearch10:{q}"),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("yt-dlp search failed: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "YouTube search failed (check Wi-Fi)".into()
            } else {
                format!("YouTube search failed: {err}")
            });
        }
        let results = parse_ytdlp_search_json(&String::from_utf8_lossy(&out.stdout))?;
        let n = results.len();
        self.search_results = results;
        self.selected_idx = 0;
        self.status_message = format!("Found {n} results for '{q}'");
        Ok(n)
    }

    /// Resolves a direct stream URL via `yt-dlp` (<=480p for RK3326 video, or bestaudio for audio-only).
    pub fn resolve_stream_urls(video_url: &str, audio_only: bool) -> Result<(String, Option<String>), String> {
        let fmt = if audio_only {
            "ba[ext=m4a]/ba/b"
        } else {
            "bv*[height<=480]+ba/b[height<=480]/b"
        };
        let out = Command::new("yt-dlp")
            .args([
                "--ignore-config",
                "--no-warnings",
                "--no-playlist",
                "-f",
                fmt,
                "-g",
                "--",
                video_url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("yt-dlp resolve failed: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Could not resolve stream: {err}"));
        }
        let urls: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(str::to_string)
            .collect();
        let first = urls
            .first()
            .cloned()
            .ok_or_else(|| "yt-dlp returned no playable URL".to_string())?;
        let second = urls.get(1).cloned();
        Ok((first, second))
    }

    /// Plays a resolved YouTube item OR local downloaded file through the supervised `mpv` controller.
    pub fn play_selected(&mut self, audio_only: bool, audio_out: AudioOutput) -> Result<String, String> {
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
        let Some(item) = self.search_results.get(self.selected_idx).cloned() else {
            return Err("No search result selected — press A on Search to query".into());
        };
        let (stream_url, audio_url) = Self::resolve_stream_urls(&item.url, audio_only)?;
        self.player
            .start(&stream_url, &item.title, audio_only, 0.0, 1.0, audio_out, None, audio_url.as_deref())?;
        self.status_message = format!(
            "Streaming {}: {}",
            if audio_only { "audio" } else { "video" },
            item.title
        );
        Ok(self.status_message.clone())
    }

    /// Downloads a selected video (<=480p mp4) or audio-only track into private staging, then
    /// publishes atomically into `/data/study/Videos` so it replays completely offline (§15).
    pub fn download_item_blocking(
        videos_dir: &Path,
        video_url: &str,
        title: &str,
        audio_only: bool,
        pid_slot: &Arc<Mutex<Option<u32>>>,
    ) -> Result<PathBuf, String> {
        let staging = videos_dir.join(".yt_staging");
        std::fs::create_dir_all(&staging).map_err(|e| format!("mkdir staging: {e}"))?;
        let safe_stem: String = title
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' })
            .take(64)
            .collect::<String>()
            .trim()
            .to_string();
        let stem = if safe_stem.is_empty() { "youtube_clip".to_string() } else { safe_stem };
        let ext = if audio_only { "m4a" } else { "mp4" };
        let staged = staging.join(format!("{stem}.{ext}"));
        let _ = std::fs::remove_file(&staged);
        let fmt = if audio_only {
            "ba[ext=m4a]/ba/b"
        } else {
            "bv*[height<=480]+ba/b[height<=480]/b"
        };

        let mut cmd = Command::new("yt-dlp");
        cmd.args([
            "--ignore-config",
            "--no-warnings",
            "--no-playlist",
            "--no-part",
            "--merge-output-format",
            "mp4",
            "-f",
            fmt,
            "-o",
            &staged.to_string_lossy(),
            "--",
            video_url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    extern "C" { fn setsid() -> i32; }
                    let _ = setsid();
                    Ok(())
                });
            }
        }

        let child: Child = cmd.spawn().map_err(|e| format!("spawn yt-dlp: {e}"))?;
        if let Ok(mut g) = pid_slot.lock() {
            *g = Some(child.id());
        }
        let out = child.wait_with_output().map_err(|e| format!("wait yt-dlp: {e}"))?;
        if let Ok(mut g) = pid_slot.lock() {
            *g = None;
        }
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
    /// download process group, clears transient search results, and leaves local Media untouched.
    pub fn shutdown_and_reap_all(&mut self) {
        self.player.stop();
        if let Ok(mut g) = self.active_download_pid.lock() {
            if let Some(pid) = g.take() {
                #[cfg(unix)]
                unsafe {
                    extern "C" { fn kill(pid: i32, sig: i32) -> i32; }
                    let _ = kill(-(pid as i32), 9);
                    let _ = kill(pid as i32, 9);
                }
            }
        }
        self.search_results.clear();
        self.status_message = "YouTube stopped & cleaned up".into();
    }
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
        let title = e.get("title").and_then(|v| v.as_str()).unwrap_or("Untitled").to_string();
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
}
