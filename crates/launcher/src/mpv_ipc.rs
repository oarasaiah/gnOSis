#![allow(dead_code)]
//! Real supervised `mpv` playback service over a private Unix domain socket (§§12, 14, 15).
//! Drives UI strictly from `mpv`'s actual player clock, playback state, and exit/error status.
//! Guarantees process-group termination, socket cleanup, stderr draining, stereo ALSA downmix,
//! and `spk-ctl` idle power-gating on stop.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::sys_tools::{set_audio_idle, set_audio_output, AudioOutput};
use crate::transcript::{step_speed, PLAYBACK_SPEEDS};

static MPV_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static MPV_AVAILABLE_CACHE: OnceLock<bool> = OnceLock::new();
static MPV_FAST_DRM_SCALE_CACHE: OnceLock<bool> = OnceLock::new();

pub const PLAYBACK_STALL_THRESHOLD: Duration = Duration::from_secs(4);
pub const PLAYBACK_EARLY_EXIT_WINDOW: Duration = Duration::from_secs(4);
const MAX_DIAG_ERROR_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackDiagState {
    #[default]
    Idle,
    Starting,
    Playing,
    Paused,
    BufferingOrStalled,
    Eof,
    EarlyExit,
    Error,
}

impl PlaybackDiagState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Stopped",
            Self::Starting => "Starting",
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::BufferingOrStalled => "Buffering / Stalled",
            Self::Eof => "Finished",
            Self::EarlyExit => "Exited early",
            Self::Error => "Error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackExitKind {
    Eof,
    EarlyExit,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackExitReport {
    pub kind: PlaybackExitKind,
    pub title: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct MpvPollUpdate {
    pub changed: bool,
    pub exit: Option<PlaybackExitReport>,
}

#[derive(Debug, Clone, Default)]
pub struct MpvClockSnapshot {
    pub running: bool,
    pub paused: bool,
    pub time_pos_secs: f64,
    pub duration_secs: f64,
    pub speed: f64,
    pub vid_enabled: bool,
    pub decoded_fps: f64,
    pub buffering: bool,
    pub eof_reached: bool,
    pub diag_state: PlaybackDiagState,
    pub diag_note: Option<String>,
    pub last_error: Option<String>,
}

impl MpvClockSnapshot {
    pub fn status_label(&self) -> &'static str {
        if self.diag_state != PlaybackDiagState::Idle {
            self.diag_state.label()
        } else if !self.running {
            "Stopped"
        } else if self.paused {
            "Paused"
        } else {
            "Playing"
        }
    }
}

const REASON_VIDEO_OUTPUT_UNAVAILABLE: &str = "video output unavailable";
const AUDIO_ONLY_HINT: &str = " — try audio-only";
const FAST_DRM_SCALE_ARGS: [&str; 3] = [
    "--sws-allow-zimg=no",
    "--sws-scaler=fast-bilinear",
    "--sws-fast=yes",
];
const LOCAL_CACHE_ARGS: [&str; 3] = [
    "--cache=yes",
    "--demuxer-max-bytes=16MiB",
    "--demuxer-max-back-bytes=4MiB",
];
const NETWORK_CACHE_ARGS: [&str; 5] = [
    "--cache=yes",
    "--cache-secs=25",
    "--demuxer-max-bytes=6MiB",
    "--demuxer-max-back-bytes=2MiB",
    "--network-timeout=12",
];
const NETWORK_GLIBC_MALLOC_ENVS: [(&str, &str); 2] = [
    ("MALLOC_ARENA_MAX", "2"),
    ("MALLOC_TRIM_THRESHOLD_", "262144"),
];

fn is_http_url(s: &str) -> bool {
    s.get(..7).map_or(false, |p| p.eq_ignore_ascii_case("http://"))
        || s.get(..8).map_or(false, |p| p.eq_ignore_ascii_case("https://"))
}

fn is_http_stream(source: &str, extra_audio: Option<&str>) -> bool {
    is_http_url(source) || extra_audio.map_or(false, is_http_url)
}

fn cache_and_demuxer_args(is_http: bool) -> &'static [&'static str] {
    if is_http {
        &NETWORK_CACHE_ARGS
    } else {
        &LOCAL_CACHE_ARGS
    }
}

fn apply_stream_command_defaults(
    cmd: &mut Command,
    is_http: bool,
    is_linux_gnu: bool,
    get_env: impl Fn(&str) -> Option<std::ffi::OsString>,
) {
    cmd.args(cache_and_demuxer_args(is_http));
    if is_http
        && is_linux_gnu
        && !get_env("GLIBC_TUNABLES").map_or(false, |v| !v.is_empty())
    {
        for &(key, val) in &NETWORK_GLIBC_MALLOC_ENVS {
            if get_env(key).is_none() {
                cmd.env(key, val);
            }
        }
    }
}

fn is_benign_vt_line(line: &str) -> bool {
    line.contains("vt-switcher")
        || line.contains("vt switcher")
        || line.contains("vt control")
        || line.contains("vt_getmode")
        || line.contains("vt_setmode")
        || line.contains("terminal switching")
}

fn is_video_output_init_failure(low: &str) -> bool {
    low.lines().any(|line| {
        !is_benign_vt_line(line)
            && (line.contains("error opening/initializing the selected video_out")
                || line.contains("failed to initialize a video output")
                || line.contains("could not initialize video chain")
                || line.contains("no primary drm device")
                || line.contains("failed to open drm")
                || line.contains("cannot open drm")
                || line.contains("can't open drm")
                || line.contains("failed to acquire drm")
                || line.contains("failed to find a usable drm")
                || line.contains("failed to create kms")
                || line.contains("failed to set crtc")
                || line.contains("drmmodesetcrtc failed")
                || line.contains("drmsetmaster")
                || line.contains("failed to open x11 display")
                || line.contains("can't open display")
                || line.contains("cannot open display")
                || line.contains("failed to connect to wayland"))
    })
}

fn has_graphical_session_in(display: Option<&str>, wayland_display: Option<&str>) -> bool {
    display.map_or(false, |v| !v.trim().is_empty())
        || wayland_display.map_or(false, |v| !v.trim().is_empty())
}

fn has_graphical_session_env() -> bool {
    let display = std::env::var_os("DISPLAY").map(|v| v.to_string_lossy().into_owned());
    let wayland = std::env::var_os("WAYLAND_DISPLAY").map(|v| v.to_string_lossy().into_owned());
    has_graphical_session_in(display.as_deref(), wayland.as_deref())
}

fn supports_fast_drm_scale() -> bool {
    *MPV_FAST_DRM_SCALE_CACHE.get_or_init(|| {
        Command::new("mpv")
            .arg("--no-config")
            .args(FAST_DRM_SCALE_ARGS)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

fn video_output_args(
    audio_only: bool,
    vo_override: Option<&str>,
    is_linux: bool,
    has_graphical_session: bool,
    probe_fast_scale: impl FnOnce() -> bool,
) -> Vec<String> {
    if audio_only {
        return vec!["--vid=no".into(), "--vo=null".into()];
    }
    if let Some(vo) = vo_override.map(str::trim).filter(|v| !v.is_empty()) {
        return vec![format!("--vo={vo}")];
    }
    let mut args = Vec::with_capacity(5);
    if is_linux && !has_graphical_session {
        // Linux console (e.g. RK3326 handheld): require real DRM output, never silent null fallback.
        args.push("--vo=drm".into());
        args.push("--hwdec=auto-safe".into());
        if probe_fast_scale() {
            args.extend(FAST_DRM_SCALE_ARGS.iter().copied().map(String::from));
        }
        return args;
    }
    args.push("--hwdec=auto-safe".into());
    args
}

/// Maps raw `mpv` stderr to a short, fixed, safe diagnostic reason.
/// Never echoes raw URLs, cookies, paths, or command-line arguments.
pub fn classify_mpv_stderr_reason(stderr: &str) -> Option<&'static str> {
    let low = stderr
        .lines()
        .map(str::to_ascii_lowercase)
        .filter(|line| !is_benign_vt_line(line))
        .collect::<Vec<_>>()
        .join("\n");
    if is_video_output_init_failure(&low) {
        Some(REASON_VIDEO_OUTPUT_UNAVAILABLE)
    } else if low.contains("403") || low.contains("forbidden") {
        Some("stream access denied (HTTP 403)")
    } else if low.contains("404") || low.contains("no such file") || low.contains("not found") {
        Some("media or stream not found")
    } else if low.contains("audio device") || low.contains("alsa") || low.contains("no audio") {
        Some("audio output unavailable")
    } else if low.contains("timed out")
        || low.contains("timeout")
        || low.contains("network")
        || low.contains("could not resolve")
        || low.contains("tls")
        || low.contains("connection refused")
    {
        Some("network or stream timeout")
    } else if low.contains("failed to recognize")
        || low.contains("unrecognized")
        || low.contains("invalid data")
        || low.contains("unsupported")
    {
        Some("unsupported or unreadable media")
    } else {
        None
    }
}

/// Maps raw `yt-dlp` stderr to a short, fixed, safe UI error message.
/// Never echoes raw URLs, cookies, file paths, or CLI arguments.
pub fn classify_ytdlp_stderr_reason(stderr: &str, fallback: &'static str) -> String {
    let low = stderr.to_ascii_lowercase();
    let msg = if low.contains("sign in")
        || low.contains("confirm you")
        || low.contains("cookies")
        || low.contains("login")
        || low.contains("private video")
    {
        "YouTube sign-in required or session expired"
    } else if low.contains("age-restricted") || low.contains("confirm your age") {
        "Age-restricted video requires YouTube sign-in"
    } else if low.contains("403") || low.contains("forbidden") {
        "YouTube access denied (HTTP 403)"
    } else if low.contains("404") || low.contains("video unavailable") || low.contains("removed") {
        "Video unavailable"
    } else if low.contains("requested format") || low.contains("no video formats") {
        "No compatible 480p or audio format available"
    } else if low.contains("timed out")
        || low.contains("timeout")
        || low.contains("unable to download webpage")
        || low.contains("temporary failure in name resolution")
        || low.contains("network")
        || low.contains("connection")
    {
        "Network error — check Wi-Fi"
    } else {
        fallback
    };
    msg.to_string()
}

fn classify_mpv_ipc_error(err_str: &str) -> String {
    match err_str {
        "property unavailable" => "Playback control unavailable".to_string(),
        "property not found" => "Playback property unavailable".to_string(),
        "invalid parameter" => "Playback control rejected".to_string(),
        "command failed" | "error running command" => "Playback command failed".to_string(),
        _ => "Playback control rejected by mpv".to_string(),
    }
}

fn truncate_bounded(s: &str, max_len: usize) -> String {
    let trimmed = s.trim();
    if trimmed.len() <= max_len {
        return trimmed.to_string();
    }
    let keep = max_len.saturating_sub(3);
    let mut cut = 0;
    for (idx, ch) in trimmed.char_indices() {
        if idx + ch.len_utf8() > keep {
            break;
        }
        cut = idx + ch.len_utf8();
    }
    format!("{}...", trimmed[..cut].trim_end())
}

/// Clamps an `mpv` timestamp/duration to a finite non-negative number of seconds.
fn clamp_nonnegative_secs(val: f64) -> f64 {
    if val.is_finite() {
        val.max(0.0)
    } else {
        0.0
    }
}

/// Formats playback timestamp as `MM:SS` (or `H:MM:SS` for >= 1 hour).
pub fn format_playback_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn format_seek_delta(delta_secs: f64) -> String {
    let rounded = delta_secs.round() as i64;
    if rounded >= 0 {
        format!("+{rounded}s")
    } else {
        format!("{rounded}s")
    }
}

/// Computes the safe upper seek timestamp for a known duration so seeks stay inside
/// the valid range and avoid triggering immediate EOF exit on `--idle=no`.
pub fn safe_max_seek_pos(duration_secs: f64) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.5 {
        return 0.0;
    }
    let margin = (duration_secs * 0.1).clamp(0.25, 1.0);
    (duration_secs - margin).max(0.0)
}

/// Computes an exact clamped absolute seek target when valid bounds are known:
/// - When `duration_secs > 0`: clamps `current_pos_secs + delta_secs` into
///   `[0.0, safe_max_seek_pos(duration_secs)]` to avoid EOF.
/// - When `duration_secs` is unknown and seeking backward from a known position:
///   clamps into `[0.0, +inf)`.
/// - Otherwise returns `None` to use an exact relative seek (`relative+exact`).
pub fn compute_clamped_seek_target(
    current_pos_secs: f64,
    duration_secs: f64,
    delta_secs: f64,
    known_clock: bool,
) -> Option<f64> {
    if !delta_secs.is_finite() {
        return None;
    }
    let cur = if current_pos_secs.is_finite() {
        current_pos_secs.max(0.0)
    } else {
        0.0
    };
    if duration_secs.is_finite() && duration_secs > 0.0 {
        let max_pos = safe_max_seek_pos(duration_secs);
        Some((cur + delta_secs).clamp(0.0, max_pos))
    } else if known_clock && delta_secs < 0.0 {
        Some((cur + delta_secs).max(0.0))
    } else {
        None
    }
}

fn with_video_hint(msg: String, add_hint: bool) -> String {
    if add_hint {
        truncate_bounded(&format!("{msg}{AUDIO_ONLY_HINT}"), MAX_DIAG_ERROR_LEN)
    } else {
        truncate_bounded(&msg, MAX_DIAG_ERROR_LEN)
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn classify_process_exit(
    success: bool,
    code: Option<i32>,
    stderr: &str,
    elapsed: Duration,
    clock_has_advanced: bool,
    eof_reached: bool,
    time_pos_secs: f64,
    duration_secs: f64,
    speed: f64,
    title: &str,
) -> (PlaybackExitKind, PlaybackDiagState, String) {
    classify_process_exit_for_mode(
        success,
        code,
        stderr,
        elapsed,
        clock_has_advanced,
        eof_reached,
        time_pos_secs,
        duration_secs,
        speed,
        title,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn classify_process_exit_for_mode(
    success: bool,
    code: Option<i32>,
    stderr: &str,
    elapsed: Duration,
    clock_has_advanced: bool,
    eof_reached: bool,
    time_pos_secs: f64,
    duration_secs: f64,
    speed: f64,
    title: &str,
    video_requested: bool,
) -> (PlaybackExitKind, PlaybackDiagState, String) {
    let reason = classify_mpv_stderr_reason(stderr);
    let video_output_failed = video_requested && reason == Some(REASON_VIDEO_OUTPUT_UNAVAILABLE);
    let code_lbl = code
        .map(|c| format!("code {c}"))
        .unwrap_or_else(|| "signal".into());
    let eff_speed = if speed.is_finite() && speed > 0.01 {
        speed.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let eof_tol = (2.5 * eff_speed + 1.0).max(3.5);
    let remaining = if duration_secs.is_finite() && duration_secs > 0.0 {
        Some((duration_secs - time_pos_secs.max(0.0)).max(0.0))
    } else {
        None
    };
    let near_known_end = remaining.map_or(false, |rem| {
        rem <= eof_tol && (clock_has_advanced || elapsed.as_secs_f64() + 0.5 >= rem / eff_speed)
    });
    let clearly_before_end = remaining.map_or(false, |rem| !eof_reached && rem > eof_tol);

    if video_output_failed {
        let (kind, state, prefix) = if !clock_has_advanced || clearly_before_end {
            (
                PlaybackExitKind::EarlyExit,
                PlaybackDiagState::EarlyExit,
                "Playback exited early",
            )
        } else {
            (
                PlaybackExitKind::Error,
                PlaybackDiagState::Error,
                "Playback error",
            )
        };
        return (
            kind,
            state,
            with_video_hint(format!("{prefix}: {REASON_VIDEO_OUTPUT_UNAVAILABLE}"), true),
        );
    }

    if !success {
        let (kind, state, prefix) = if !clock_has_advanced {
            (
                PlaybackExitKind::EarlyExit,
                PlaybackDiagState::EarlyExit,
                "Playback exited early",
            )
        } else {
            (PlaybackExitKind::Error, PlaybackDiagState::Error, "Playback error")
        };
        let msg = match reason {
            Some(r) => format!("{prefix}: {r}"),
            None => with_video_hint(
                format!("{prefix} ({code_lbl})"),
                video_requested && !clock_has_advanced,
            ),
        };
        (kind, state, msg)
    } else if eof_reached {
        let msg = if title.trim().is_empty() {
            "Playback finished (EOF)".to_string()
        } else {
            truncate_bounded(&format!("Playback finished: {}", title.trim()), MAX_DIAG_ERROR_LEN)
        };
        (PlaybackExitKind::Eof, PlaybackDiagState::Eof, msg)
    } else if clearly_before_end {
        let msg = match reason {
            Some(r) => format!("Playback exited early: {r}"),
            None => with_video_hint(
                "Playback exited early before end".to_string(),
                video_requested && !clock_has_advanced,
            ),
        };
        (PlaybackExitKind::EarlyExit, PlaybackDiagState::EarlyExit, msg)
    } else if !clock_has_advanced && !near_known_end {
        let msg = match reason {
            Some(r) => format!("Playback exited early: {r}"),
            None => with_video_hint(
                "Playback exited early before starting".to_string(),
                video_requested,
            ),
        };
        (PlaybackExitKind::EarlyExit, PlaybackDiagState::EarlyExit, msg)
    } else if let Some(r) = reason.filter(|_| !near_known_end) {
        (
            PlaybackExitKind::EarlyExit,
            PlaybackDiagState::EarlyExit,
            format!("Playback exited early: {r}"),
        )
    } else {
        let msg = if title.trim().is_empty() {
            "Playback finished (EOF)".to_string()
        } else {
            truncate_bounded(&format!("Playback finished: {}", title.trim()), MAX_DIAG_ERROR_LEN)
        };
        (PlaybackExitKind::Eof, PlaybackDiagState::Eof, msg)
    }
}

pub struct MpvController {
    child: Option<Child>,
    sock_path: Option<PathBuf>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_done: Arc<AtomicBool>,
    pub title: String,
    pub source: String,
    pub audio_only: bool,
    pub keep_screen_on: bool,
    pub snapshot: MpvClockSnapshot,
    started_at: Option<Instant>,
    last_poll_at: Option<Instant>,
    first_clock_seen: bool,
    clock_has_advanced: bool,
    last_clock_pos: f64,
    last_clock_advance_at: Option<Instant>,
    stall_osd_active: bool,
    pending_exit: Option<PlaybackExitReport>,
}

impl Default for MpvController {
    fn default() -> Self {
        Self::new()
    }
}

impl MpvController {
    pub fn new() -> Self {
        Self {
            child: None,
            sock_path: None,
            stderr_tail: Arc::new(Mutex::new(String::new())),
            stderr_done: Arc::new(AtomicBool::new(true)),
            title: String::new(),
            source: String::new(),
            audio_only: false,
            keep_screen_on: false, // Default OFF per §12
            snapshot: MpvClockSnapshot::default(),
            started_at: None,
            last_poll_at: None,
            first_clock_seen: false,
            clock_has_advanced: false,
            last_clock_pos: 0.0,
            last_clock_advance_at: None,
            stall_osd_active: false,
            pending_exit: None,
        }
    }

    /// Cached check for `mpv` availability (probed once per process, never inside render loops).
    pub fn is_available() -> bool {
        *MPV_AVAILABLE_CACHE.get_or_init(|| {
            Command::new("mpv")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
    }

    fn last_stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn take_exit_report(&mut self) -> Option<PlaybackExitReport> {
        self.pending_exit.take()
    }

    pub fn clear_diagnostic(&mut self) {
        if !self.snapshot.running {
            self.snapshot.diag_state = PlaybackDiagState::Idle;
            self.snapshot.diag_note = None;
            self.snapshot.last_error = None;
            self.pending_exit = None;
        }
    }

    /// Concise, bounded single-line status shared by Media and YouTube.
    /// Puts `[B Cancel]` and diagnostic state first so long titles never hide cancel guidance.
    pub fn status_banner_text(&self, include_speed: bool) -> String {
        let sp = &self.snapshot;
        if sp.running {
            if matches!(
                sp.diag_state,
                PlaybackDiagState::Starting | PlaybackDiagState::BufferingOrStalled
            ) {
                let note = sp.diag_note.as_deref().unwrap_or(sp.status_label());
                let line = if self.title.trim().is_empty() {
                    format!("[B Cancel] {note}")
                } else {
                    format!("[B Cancel] {note} · {}", self.title.trim())
                };
                return truncate_bounded(&line, MAX_DIAG_ERROR_LEN);
            }
            let mode = if self.audio_only || !sp.vid_enabled {
                "Audio · "
            } else {
                ""
            };
            let pos = sp.time_pos_secs.max(0.0) as u64;
            let dur = sp.duration_secs.max(0.0) as u64;
            let base = format!(
                "{} · {}{} · {:02}:{:02}/{:02}:{:02}",
                self.title,
                mode,
                sp.status_label(),
                pos / 60,
                pos % 60,
                dur / 60,
                dur % 60
            );
            if include_speed {
                let spd = if sp.speed > 0.01 { sp.speed } else { 1.0 };
                format!("{base} · {spd:.2}x")
            } else {
                base
            }
        } else if let Some(note) = &sp.diag_note {
            truncate_bounded(note, MAX_DIAG_ERROR_LEN)
        } else {
            truncate_bounded(&format!("{} · Stopped", self.title), MAX_DIAG_ERROR_LEN)
        }
    }

    /// True ONLY when an active video (not audio-only) session is genuinely playing:
    /// running, video track enabled, not paused, not buffering, not EOF, and diagnostic
    /// state confirms active playback (`PlaybackDiagState::Playing`).
    pub fn is_genuinely_playing_video(&self) -> bool {
        self.snapshot.running
            && !self.audio_only
            && self.snapshot.vid_enabled
            && !self.snapshot.paused
            && !self.snapshot.buffering
            && !self.snapshot.eof_reached
            && self.snapshot.diag_state == PlaybackDiagState::Playing
    }

    #[cfg(test)]
    pub fn attach_mock_ipc_for_test(&mut self, child: Child, sock_path: PathBuf) {
        self.child = Some(child);
        self.sock_path = Some(sock_path);
    }

    pub fn is_active(&mut self) -> bool {
        if let Some(ch) = self.child.as_mut() {
            match ch.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    self.cleanup_socket();
                    set_audio_idle();
                    let elapsed = self
                        .started_at
                        .map(|t| t.elapsed())
                        .unwrap_or(PLAYBACK_EARLY_EXIT_WINDOW);
                    let stderr_deadline = Instant::now() + Duration::from_millis(40);
                    while !self.stderr_done.load(Ordering::Acquire)
                        && Instant::now() < stderr_deadline
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    let tail = self.last_stderr_tail();
                    let (kind, diag_state, msg) = classify_process_exit_for_mode(
                        status.success(),
                        status.code(),
                        &tail,
                        elapsed,
                        self.clock_has_advanced,
                        self.snapshot.eof_reached,
                        self.snapshot.time_pos_secs,
                        self.snapshot.duration_secs,
                        self.snapshot.speed,
                        &self.title,
                        !self.audio_only,
                    );
                    self.stall_osd_active = false;
                    self.snapshot.running = false;
                    self.snapshot.vid_enabled = false;
                    self.snapshot.decoded_fps = 0.0;
                    self.snapshot.buffering = false;
                    self.snapshot.diag_state = diag_state;
                    self.snapshot.diag_note = Some(msg.clone());
                    if kind != PlaybackExitKind::Eof {
                        self.snapshot.last_error = Some(msg.clone());
                    } else {
                        self.snapshot.last_error = None;
                    }
                    self.pending_exit = Some(PlaybackExitReport {
                        kind,
                        title: self.title.clone(),
                        message: msg,
                    });
                    false
                }
                Ok(None) => true,
                Err(_) => {
                    self.child = None;
                    self.cleanup_socket();
                    set_audio_idle();
                    let msg = "Playback monitor error".to_string();
                    self.snapshot.running = false;
                    self.snapshot.vid_enabled = false;
                    self.snapshot.decoded_fps = 0.0;
                    self.snapshot.buffering = false;
                    self.snapshot.diag_state = PlaybackDiagState::Error;
                    self.snapshot.diag_note = Some(msg.clone());
                    self.snapshot.last_error = Some(msg.clone());
                    self.pending_exit = Some(PlaybackExitReport {
                        kind: PlaybackExitKind::Error,
                        title: self.title.clone(),
                        message: msg,
                    });
                    false
                }
            }
        } else {
            false
        }
    }

    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    /// Launches a supervised `mpv` child with a private IPC socket and clean environment (§15).
    /// `vo_override` is e.g. `"drm"` on R36 hardware or `"null"` in headless tests.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        source: &str,
        title: &str,
        audio_only: bool,
        start_secs: f64,
        speed: f32,
        audio_out: AudioOutput,
        vo_override: Option<&str>,
        extra_audio: Option<&str>,
    ) -> Result<(), String> {
        self.start_with_headers(
            source,
            title,
            audio_only,
            start_secs,
            speed,
            audio_out,
            vo_override,
            extra_audio,
            None,
        )
    }

    /// Full launch entry point accepting optional non-sensitive HTTP headers (e.g. `User-Agent`)
    /// resolved by `yt-dlp` so CDN video and `--audio-files-append` streams share client identity.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_headers(
        &mut self,
        source: &str,
        title: &str,
        audio_only: bool,
        start_secs: f64,
        speed: f32,
        audio_out: AudioOutput,
        vo_override: Option<&str>,
        extra_audio: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<(), String> {
        if source.trim().is_empty() {
            return Err("No playback source provided".into());
        }
        self.stop();

        // Wake audio output before starting playback
        set_audio_output(audio_out);
        std::thread::sleep(Duration::from_millis(25));

        let seq = MPV_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let sock = std::env::temp_dir().join(format!(
            "gnosis_mpv_{}_{}.sock",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_file(&sock);

        let mut cmd = Command::new("mpv");
        cmd.arg("--no-config")
            .arg("--ytdl=no")
            .arg("--idle=no")
            .arg("--no-input-terminal")
            .arg("--msg-level=all=error")
            .arg("--aid=auto")
            .arg("--mute=no")
            // Force 2ch stereo downmix so 5.1 YouTube tracks (e.g. itag 258/328) never fail on
            // 2-channel embedded ALSA codecs like rockchip-rk817.
            .arg("--audio-channels=stereo")
            .arg("--audio-pitch-correction=yes")
            .arg("--hr-seek=yes")
            .arg(format!("--speed={speed:.2}"))
            .arg(format!("--input-ipc-server={}", sock.display()));
        apply_stream_command_defaults(
            &mut cmd,
            is_http_stream(source, extra_audio),
            cfg!(all(target_os = "linux", target_env = "gnu")),
            |key| std::env::var_os(key),
        );

        if let Some(ua) = user_agent {
            let trimmed = ua.trim();
            if !trimmed.is_empty() && !trimmed.contains('\n') && !trimmed.contains('\r') {
                cmd.arg(format!("--user-agent={trimmed}"));
            }
        }

        if start_secs > 0.5 {
            cmd.arg(format!("--start={start_secs:.2}"));
        }
        for arg in video_output_args(
            audio_only,
            vo_override,
            cfg!(target_os = "linux"),
            has_graphical_session_env(),
            supports_fast_drm_scale,
        ) {
            cmd.arg(arg);
        }

        // Prefer ALSA on Linux handhelds; allow fallback in Docker/desktop
        if Path::new("/proc/asound/card0").exists() {
            cmd.arg("--ao=alsa");
        }
        if let Some(aurl) = extra_audio {
            cmd.arg(format!("--audio-files-append={aurl}"));
        }
        cmd.arg("--").arg(source);

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Put mpv in its own process group so stop()/disable() reaps the entire tree (§15),
            // apply umask(0077) for owner-only IPC sockets, and merge stdout into piped stderr
            // because R36 mpv 0.35 emits VO init errors on stdout.
            unsafe {
                cmd.pre_exec(|| {
                    libc_setsid();
                    libc_umask(0o077);
                    redirect_stdout_to_stderr()
                });
            }
        }

        let mut child = match cmd.spawn() {
            Ok(ch) => ch,
            Err(_) => {
                let msg = "Failed to launch mpv (is mpv installed?)".to_string();
                self.title = title.to_string();
                self.snapshot.diag_state = PlaybackDiagState::Error;
                self.snapshot.diag_note = Some(msg.clone());
                self.snapshot.last_error = Some(msg.clone());
                set_audio_idle();
                return Err(msg);
            }
        };

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_done = Arc::new(AtomicBool::new(true));
        if let Some(mut err_pipe) = child.stderr.take() {
            stderr_done.store(false, Ordering::Release);
            let sink = Arc::clone(&stderr_buf);
            let done_flag = Arc::clone(&stderr_done);
            if std::thread::Builder::new()
                .name("mpv-stderr".into())
                .spawn(move || {
                    let mut chunk = [0u8; 1024];
                    loop {
                        match err_pipe.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let text = String::from_utf8_lossy(&chunk[..n]);
                                if let Ok(mut g) = sink.lock() {
                                    g.push_str(&text);
                                    if g.len() > 4096 {
                                        let keep_from = g.len() - 4096;
                                        let mut cut = keep_from;
                                        while cut < g.len() && !g.is_char_boundary(cut) {
                                            cut += 1;
                                        }
                                        g.drain(..cut);
                                    }
                                }
                            }
                        }
                    }
                    done_flag.store(true, Ordering::Release);
                })
                .is_err()
            {
                stderr_done.store(true, Ordering::Release);
            }
        }

        let now = Instant::now();
        self.child = Some(child);
        self.sock_path = Some(sock.clone());
        self.stderr_tail = stderr_buf;
        self.stderr_done = stderr_done;
        self.title = title.to_string();
        self.source = source.to_string();
        self.audio_only = audio_only;
        self.started_at = Some(now);
        self.last_poll_at = None;
        self.first_clock_seen = false;
        self.clock_has_advanced = false;
        let start_pos = clamp_nonnegative_secs(start_secs);
        self.last_clock_pos = start_pos;
        self.last_clock_advance_at = Some(now);
        self.stall_osd_active = false;
        self.pending_exit = None;
        self.snapshot = MpvClockSnapshot {
            running: true,
            paused: false,
            time_pos_secs: start_pos,
            duration_secs: 0.0,
            speed: speed as f64,
            vid_enabled: !audio_only,
            decoded_fps: 0.0,
            buffering: false,
            eof_reached: false,
            diag_state: PlaybackDiagState::Starting,
            diag_note: Some("Starting playback...".into()),
            last_error: None,
        };

        // Brief non-blocking wait (up to 200ms) so fast startups have an IPC socket ready without
        // stalling the UI thread on slow network streams.
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            if sock.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
                }
                break;
            }
            if !self.is_active() {
                let err = self
                    .pending_exit
                    .take()
                    .map(|r| r.message)
                    .or_else(|| self.snapshot.last_error.clone())
                    .unwrap_or_else(|| "Playback exited immediately on startup".into());
                return Err(err);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn send_ipc(&self, json_line: &str) -> Result<serde_json::Value, String> {
        let Some(sock) = &self.sock_path else {
            return Err("No active mpv playback".into());
        };
        let mut stream = UnixStream::connect(sock)
            .map_err(|_| "mpv control socket unavailable".to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));
        stream
            .write_all(format!("{json_line}\n").as_bytes())
            .map_err(|_| "Failed to send command to mpv".to_string())?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        for _ in 0..12 {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|_| "Timed out waiting for mpv reply".to_string())?;
            if n == 0 {
                break;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                if let Some(err_str) = v.get("error").and_then(|e| e.as_str()) {
                    if err_str == "success" {
                        return Ok(v);
                    }
                    return Err(classify_mpv_ipc_error(err_str));
                }
            }
        }
        Err("No IPC reply from mpv".into())
    }

    fn send_ipc_fire_and_forget(&self, json_line: &str) {
        let Some(sock) = &self.sock_path else {
            return;
        };
        let Ok(mut stream) = UnixStream::connect(sock) else {
            return;
        };
        let _ = stream.set_write_timeout(Some(Duration::from_millis(30)));
        let _ = stream.write_all(format!("{json_line}\n").as_bytes());
    }

    /// Shared throttled poll entry point for Media and YouTube: reports clock updates,
    /// diagnostic transitions, and non-user-stopped shutdowns (error, early exit, EOF)
    /// without adding extra polling frequency.
    pub fn poll_status(&mut self, min_interval: Duration) -> MpvPollUpdate {
        let was_active = self.is_active();
        if let Some(exit) = self.take_exit_report() {
            return MpvPollUpdate {
                changed: true,
                exit: Some(exit),
            };
        }
        if !was_active {
            return MpvPollUpdate::default();
        }
        let changed = self.poll_clock_throttled(min_interval);
        let exit = self.take_exit_report();
        MpvPollUpdate {
            changed: changed || exit.is_some(),
            exit,
        }
    }

    /// Throttled clock poll for the main event loop: runs at most once per `min_interval`
    /// and never stalls button presses. Returns `true` if any visible playback state changed.
    pub fn poll_clock_throttled(&mut self, min_interval: Duration) -> bool {
        if !self.is_active() {
            return self.pending_exit.is_some();
        }
        if let Some(last) = self.last_poll_at {
            if last.elapsed() < min_interval {
                return false;
            }
        }
        let prev_sec = self.snapshot.time_pos_secs as u64;
        let prev_paused = self.snapshot.paused;
        let prev_vid = self.snapshot.vid_enabled;
        let prev_dur = self.snapshot.duration_secs as u64;
        let prev_diag = self.snapshot.diag_state;
        let prev_note = self.snapshot.diag_note.clone();
        let prev_running = self.snapshot.running;
        let snap = self.poll_clock();
        (snap.time_pos_secs as u64) != prev_sec
            || snap.paused != prev_paused
            || snap.vid_enabled != prev_vid
            || (snap.duration_secs as u64) != prev_dur
            || snap.diag_state != prev_diag
            || snap.diag_note != prev_note
            || snap.running != prev_running
    }

    fn evaluate_diagnostics_at(
        &mut self,
        now: Instant,
        _got_ipc_reply: bool,
        observed_pos: Option<f64>,
        paused_for_cache: bool,
        _core_idle: bool,
    ) {
        self.snapshot.buffering = paused_for_cache;
        if self.snapshot.paused {
            self.snapshot.diag_state = PlaybackDiagState::Paused;
            self.snapshot.diag_note = None;
            self.last_clock_advance_at = Some(now);
            return;
        }

        if let Some(pos) = observed_pos {
            self.first_clock_seen = true;
            if (pos - self.last_clock_pos).abs() > 0.05 {
                self.clock_has_advanced = true;
                self.last_clock_pos = pos;
                self.last_clock_advance_at = Some(now);
            }
        }

        let since_start = self
            .started_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO);
        let since_advance = self
            .last_clock_advance_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(since_start);

        if !self.clock_has_advanced {
            // Pre-roll loading: keep Starting/Buffering distinct from post-playback stall.
            if since_start >= PLAYBACK_STALL_THRESHOLD {
                self.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
                self.snapshot.diag_note = Some(if paused_for_cache {
                    "Buffering (4s+)".into()
                } else {
                    "Starting (4s+)".into()
                });
            } else {
                self.snapshot.diag_state = PlaybackDiagState::Starting;
                self.snapshot.diag_note = Some(if paused_for_cache {
                    "Buffering...".into()
                } else {
                    "Starting...".into()
                });
            }
        } else if since_advance >= PLAYBACK_STALL_THRESHOLD {
            // Playback already progressed, then clock stopped advancing (even if time-pos is missing).
            self.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
            self.snapshot.diag_note = Some(if paused_for_cache {
                "Buffering stalled (4s+)".into()
            } else {
                "Playback stalled (4s+)".into()
            });
        } else {
            self.snapshot.diag_state = PlaybackDiagState::Playing;
            self.snapshot.diag_note = None;
        }
    }

    /// Computes a one-shot `mpv` OSD `show-text` IPC command for fullscreen video stalls
    /// (sent once on transition to a real post-playback clock stall, cleared on recovery/pause).
    fn sync_stall_osd_command(&mut self) -> Option<&'static str> {
        let should_show = self.snapshot.running
            && self.snapshot.vid_enabled
            && !self.audio_only
            && self.clock_has_advanced
            && self.snapshot.diag_state == PlaybackDiagState::BufferingOrStalled;
        if should_show {
            if !self.stall_osd_active {
                self.stall_osd_active = true;
                Some(if self.snapshot.buffering {
                    "{\"command\":[\"show-text\",\"Buffering stalled — Press B to cancel\",5000]}"
                } else {
                    "{\"command\":[\"show-text\",\"Playback stalled — Press B to cancel\",5000]}"
                })
            } else {
                None
            }
        } else if self.stall_osd_active {
            self.stall_osd_active = false;
            Some("{\"command\":[\"show-text\",\"\",0]}")
        } else {
            None
        }
    }

    fn apply_stall_osd(&mut self) {
        if let Some(cmd) = self.sync_stall_osd_command() {
            self.send_ipc_fire_and_forget(cmd);
        }
    }

    /// Queries real `mpv` clock & playback properties in a SINGLE batched IPC socket round-trip
    /// with a tight 80ms timeout so UI responsiveness stays crisp even during network buffering.
    pub fn poll_clock(&mut self) -> MpvClockSnapshot {
        let now = Instant::now();
        self.last_poll_at = Some(now);
        if !self.is_active() {
            return self.snapshot.clone();
        }
        let Some(sock) = &self.sock_path else {
            self.evaluate_diagnostics_at(now, false, None, false, false);
            self.apply_stall_osd();
            return self.snapshot.clone();
        };
        let Ok(mut stream) = UnixStream::connect(sock) else {
            self.evaluate_diagnostics_at(now, false, None, false, false);
            self.apply_stall_osd();
            return self.snapshot.clone();
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));

        let batch = concat!(
            "{\"command\":[\"get_property\",\"time-pos\"],\"request_id\":1}\n",
            "{\"command\":[\"get_property\",\"duration\"],\"request_id\":2}\n",
            "{\"command\":[\"get_property\",\"pause\"],\"request_id\":3}\n",
            "{\"command\":[\"get_property\",\"speed\"],\"request_id\":4}\n",
            "{\"command\":[\"get_property\",\"vid\"],\"request_id\":5}\n",
            "{\"command\":[\"get_property\",\"estimated-vf-fps\"],\"request_id\":6}\n",
            "{\"command\":[\"get_property\",\"paused-for-cache\"],\"request_id\":7}\n",
            "{\"command\":[\"get_property\",\"eof-reached\"],\"request_id\":8}\n",
            "{\"command\":[\"get_property\",\"core-idle\"],\"request_id\":9}\n"
        );
        if stream.write_all(batch.as_bytes()).is_err() {
            self.evaluate_diagnostics_at(now, false, None, false, false);
            self.apply_stall_osd();
            return self.snapshot.clone();
        }

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut replies = 0u8;
        let mut observed_pos: Option<f64> = None;
        let mut paused_for_cache = false;
        let mut core_idle = false;
        for _ in 0..32 {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) else {
                        continue;
                    };
                    replies += 1;
                    let ok = v.get("error").and_then(|e| e.as_str()) == Some("success");
                    if ok {
                        match rid {
                            1 => {
                                if let Some(pos) = v.get("data").and_then(|d| d.as_f64()) {
                                    let clamped = clamp_nonnegative_secs(pos);
                                    self.snapshot.time_pos_secs = clamped;
                                    observed_pos = Some(clamped);
                                }
                            }
                            2 => {
                                if let Some(dur) = v.get("data").and_then(|d| d.as_f64()) {
                                    self.snapshot.duration_secs = clamp_nonnegative_secs(dur);
                                }
                            }
                            3 => {
                                if let Some(paused) = v.get("data").and_then(|d| d.as_bool()) {
                                    self.snapshot.paused = paused;
                                }
                            }
                            4 => {
                                if let Some(spd) = v.get("data").and_then(|d| d.as_f64()) {
                                    self.snapshot.speed = spd;
                                }
                            }
                            5 => {
                                if let Some(d) = v.get("data") {
                                    self.snapshot.vid_enabled =
                                        d.as_bool().unwrap_or(true) && d.as_str() != Some("no");
                                }
                            }
                            6 => {
                                if let Some(fps) = v.get("data").and_then(|d| d.as_f64()) {
                                    self.snapshot.decoded_fps = fps;
                                } else if !self.snapshot.vid_enabled {
                                    self.snapshot.decoded_fps = 0.0;
                                }
                            }
                            7 => {
                                if let Some(b) = v.get("data").and_then(|d| d.as_bool()) {
                                    paused_for_cache = b;
                                }
                            }
                            8 => {
                                if let Some(eof) = v.get("data").and_then(|d| d.as_bool()) {
                                    self.snapshot.eof_reached = eof;
                                }
                            }
                            9 => {
                                if let Some(idle) = v.get("data").and_then(|d| d.as_bool()) {
                                    core_idle = idle;
                                }
                            }
                            _ => {}
                        }
                    }
                    if replies >= 9 {
                        break;
                    }
                }
            }
        }
        drop(reader);
        self.snapshot.running = true;
        self.evaluate_diagnostics_at(now, replies > 0, observed_pos, paused_for_cache, core_idle);
        self.apply_stall_osd();
        self.snapshot.clone()
    }

    fn estimated_time_pos_secs(&self) -> f64 {
        let base = if self.snapshot.time_pos_secs.is_finite() {
            self.snapshot.time_pos_secs.max(0.0)
        } else {
            0.0
        };
        if self.snapshot.paused || self.snapshot.buffering || !self.clock_has_advanced {
            return base;
        }
        let dt = self
            .last_poll_at
            .map(|t| t.elapsed().as_secs_f64().clamp(0.0, 2.0))
            .unwrap_or(0.0);
        let spd = if self.snapshot.speed.is_finite() && self.snapshot.speed > 0.01 {
            self.snapshot.speed.clamp(0.5, 3.0)
        } else {
            1.0
        };
        let est = base + dt * spd;
        if self.snapshot.duration_secs.is_finite() && self.snapshot.duration_secs > 0.0 {
            est.min(self.snapshot.duration_secs)
        } else {
            est
        }
    }

    /// Formats concise fullscreen OSD status showing time (and duration if known) and speed.
    pub fn format_osd_status(&self, prefix: Option<&str>) -> String {
        let pos = format_playback_time(self.snapshot.time_pos_secs);
        let time_part = if self.snapshot.duration_secs.is_finite() && self.snapshot.duration_secs > 0.0 {
            format!("{pos} / {}", format_playback_time(self.snapshot.duration_secs))
        } else {
            pos
        };
        let spd = if self.snapshot.speed.is_finite() && self.snapshot.speed > 0.01 {
            self.snapshot.speed
        } else {
            1.0
        };
        let state_part = if self.snapshot.paused { "Paused · " } else { "" };
        match prefix {
            Some(p) if !p.is_empty() => format!("{p} · {state_part}{time_part} · {spd:.2}x"),
            _ => format!("{state_part}{time_part} · {spd:.2}x"),
        }
    }

    /// Sends a brief non-blocking `mpv` OSD `show-text` message during visible fullscreen
    /// video playback (never blocks UI, never overrides an active stall warning).
    pub fn show_osd_text(&self, text: &str, duration_ms: u32) {
        if !self.snapshot.running
            || !self.snapshot.vid_enabled
            || self.audio_only
            || self.stall_osd_active
            || text.is_empty()
        {
            return;
        }
        if let Ok(escaped) = serde_json::to_string(text) {
            let cmd = format!("{{\"command\":[\"show-text\",{escaped},{duration_ms}]}}");
            self.send_ipc_fire_and_forget(&cmd);
        }
    }

    /// Displays current fullscreen time and speed summary on `mpv` OSD.
    pub fn show_osd_summary(&self) {
        let msg = self.format_osd_status(None);
        self.show_osd_text(&msg, 1500);
    }

    fn show_seek_osd(&self, delta_secs: f64) {
        let delta_lbl = format_seek_delta(delta_secs);
        let msg = self.format_osd_status(Some(&delta_lbl));
        self.show_osd_text(&msg, 1500);
    }

    fn show_speed_osd(&self, speed: f64) {
        let pos = format_playback_time(self.snapshot.time_pos_secs);
        let time_part = if self.snapshot.duration_secs.is_finite() && self.snapshot.duration_secs > 0.0 {
            format!("{pos} / {}", format_playback_time(self.snapshot.duration_secs))
        } else {
            pos
        };
        let state_part = if self.snapshot.paused { "Paused · " } else { "" };
        let msg = format!("Speed {speed:.2}x · {state_part}{time_part}");
        self.show_osd_text(&msg, 1500);
    }

    pub fn toggle_pause(&mut self) -> Result<bool, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        let next = !self.snapshot.paused;
        self.send_ipc(&format!("{{\"command\":[\"set_property\",\"pause\",{next}]}}"))?;
        self.snapshot.paused = next;
        let now = Instant::now();
        self.last_clock_advance_at = Some(now);
        if next {
            self.snapshot.diag_state = PlaybackDiagState::Paused;
            self.snapshot.diag_note = None;
        } else {
            self.snapshot.diag_state = if self.clock_has_advanced {
                PlaybackDiagState::Playing
            } else {
                PlaybackDiagState::Starting
            };
        }
        self.apply_stall_osd();
        let osd = self.format_osd_status(if next { None } else { Some("Playing") });
        self.show_osd_text(&osd, 1500);
        Ok(next)
    }

    pub fn seek_relative(&mut self, delta_secs: f64) -> Result<f64, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        if !delta_secs.is_finite() {
            return Err("Invalid seek offset".into());
        }
        let cur = self.estimated_time_pos_secs();
        let known_clock = self.first_clock_seen || self.snapshot.time_pos_secs > 0.0;
        let clamped_target = compute_clamped_seek_target(
            cur,
            self.snapshot.duration_secs,
            delta_secs,
            known_clock,
        );
        let cmd = if let Some(target) = clamped_target {
            format!("{{\"command\":[\"seek\",{target:.2},\"absolute+exact\"]}}")
        } else {
            format!("{{\"command\":[\"seek\",{delta_secs:.2},\"relative+exact\"]}}")
        };
        self.send_ipc(&cmd)?;
        if let Some(target) = clamped_target {
            let clamped = clamp_nonnegative_secs(target);
            self.snapshot.time_pos_secs = clamped;
            self.last_clock_pos = clamped;
        }
        self.last_clock_advance_at = Some(Instant::now());
        let snap = self.poll_clock();
        self.show_seek_osd(delta_secs);
        Ok(clamp_nonnegative_secs(snap.time_pos_secs))
    }

    pub fn step_playback_speed(&mut self, delta: isize) -> Result<f64, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        let cur = if self.snapshot.speed > 0.01 {
            self.snapshot.speed as f32
        } else {
            1.0
        };
        let next = step_speed(cur, delta) as f64;
        self.send_ipc(&format!("{{\"command\":[\"set_property\",\"speed\",{next:.2}]}}"))?;
        self.snapshot.speed = next;
        self.show_speed_osd(next);
        Ok(next)
    }

    /// Steps playback speed forward through the full shared 0.5x–3.0x list (including 1.25x),
    /// wrapping from 3.0x back to 0.5x for single-button `A` stepping in Player Actions.
    pub fn cycle_playback_speed(&mut self) -> Result<f64, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        let cur = if self.snapshot.speed > 0.01 {
            self.snapshot.speed as f32
        } else {
            1.0
        };
        let idx = PLAYBACK_SPEEDS
            .iter()
            .position(|&s| (s - cur).abs() < 0.01)
            .unwrap_or(2);
        let next = PLAYBACK_SPEEDS[(idx + 1) % PLAYBACK_SPEEDS.len()] as f64;
        self.send_ipc(&format!("{{\"command\":[\"set_property\",\"speed\",{next:.2}]}}"))?;
        self.snapshot.speed = next;
        self.show_speed_osd(next);
        Ok(next)
    }

    /// Screen-off / background audio continuity (§12, §15): disables video track so zero video
    /// frames decode or present and `vo_drm` releases DRM master while audio continues seamlessly.
    pub fn enter_audio_only_mode(&mut self) -> Result<(), String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        if self.audio_only || !self.snapshot.vid_enabled {
            self.snapshot.vid_enabled = false;
            self.snapshot.decoded_fps = 0.0;
            return Ok(());
        }
        self.send_ipc("{\"command\":[\"set_property\",\"vid\",\"no\"]}")?;
        self.snapshot.vid_enabled = false;
        self.snapshot.decoded_fps = 0.0;
        Ok(())
    }

    /// Releases DRM master before drawing a shell overlay (Actions, Switcher, Quick Controls,
    /// Help, Power) over fbdev so menus are ALWAYS visible. Falls back to stopping `mpv` if IPC
    /// is unresponsive so the user is never trapped behind a frozen video plane.
    pub fn release_display_for_overlay(&mut self) -> bool {
        if !self.is_active() || !self.snapshot.vid_enabled {
            return false;
        }
        if self.enter_audio_only_mode().is_ok() {
            // Give vo_drm a brief moment to release DRM master back to fbdev
            std::thread::sleep(Duration::from_millis(60));
            true
        } else {
            self.stop();
            true
        }
    }

    /// Restores video decoding on wake/foreground return, catching up to the continuous audio clock (§12, §15).
    pub fn restore_video_at_audio_time(&mut self) -> Result<(), String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        if self.audio_only {
            return Ok(());
        }
        self.send_ipc("{\"command\":[\"set_property\",\"vid\",\"auto\"]}")?;
        self.snapshot.vid_enabled = true;
        Ok(())
    }

    /// Stops and reaps the ENTIRE supervised `mpv` process group, closes sockets, and power-gates `spk-ctl`.
    /// Designed to stay fast and responsive when cancelling stalled or starting playback with B.
    pub fn stop(&mut self) {
        if let Some(mut ch) = self.child.take() {
            let stalled = matches!(
                self.snapshot.diag_state,
                PlaybackDiagState::BufferingOrStalled | PlaybackDiagState::Starting
            );
            let mut exited = false;
            if !stalled {
                self.send_ipc_fire_and_forget("{\"command\":[\"quit\"]}");
                let graceful_deadline = Instant::now() + Duration::from_millis(60);
                while Instant::now() < graceful_deadline {
                    if let Ok(Some(_)) = ch.try_wait() {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            if !exited {
                #[cfg(unix)]
                {
                    let pgid = -(ch.id() as i32);
                    unsafe {
                        kill_pgid(pgid, 15);
                    }
                }
                let term_deadline = Instant::now() + Duration::from_millis(80);
                while Instant::now() < term_deadline {
                    if let Ok(Some(_)) = ch.try_wait() {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            if !exited {
                #[cfg(unix)]
                {
                    let pgid = -(ch.id() as i32);
                    unsafe {
                        kill_pgid(pgid, 9);
                    }
                }
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
        self.cleanup_socket();
        self.snapshot.running = false;
        self.snapshot.vid_enabled = false;
        self.snapshot.decoded_fps = 0.0;
        self.snapshot.buffering = false;
        self.snapshot.eof_reached = false;
        self.snapshot.diag_state = PlaybackDiagState::Idle;
        self.snapshot.diag_note = None;
        self.snapshot.last_error = None;
        self.pending_exit = None;
        self.started_at = None;
        self.last_poll_at = None;
        self.first_clock_seen = false;
        self.clock_has_advanced = false;
        self.last_clock_pos = 0.0;
        self.last_clock_advance_at = None;
        self.stall_osd_active = false;
        self.stderr_done = Arc::new(AtomicBool::new(true));
        set_audio_idle();
    }

    fn cleanup_socket(&mut self) {
        if let Some(sock) = self.sock_path.take() {
            let _ = std::fs::remove_file(sock);
        }
    }
}

impl Drop for MpvController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
unsafe fn libc_setsid() {
    extern "C" {
        fn setsid() -> i32;
    }
    let _ = setsid();
}

#[cfg(unix)]
unsafe fn libc_umask(mask: u32) {
    extern "C" {
        fn umask(mask: u32) -> u32;
    }
    let _ = umask(mask);
}

#[cfg(unix)]
unsafe fn redirect_stdout_to_stderr() -> std::io::Result<()> {
    extern "C" {
        fn dup2(oldfd: i32, newfd: i32) -> i32;
    }
    if dup2(2, 1) < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
unsafe fn kill_pgid(pgid: i32, sig: i32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let _ = kill(pgid, sig);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn fixed_error_messages_never_leak_urls_cookies_or_sensitive_args() {
        let raw_mpv = "Failed to open https://rr3---sn-abc.googlevideo.com/videoplayback?expire=999&sig=SECRET_SIG_123 \
                       HTTP 403 Forbidden --cookies /data/secrets/youtube/cookies.txt \
                       --audio-files-append=https://cdn.example/a.m4a Cookie: SID=secret_sid";
        let (_, _, mpv_msg) = classify_process_exit(
            false,
            Some(2),
            raw_mpv,
            Duration::from_millis(500),
            false,
            false,
            0.0,
            0.0,
            1.0,
            "Lecture",
        );
        for secret in [
            "googlevideo.com",
            "https://",
            "SECRET_SIG_123",
            "cookies.txt",
            "/data/secrets",
            "--cookies",
            "--audio-files-append",
            "secret_sid",
        ] {
            assert!(!mpv_msg.contains(secret), "mpv error leaked '{secret}': {mpv_msg}");
        }
        assert!(mpv_msg.contains("403"), "kept fixed safe reason: {mpv_msg}");

        let raw_yt = "ERROR: [youtube] abc: Sign in to confirm you're not a bot --cookies /data/secrets/youtube/cookies.txt https://www.youtube.com/watch?v=abc Cookie: HSID=secret_hsid";
        let yt_msg = classify_ytdlp_stderr_reason(raw_yt, "YouTube request failed");
        for secret in ["https://", "youtube.com", "cookies.txt", "/data/secrets", "secret_hsid"] {
            assert!(!yt_msg.contains(secret), "yt-dlp error leaked '{secret}': {yt_msg}");
        }
        assert!(yt_msg.contains("sign-in"), "kept fixed safe reason: {yt_msg}");
    }

    #[test]
    fn send_ipc_rejects_mpv_error_replies_and_does_not_fake_success() {
        let sock = std::env::temp_dir().join(format!(
            "gnosis_mpv_ipc_unit_{}_{}.sock",
            std::process::id(),
            MPV_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = std::thread::spawn(move || {
            for reply in [
                "{\"event\":\"property-change\"}\n{\"error\":\"property unavailable\"}\n",
                "{\"error\":\"command failed\"}\n",
                "{\"error\":\"property unavailable\"}\n",
                "{\"error\":\"property unavailable\"}\n",
                "{\"error\":\"success\",\"data\":true}\n",
            ] {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 256];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(reply.as_bytes());
                }
            }
        });

        let mut ctrl = MpvController::new();
        ctrl.sock_path = Some(sock.clone());
        ctrl.child = Some(Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap());
        ctrl.snapshot.running = true;
        ctrl.snapshot.paused = false;
        ctrl.snapshot.speed = 1.0;
        ctrl.snapshot.vid_enabled = true;

        assert!(ctrl.toggle_pause().is_err(), "rejected pause must fail");
        assert!(!ctrl.snapshot.paused, "rejected pause must not mutate state");

        assert!(ctrl.seek_relative(10.0).is_err(), "rejected seek must fail");

        assert!(ctrl.step_playback_speed(1).is_err(), "rejected speed must fail");
        assert!((ctrl.snapshot.speed - 1.0).abs() < 0.01, "rejected speed must not mutate state");

        assert!(ctrl.enter_audio_only_mode().is_err(), "rejected vid=no must fail");
        assert!(ctrl.snapshot.vid_enabled, "rejected vid=no must not mutate state");

        let ok = ctrl.toggle_pause();
        assert_eq!(ok.unwrap(), true, "success reply must update pause state");
        assert!(ctrl.snapshot.paused);

        ctrl.stop();
        assert!(!ctrl.snapshot.running);
        let _ = srv.join();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn playback_operations_fail_honestly_when_mpv_inactive() {
        let mut ctrl = MpvController::new();
        assert!(ctrl.toggle_pause().is_err());
        assert!(ctrl.seek_relative(10.0).is_err());
        assert!(ctrl.step_playback_speed(1).is_err());
        assert!(ctrl.enter_audio_only_mode().is_err());
        assert!(ctrl.restore_video_at_audio_time().is_err());
    }

    #[test]
    fn diagnostics_track_startup_stalled_after_4s_and_stop_reaps_stalled_child() {
        let mut ctrl = MpvController::new();
        let t0 = Instant::now();
        ctrl.title = "Lecture 01".into();
        ctrl.started_at = Some(t0);
        ctrl.last_clock_advance_at = Some(t0);
        ctrl.snapshot.running = true;
        ctrl.snapshot.vid_enabled = true;

        // Pre-roll startup within < 4s -> Starting, no stall OSD
        ctrl.evaluate_diagnostics_at(t0 + Duration::from_secs(1), false, None, false, true);
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::Starting);
        assert!(ctrl.sync_stall_osd_command().is_none());

        // Pre-roll loading >= 4s -> BufferingOrStalled (pre-roll label, no post-playback stall OSD)
        ctrl.evaluate_diagnostics_at(t0 + Duration::from_secs(4), false, None, false, true);
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::BufferingOrStalled);
        assert!(ctrl.status_banner_text(false).starts_with("[B Cancel]"));
        assert!(ctrl.sync_stall_osd_command().is_none());

        // Clock begins advancing -> Playing
        ctrl.evaluate_diagnostics_at(t0 + Duration::from_secs(5), true, Some(4.0), false, false);
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::Playing);
        assert!(ctrl.snapshot.diag_note.is_none());

        // Unpaused at 4s for >= 4s with other IPC replies responding but time-pos missing (None)
        // MUST report BufferingOrStalled (NOT Playing) and emit one-shot show-text OSD!
        ctrl.evaluate_diagnostics_at(t0 + Duration::from_secs(9), true, None, false, false);
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::BufferingOrStalled);
        let osd = ctrl
            .sync_stall_osd_command()
            .expect("expected one-shot show-text on real clock stall");
        assert!(osd.contains("\"show-text\"") && osd.contains("Press B to cancel"));
        assert!(
            ctrl.sync_stall_osd_command().is_none(),
            "must not repeatedly send show-text while still stalled"
        );

        // Recovery clears OSD once
        ctrl.evaluate_diagnostics_at(t0 + Duration::from_secs(10), true, Some(5.2), false, false);
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::Playing);
        let clear = ctrl
            .sync_stall_osd_command()
            .expect("expected show-text clear on recovery");
        assert!(clear.contains("\"show-text\",\"\",0"));
        assert!(ctrl.sync_stall_osd_command().is_none());

        // Stop cancels even when stalled without blocking
        ctrl.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
        ctrl.child = Some(Command::new("sh").args(["-c", "sleep 10"]).spawn().unwrap());
        let cancel_t0 = Instant::now();
        ctrl.stop();
        assert!(!ctrl.snapshot.running);
        assert!(!ctrl.is_active());
        assert!(
            cancel_t0.elapsed() < Duration::from_secs(1),
            "stop() on stalled player must remain responsive"
        );
    }

    #[test]
    fn clean_exit_distinguishes_early_exit_no_start_and_actual_eof() {
        // Probe (1): clean exit code 0 at 4s of known 366s, eof_reached=false, already advanced -> EarlyExit
        let (k1, s1, m1) = classify_process_exit(
            true,
            Some(0),
            "",
            Duration::from_secs(5),
            true,
            false,
            4.0,
            366.0,
            1.0,
            "Cardiology",
        );
        assert_eq!(k1, PlaybackExitKind::EarlyExit);
        assert_eq!(s1, PlaybackDiagState::EarlyExit);
        assert!(m1.contains("exited early"));

        // No-start beyond 4s (exited 0 at 7s without ever advancing) -> EarlyExit
        let (k2, s2, _) = classify_process_exit(
            true,
            Some(0),
            "",
            Duration::from_secs(7),
            false,
            false,
            0.0,
            0.0,
            1.0,
            "Cardiology",
        );
        assert_eq!(k2, PlaybackExitKind::EarlyExit);
        assert_eq!(s2, PlaybackDiagState::EarlyExit);

        // Actual EOF via eof_reached=true -> Eof
        let (k3, s3, _) = classify_process_exit(
            true,
            Some(0),
            "",
            Duration::from_secs(366),
            true,
            true,
            365.5,
            366.0,
            1.0,
            "Cardiology",
        );
        assert_eq!(k3, PlaybackExitKind::Eof);
        assert_eq!(s3, PlaybackDiagState::Eof);

        // Actual EOF within polling/speed tolerance (364.5s of 366s at 1x, and 360s of 366s at 2.5x) -> Eof
        let (k4, _, _) = classify_process_exit(
            true,
            Some(0),
            "",
            Duration::from_secs(366),
            true,
            false,
            364.5,
            366.0,
            1.0,
            "Cardiology",
        );
        assert_eq!(k4, PlaybackExitKind::Eof);

        let (k5, _, _) = classify_process_exit(
            true,
            Some(0),
            "",
            Duration::from_secs(150),
            true,
            false,
            360.0,
            366.0,
            2.5,
            "Cardiology",
        );
        assert_eq!(k5, PlaybackExitKind::Eof);
    }

    #[test]
    fn status_banner_puts_cancel_action_first_even_with_long_title() {
        let mut ctrl = MpvController::new();
        ctrl.title = "A".repeat(180);
        ctrl.snapshot.running = true;
        ctrl.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
        ctrl.snapshot.diag_note = Some("Playback stalled (4s+)".into());

        let banner = ctrl.status_banner_text(true);
        assert!(banner.starts_with("[B Cancel] Playback stalled (4s+)"), "got: {banner}");
        assert!(banner.len() <= MAX_DIAG_ERROR_LEN);
    }

    #[test]
    fn poll_clock_sends_show_text_once_on_stall_and_clears_on_recovery() {
        let sock = std::env::temp_dir().join(format!(
            "gnosis_mpv_osd_unit_{}_{}.sock",
            std::process::id(),
            MPV_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let cap_srv = Arc::clone(&captured);
        let srv = std::thread::spawn(move || {
            let responses = [
                // Poll 1: clock missing while other properties reply (triggers stall OSD)
                concat!(
                    "{\"request_id\":1,\"error\":\"property unavailable\"}\n",
                    "{\"request_id\":2,\"data\":366.0,\"error\":\"success\"}\n",
                    "{\"request_id\":3,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":4,\"data\":1.0,\"error\":\"success\"}\n",
                    "{\"request_id\":5,\"data\":1,\"error\":\"success\"}\n",
                    "{\"request_id\":6,\"data\":0.0,\"error\":\"success\"}\n",
                    "{\"request_id\":7,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":8,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":9,\"data\":false,\"error\":\"success\"}\n"
                ),
                // Conn 2: one-shot show-text OSD
                "",
                // Poll 2: still stalled (NO show-text sent)
                concat!(
                    "{\"request_id\":1,\"error\":\"property unavailable\"}\n",
                    "{\"request_id\":3,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":5,\"data\":1,\"error\":\"success\"}\n",
                    "{\"request_id\":7,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":8,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":9,\"data\":false,\"error\":\"success\"}\n"
                ),
                // Poll 3: clock recovers to 5.5s (triggers clear OSD)
                concat!(
                    "{\"request_id\":1,\"data\":5.5,\"error\":\"success\"}\n",
                    "{\"request_id\":2,\"data\":366.0,\"error\":\"success\"}\n",
                    "{\"request_id\":3,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":4,\"data\":1.0,\"error\":\"success\"}\n",
                    "{\"request_id\":5,\"data\":1,\"error\":\"success\"}\n",
                    "{\"request_id\":6,\"data\":24.0,\"error\":\"success\"}\n",
                    "{\"request_id\":7,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":8,\"data\":false,\"error\":\"success\"}\n",
                    "{\"request_id\":9,\"data\":false,\"error\":\"success\"}\n"
                ),
                // Conn 5: one-shot clear show-text OSD
                "",
            ];
            for resp in responses {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut buf = [0u8; 1024];
                    if let Ok(n) = stream.read(&mut buf) {
                        let req = String::from_utf8_lossy(&buf[..n]).to_string();
                        if req.contains("show-text") {
                            cap_srv.lock().unwrap().push(req);
                        }
                    }
                    if !resp.is_empty() {
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
            }
        });

        let mut ctrl = MpvController::new();
        let old = Instant::now() - Duration::from_secs(6);
        ctrl.sock_path = Some(sock.clone());
        ctrl.child = Some(Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap());
        ctrl.started_at = Some(old - Duration::from_secs(4));
        ctrl.last_clock_advance_at = Some(old);
        ctrl.first_clock_seen = true;
        ctrl.clock_has_advanced = true;
        ctrl.last_clock_pos = 4.0;
        ctrl.snapshot.running = true;
        ctrl.snapshot.vid_enabled = true;

        // Poll 1: enters BufferingOrStalled -> sends show-text once
        ctrl.poll_clock();
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::BufferingOrStalled);
        // Poll 2: remains stalled -> no duplicate show-text
        ctrl.poll_clock();
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::BufferingOrStalled);
        // Poll 3: clock advances -> recovers to Playing and clears OSD
        ctrl.poll_clock();
        assert_eq!(ctrl.snapshot.diag_state, PlaybackDiagState::Playing);

        ctrl.stop();
        let _ = srv.join();
        let _ = std::fs::remove_file(&sock);

        let osd_cmds = captured.lock().unwrap().clone();
        assert_eq!(osd_cmds.len(), 2, "expected 1 stall show-text + 1 recovery clear, got: {osd_cmds:?}");
        assert!(osd_cmds[0].contains("Press B to cancel"));
        assert!(osd_cmds[1].contains("\"show-text\",\"\",0"));
    }

    #[test]
    fn active_process_shutdown_reports_eof_and_error_via_poll_status() {
        // 1. Clean exit -> EOF
        let mut ctrl = MpvController::new();
        ctrl.title = "Short Clip".into();
        ctrl.started_at = Some(Instant::now() - Duration::from_secs(5));
        ctrl.clock_has_advanced = true;
        ctrl.snapshot.running = true;
        ctrl.snapshot.eof_reached = true;
        ctrl.child = Some(Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap());
        let mut upd = MpvPollUpdate::default();
        for _ in 0..25 {
            upd = ctrl.poll_status(Duration::from_secs(1));
            if upd.exit.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(upd.changed);
        let rep = upd.exit.expect("expected EOF exit report");
        assert_eq!(rep.kind, PlaybackExitKind::Eof);
        assert!(!ctrl.snapshot.running);

        // 2. Non-zero exit -> EarlyExit with safe fixed message
        let mut ctrl2 = MpvController::new();
        ctrl2.title = "Broken Stream".into();
        ctrl2.started_at = Some(Instant::now());
        ctrl2.snapshot.running = true;
        ctrl2.stderr_tail = Arc::new(Mutex::new(
            "Failed to open https://rr1.googlevideo.com/videoplayback?sig=TOPSECRET HTTP 403\n"
                .into(),
        ));
        ctrl2.child = Some(Command::new("sh").args(["-c", "exit 2"]).spawn().unwrap());
        let mut upd2 = MpvPollUpdate::default();
        for _ in 0..25 {
            upd2 = ctrl2.poll_status(Duration::from_secs(1));
            if upd2.exit.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(upd2.changed);
        let rep2 = upd2.exit.expect("expected EarlyExit report");
        assert_eq!(rep2.kind, PlaybackExitKind::EarlyExit);
        assert!(!rep2.message.contains("TOPSECRET"));
        assert!(!rep2.message.contains("googlevideo.com"));
        assert!(rep2.message.contains("403"));
    }

    #[test]
    fn clamped_seek_target_bounds_start_eof_and_unknown_duration() {
        assert!((safe_max_seek_pos(120.0) - 119.0).abs() < 0.001);
        assert!((safe_max_seek_pos(5.0) - 4.5).abs() < 0.001);
        assert!((safe_max_seek_pos(1.0) - 0.75).abs() < 0.001);
        assert_eq!(safe_max_seek_pos(0.4), 0.0);

        // Known duration clamps both below 0 and before EOF
        assert_eq!(compute_clamped_seek_target(5.0, 120.0, -60.0, true), Some(0.0));
        assert_eq!(compute_clamped_seek_target(50.0, 120.0, 1.0, true), Some(51.0));
        assert_eq!(compute_clamped_seek_target(50.0, 120.0, -10.0, true), Some(40.0));
        assert_eq!(compute_clamped_seek_target(100.0, 120.0, 60.0, true), Some(119.0));
        assert_eq!(compute_clamped_seek_target(119.5, 120.0, 1.0, true), Some(119.0));

        // Unknown duration: forward uses relative+exact (None), backward with known clock clamps >= 0
        assert_eq!(compute_clamped_seek_target(20.0, 0.0, 10.0, true), None);
        assert_eq!(compute_clamped_seek_target(20.0, 0.0, -60.0, true), Some(0.0));
        assert_eq!(compute_clamped_seek_target(0.0, 0.0, -10.0, false), None);

        assert_eq!(format_playback_time(65.0), "01:05");
        assert_eq!(format_playback_time(3665.0), "1:01:05");
    }

    #[test]
    fn seek_uses_exact_mode_clamps_eof_emits_osd_and_cycles_full_speed_list() {
        let sock = std::env::temp_dir().join(format!(
            "gnosis_mpv_exact_seek_{}_{}.sock",
            std::process::id(),
            MPV_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let cap_srv = Arc::clone(&captured);
        let cur_pos = Arc::new(Mutex::new(50.0f64));
        let pos_srv = Arc::clone(&cur_pos);
        let cur_speed = Arc::new(Mutex::new(1.0f64));
        let spd_srv = Arc::clone(&cur_speed);

        let srv = std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
                let Ok(mut writer) = conn.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(conn);
                let mut line = String::new();
                let mut stop_srv = false;
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim().to_string();
                            if trimmed == "__stop__" {
                                stop_srv = true;
                                break;
                            }
                            if trimmed.contains("\"quit\"") {
                                stop_srv = true;
                            }
                            cap_srv.lock().unwrap().push(trimmed.clone());
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed) {
                                if let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) {
                                    let p = *pos_srv.lock().unwrap();
                                    let s = *spd_srv.lock().unwrap();
                                    let reply = match rid {
                                        1 => format!("{{\"data\":{p},\"request_id\":1,\"error\":\"success\"}}\n"),
                                        2 => "{\"data\":120.0,\"request_id\":2,\"error\":\"success\"}\n".into(),
                                        3 => "{\"data\":true,\"request_id\":3,\"error\":\"success\"}\n".into(),
                                        4 => format!("{{\"data\":{s},\"request_id\":4,\"error\":\"success\"}}\n"),
                                        5 => "{\"data\":1,\"request_id\":5,\"error\":\"success\"}\n".into(),
                                        6 => "{\"data\":0.0,\"request_id\":6,\"error\":\"success\"}\n".into(),
                                        7 => "{\"data\":false,\"request_id\":7,\"error\":\"success\"}\n".into(),
                                        8 => "{\"data\":false,\"request_id\":8,\"error\":\"success\"}\n".into(),
                                        _ => "{\"data\":false,\"request_id\":9,\"error\":\"success\"}\n".into(),
                                    };
                                    let _ = writer.write_all(reply.as_bytes());
                                    let _ = writer.flush();
                                    if rid >= 9 {
                                        break;
                                    }
                                    continue;
                                }
                                if let Some(cmd) = v.get("command").and_then(|c| c.as_array()) {
                                    if cmd.first().and_then(|x| x.as_str()) == Some("seek") {
                                        if let Some(val) = cmd.get(1).and_then(|x| x.as_f64()) {
                                            let mode = cmd.get(2).and_then(|x| x.as_str()).unwrap_or("");
                                            let mut p = pos_srv.lock().unwrap();
                                            if mode.starts_with("absolute") {
                                                *p = val;
                                            } else {
                                                *p = (*p + val).max(0.0);
                                            }
                                        }
                                    } else if cmd.first().and_then(|x| x.as_str()) == Some("set_property")
                                        && cmd.get(1).and_then(|x| x.as_str()) == Some("speed")
                                    {
                                        if let Some(val) = cmd.get(2).and_then(|x| x.as_f64()) {
                                            *spd_srv.lock().unwrap() = val;
                                        }
                                    } else if cmd.first().and_then(|x| x.as_str()) == Some("show-text") {
                                        break;
                                    }
                                }
                            }
                            let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                            let _ = writer.flush();
                            break;
                        }
                    }
                }
                if stop_srv {
                    break;
                }
            }
        });

        let mut ctrl = MpvController::new();
        ctrl.sock_path = Some(sock.clone());
        ctrl.child = Some(Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap());
        ctrl.snapshot.running = true;
        ctrl.snapshot.paused = true;
        ctrl.snapshot.vid_enabled = true;
        ctrl.snapshot.time_pos_secs = 50.0;
        ctrl.snapshot.duration_secs = 120.0;
        ctrl.snapshot.speed = 1.0;

        // 1. Paused +1s uses absolute+exact and emits OSD with time & speed
        let p1 = ctrl.seek_relative(1.0).unwrap();
        assert!((p1 - 51.0).abs() < 0.01);

        // 2. +60s then +60s clamps before EOF (119.0 < 120.0)
        let p2 = ctrl.seek_relative(60.0).unwrap();
        assert!((p2 - 111.0).abs() < 0.01);
        let p3 = ctrl.seek_relative(60.0).unwrap();
        assert!((p3 - 119.0).abs() < 0.01);

        // 3. Full speed list cycling via cycle_playback_speed includes 1.25x and wraps 3.0x -> 0.5x
        let expected_cycle = [1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 0.5, 0.75, 1.0];
        for exp in expected_cycle {
            let sp = ctrl.cycle_playback_speed().unwrap();
            assert!((sp - exp).abs() < 0.001, "expected {exp}, got {sp}");
        }

        // Synchronize with single-threaded mock server before asserting fire-and-forget OSD lines
        let _ = ctrl.poll_clock();
        // Verify exact seeking, EOF clamp target, and fullscreen OSD time/speed feedback
        {
            let cmds = captured.lock().unwrap();
            assert!(
                cmds.iter().any(|c| c.contains("\"absolute+exact\"") && c.contains("51.00")),
                "expected absolute+exact 51.00 seek, got: {cmds:?}"
            );
            assert!(
                cmds.iter().any(|c| c.contains("\"absolute+exact\"") && c.contains("119.00")),
                "expected EOF-clamped 119.00 seek, got: {cmds:?}"
            );
            assert!(
                cmds.iter().any(|c| c.contains("\"show-text\"") && c.contains("00:51 / 02:00") && c.contains("1.00x")),
                "expected fullscreen seek OSD with time and speed, got: {cmds:?}"
            );
            assert!(
                cmds.iter().any(|c| c.contains("\"show-text\"") && c.contains("Speed 1.25x")),
                "expected fullscreen speed OSD for 1.25x, got: {cmds:?}"
            );
        }

        // 4. Audio-only suppresses fullscreen OSD show-text
        captured.lock().unwrap().clear();
        ctrl.audio_only = true;
        ctrl.snapshot.vid_enabled = false;
        let _ = ctrl.seek_relative(-10.0).unwrap();
        assert!(
            !captured.lock().unwrap().iter().any(|c| c.contains("show-text")),
            "audio-only must not send fullscreen show-text OSD"
        );

        // 5. Unknown duration uses relative+exact for forward seek
        ctrl.snapshot.duration_secs = 0.0;
        let _ = ctrl.seek_relative(1.0).unwrap();

        if let Ok(mut s) = UnixStream::connect(&sock) {
            let _ = s.write_all(b"__stop__\n");
        }
        let _ = srv.join();
        ctrl.stop();
        let _ = std::fs::remove_file(&sock);

        let cmds = captured.lock().unwrap().clone();
        assert!(cmds.iter().any(|c| c.contains("\"relative+exact\"")), "cmds={cmds:?}");
    }

    #[test]
    fn negative_mpv_time_pos_after_seek_to_zero_is_clamped_nonnegative() {
        assert_eq!(clamp_nonnegative_secs(-0.21), 0.0);
        assert_eq!(clamp_nonnegative_secs(-0.0), 0.0);
        assert_eq!(clamp_nonnegative_secs(f64::NAN), 0.0);
        assert_eq!(clamp_nonnegative_secs(f64::NEG_INFINITY), 0.0);
        assert_eq!(clamp_nonnegative_secs(12.5), 12.5);

        let sock = std::env::temp_dir().join(format!(
            "gnosis_mpv_neg_pos_{}_{}.sock",
            std::process::id(),
            MPV_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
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
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed == "__stop__" || trimmed.contains("\"quit\"") {
                                stop_srv = true;
                                break;
                            }
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                                if let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) {
                                    let reply = match rid {
                                        1 => "{\"data\":-0.21,\"request_id\":1,\"error\":\"success\"}\n",
                                        2 => "{\"data\":120.0,\"request_id\":2,\"error\":\"success\"}\n",
                                        3 => "{\"data\":true,\"request_id\":3,\"error\":\"success\"}\n",
                                        4 => "{\"data\":1.0,\"request_id\":4,\"error\":\"success\"}\n",
                                        5 => "{\"data\":1,\"request_id\":5,\"error\":\"success\"}\n",
                                        6 => "{\"data\":0.0,\"request_id\":6,\"error\":\"success\"}\n",
                                        7 => "{\"data\":false,\"request_id\":7,\"error\":\"success\"}\n",
                                        8 => "{\"data\":false,\"request_id\":8,\"error\":\"success\"}\n",
                                        _ => "{\"data\":false,\"request_id\":9,\"error\":\"success\"}\n",
                                    };
                                    let _ = writer.write_all(reply.as_bytes());
                                    let _ = writer.flush();
                                    if rid >= 9 {
                                        break;
                                    }
                                    continue;
                                }
                                if v.get("command")
                                    .and_then(|c| c.as_array())
                                    .and_then(|a| a.first())
                                    .and_then(|x| x.as_str())
                                    == Some("show-text")
                                {
                                    break;
                                }
                            }
                            let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                            let _ = writer.flush();
                            break;
                        }
                    }
                }
                if stop_srv {
                    break;
                }
            }
        });

        let mut ctrl = MpvController::new();
        ctrl.sock_path = Some(sock.clone());
        ctrl.child = Some(Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap());
        ctrl.snapshot.running = true;
        ctrl.snapshot.paused = true;
        ctrl.snapshot.vid_enabled = true;
        ctrl.snapshot.time_pos_secs = 5.0;
        ctrl.snapshot.duration_secs = 120.0;
        ctrl.snapshot.speed = 1.0;

        let pos = ctrl.seek_relative(-10.0).unwrap();
        assert_eq!(pos, 0.0, "seek to 0 while paused must clamp negative mpv time-pos");
        assert_eq!(ctrl.snapshot.time_pos_secs, 0.0);
        assert!(ctrl.format_osd_status(None).contains("00:00 / 02:00"));

        let snap = ctrl.poll_clock();
        assert_eq!(snap.time_pos_secs, 0.0);
        assert_eq!(ctrl.snapshot.time_pos_secs, 0.0);

        if let Ok(mut s) = UnixStream::connect(&sock) {
            let _ = s.write_all(b"__stop__\n");
        }
        let _ = srv.join();
        ctrl.stop();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn video_output_args_require_real_output_and_preserve_overrides() {
        let mut probes = 0u32;
        assert_eq!(
            video_output_args(false, None, true, false, || {
                probes += 1;
                true
            }),
            vec![
                "--vo=drm",
                "--hwdec=auto-safe",
                "--sws-allow-zimg=no",
                "--sws-scaler=fast-bilinear",
                "--sws-fast=yes",
            ]
        );
        assert_eq!(probes, 1);
        // Unsupported fast-scale flags fall back to DRM without optional flags
        assert_eq!(
            video_output_args(false, None, true, false, || false),
            vec!["--vo=drm", "--hwdec=auto-safe"]
        );
        assert_eq!(
            video_output_args(false, Some("  "), true, false, || false),
            vec!["--vo=drm", "--hwdec=auto-safe"]
        );

        fn no_probe() -> bool {
            panic!("probe must only run on default console DRM video")
        }
        // Desktop, non-Linux, explicit overrides, and audio-only preserve defaults and never probe
        assert_eq!(video_output_args(false, None, true, true, no_probe), vec!["--hwdec=auto-safe"]);
        assert_eq!(video_output_args(false, None, false, false, no_probe), vec!["--hwdec=auto-safe"]);
        assert_eq!(video_output_args(false, None, false, true, no_probe), vec!["--hwdec=auto-safe"]);
        assert_eq!(video_output_args(false, Some("null"), true, false, no_probe), vec!["--vo=null"]);
        assert_eq!(video_output_args(false, Some("drm"), true, true, no_probe), vec!["--vo=drm"]);
        assert_eq!(video_output_args(false, Some("drm"), true, false, no_probe), vec!["--vo=drm"]);
        assert_eq!(video_output_args(true, None, true, false, no_probe), vec!["--vid=no", "--vo=null"]);
        assert_eq!(video_output_args(true, Some("drm"), true, false, no_probe), vec!["--vid=no", "--vo=null"]);

        assert!(!has_graphical_session_in(None, None));
        assert!(!has_graphical_session_in(Some(""), Some("  ")));
        assert!(has_graphical_session_in(Some(":0"), None));
        assert!(has_graphical_session_in(None, Some("wayland-0")));
    }

    #[test]
    fn video_output_init_failure_diagnostics_avoid_clean_eof_false_claims_and_leaks() {
        let drm_err = "Playing: https://rr1.googlevideo.com/videoplayback?expire=403999&sig=SECRET_VO_SIG\n\
            [vo/drm] Failed to open DRM device /dev/dri/card0: No such file or directory\n\
            Error opening/initializing the selected video_out (--vo) device.\n";

        // Definitive VO failures (non-zero, exit 0 short, exit 0 after audio EOF) never report clean EOF or leak
        let (k1, s1, m1) = classify_process_exit_for_mode(
            false, Some(2), drm_err, Duration::from_millis(120), false, false, 0.0, 0.0, 1.0, "Lecture", true,
        );
        assert_eq!((k1, s1), (PlaybackExitKind::EarlyExit, PlaybackDiagState::EarlyExit));
        assert!(m1.contains("video output unavailable") && m1.contains("audio-only"));
        assert!(!m1.contains("SECRET_VO_SIG") && !m1.contains("https://") && !m1.contains("/dev/dri"));

        let (k2, s2, m2) = classify_process_exit_for_mode(
            true, Some(0), drm_err, Duration::from_millis(200), false, true, 0.0, 2.0, 1.0, "Short", true,
        );
        assert_eq!((k2, s2), (PlaybackExitKind::EarlyExit, PlaybackDiagState::EarlyExit));
        assert!(m2.contains("video output unavailable") && m2.contains("audio-only"));

        let (k3, s3, m3) = classify_process_exit_for_mode(
            true, Some(0), drm_err, Duration::from_secs(10), true, true, 10.0, 10.0, 1.0, "AudioFallback", true,
        );
        assert_eq!((k3, s3), (PlaybackExitKind::Error, PlaybackDiagState::Error));
        assert!(m3.contains("video output unavailable") && m3.contains("audio-only"));

        // Unknown early failures: safe hint for video, no false VO claim, no audio-only hint when already audio-only
        let (k4, _, m4) = classify_process_exit_for_mode(
            false, Some(2), "Exiting... (Errors when loading file)\n", Duration::from_millis(120), false, false, 0.0, 0.0, 1.0, "Lecture", true,
        );
        assert_eq!(k4, PlaybackExitKind::EarlyExit);
        assert!(!m4.contains("video output unavailable") && m4.contains("code 2") && m4.contains("audio-only"));

        let (k5, _, m5) = classify_process_exit_for_mode(
            true, Some(0), "", Duration::from_millis(150), false, false, 0.0, 0.0, 1.0, "Lecture", true,
        );
        assert_eq!(k5, PlaybackExitKind::EarlyExit);
        assert!(!m5.contains("video output unavailable") && m5.contains("audio-only"));

        let (k6, _, m6) = classify_process_exit_for_mode(
            false, Some(2), "", Duration::from_millis(120), false, false, 0.0, 0.0, 1.0, "Podcast", false,
        );
        assert_eq!(k6, PlaybackExitKind::EarlyExit);
        assert!(!m6.contains("audio-only"));

        // Benign VT lines and generic [vo/...] warnings must not turn completed playback into a fatal VO error
        let vt_warn = "[vo/drm/vt-switcher] Can't open TTY for VT control: No such file or directory\n\
            [vo/drm] Failed to set up VT switcher. Terminal switching will be unavailable.\n";
        assert_eq!(classify_mpv_stderr_reason(vt_warn), None);
        let (k7, s7, _) = classify_process_exit_for_mode(
            true, Some(0), vt_warn, Duration::from_secs(60), true, true, 59.5, 60.0, 1.0, "Lecture", true,
        );
        assert_eq!((k7, s7), (PlaybackExitKind::Eof, PlaybackDiagState::Eof));

        let generic_vo_warn = "[vo/drm] Failed to set property 'Colorspace': Permission denied\n\
            [vo/gpu] Warning: shader cache not found\n";
        assert_ne!(classify_mpv_stderr_reason(generic_vo_warn), Some(REASON_VIDEO_OUTPUT_UNAVAILABLE));
        let (k8, s8, _) = classify_process_exit_for_mode(
            true, Some(0), generic_vo_warn, Duration::from_secs(60), true, true, 59.5, 60.0, 1.0, "Lecture", true,
        );
        assert_eq!((k8, s8), (PlaybackExitKind::Eof, PlaybackDiagState::Eof));
        let (k9, s9, _) = classify_process_exit_for_mode(
            true, Some(0), generic_vo_warn, Duration::from_secs(60), true, false, 59.0, 60.0, 1.0, "Lecture", true,
        );
        assert_eq!((k9, s9), (PlaybackExitKind::Eof, PlaybackDiagState::Eof));
    }

    #[test]
    fn poll_status_reports_vo_init_failure_without_misleading_eof() {
        let mut ctrl = MpvController::new();
        ctrl.title = "DRM Video".into();
        ctrl.started_at = Some(Instant::now());
        ctrl.snapshot.running = true;
        ctrl.snapshot.eof_reached = true;
        ctrl.stderr_tail = Arc::new(Mutex::new(
            "Playing: https://cdn.example/video?token=TOPSECRET_URL\n\
             Error opening/initializing the selected video_out (--vo) device.\n"
                .into(),
        ));
        ctrl.child = Some(Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap());
        let mut upd = MpvPollUpdate::default();
        for _ in 0..25 {
            upd = ctrl.poll_status(Duration::from_secs(1));
            if upd.exit.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(upd.changed);
        let rep = upd.exit.expect("expected EarlyExit report");
        assert_eq!(rep.kind, PlaybackExitKind::EarlyExit);
        assert!(rep.message.contains("video output unavailable"));
        assert!(rep.message.contains("audio-only"));
        assert!(!rep.message.contains("TOPSECRET_URL") && !rep.message.contains("https://"));
    }

    #[cfg(unix)]
    #[test]
    fn redirect_stdout_to_stderr_merges_both_streams_into_piped_stderr() {
        use std::os::unix::process::CommandExt;

        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf 'Error opening/initializing the selected video_out (--vo) device.\\n'; \
             printf 'stderr-marker\\n' >&2",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        unsafe {
            cmd.pre_exec(|| redirect_stdout_to_stderr());
        }
        let mut child = cmd.spawn().unwrap();
        let mut combined = String::new();
        child.stderr.take().unwrap().read_to_string(&mut combined).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(combined.contains("selected video_out"), "stdout missing: {combined}");
        assert!(combined.contains("stderr-marker"), "stderr missing: {combined}");
        assert_eq!(
            classify_mpv_stderr_reason(&combined),
            Some(REASON_VIDEO_OUTPUT_UNAVAILABLE)
        );
    }

    #[test]
    fn playback_cache_and_demuxer_args_bound_http_and_keep_local_defaults() {
        fn cmd_args(cmd: &Command) -> Vec<&str> {
            cmd.get_args().map(|a| a.to_str().unwrap()).collect()
        }
        fn cmd_envs(cmd: &Command) -> Vec<(&str, Option<&str>)> {
            cmd.get_envs()
                .map(|(k, v)| (k.to_str().unwrap(), v.and_then(|s| s.to_str())))
                .collect()
        }
        fn no_env(_: &str) -> Option<std::ffi::OsString> {
            None
        }
        fn no_probe() -> bool {
            panic!("probe must not run for audio-only or desktop")
        }

        // Local file: 16MiB/4MiB, no network flags, no glibc allocator env defaults
        let mut local_cmd = Command::new("mpv");
        apply_stream_command_defaults(&mut local_cmd, is_http_stream("/data/lecture.mp4", Some("/data/a.m4a")), true, no_env);
        assert_eq!(cmd_args(&local_cmd), vec!["--cache=yes", "--demuxer-max-bytes=16MiB", "--demuxer-max-back-bytes=4MiB"]);
        assert!(cmd_envs(&local_cmd).is_empty());

        // HTTP(S) audio-only & split/mixed sources on linux-gnu: bounded args + allocator env defaults
        let mut net_audio = Command::new("mpv");
        apply_stream_command_defaults(&mut net_audio, is_http_stream("HTTPS://cdn.example/a.m4a?sig=1", None), true, no_env);
        net_audio.args(video_output_args(true, None, true, false, no_probe));
        assert_eq!(
            cmd_args(&net_audio),
            vec!["--cache=yes", "--cache-secs=25", "--demuxer-max-bytes=6MiB", "--demuxer-max-back-bytes=2MiB", "--network-timeout=12", "--vid=no", "--vo=null"]
        );
        assert_eq!(cmd_envs(&net_audio), vec![("MALLOC_ARENA_MAX", Some("2")), ("MALLOC_TRIM_THRESHOLD_", Some("262144"))]);

        // Mixed source (local video + HTTP(S) audio, HTTP + local) and case-insensitive scheme
        for (src, extra) in [
            ("HtTp://cdn.example/v.mp4", Some("https://cdn.example/a.m4a")),
            ("/data/local.mp4", Some("https://cdn.example/a.m4a")),
            ("http://cdn.example/v.mp4", Some("/data/local.m4a")),
        ] {
            let mut cmd = Command::new("mpv");
            apply_stream_command_defaults(&mut cmd, is_http_stream(src, extra), true, no_env);
            assert_eq!(cmd_args(&cmd), &NETWORK_CACHE_ARGS);
            assert_eq!(cmd_envs(&cmd), vec![("MALLOC_ARENA_MAX", Some("2")), ("MALLOC_TRIM_THRESHOLD_", Some("262144"))]);
        }

        // Non-linux-gnu keeps network args without glibc env defaults
        let mut non_gnu = Command::new("mpv");
        apply_stream_command_defaults(&mut non_gnu, true, false, no_env);
        assert_eq!(cmd_args(&non_gnu), &NETWORK_CACHE_ARGS);
        assert!(cmd_envs(&non_gnu).is_empty());

        // Respect inherited MALLOC_* values and non-empty GLIBC_TUNABLES
        let mut keep_arena = Command::new("mpv");
        apply_stream_command_defaults(&mut keep_arena, true, true, |k| (k == "MALLOC_ARENA_MAX").then(|| "4".into()));
        assert_eq!(cmd_envs(&keep_arena), vec![("MALLOC_TRIM_THRESHOLD_", Some("262144"))]);

        let mut keep_trim = Command::new("mpv");
        apply_stream_command_defaults(&mut keep_trim, true, true, |k| (k == "MALLOC_TRIM_THRESHOLD_").then(|| "131072".into()));
        assert_eq!(cmd_envs(&keep_trim), vec![("MALLOC_ARENA_MAX", Some("2"))]);

        let mut tunables = Command::new("mpv");
        apply_stream_command_defaults(&mut tunables, true, true, |k| (k == "GLIBC_TUNABLES").then(|| "glibc.malloc.arena_max=4".into()));
        assert!(cmd_envs(&tunables).is_empty());

        let mut empty_tunables = Command::new("mpv");
        apply_stream_command_defaults(&mut empty_tunables, true, true, |k| (k == "GLIBC_TUNABLES").then(|| "".into()));
        assert_eq!(cmd_envs(&empty_tunables), vec![("MALLOC_ARENA_MAX", Some("2")), ("MALLOC_TRIM_THRESHOLD_", Some("262144"))]);

        // Misleading local names and non-HTTP(S) schemes stay local
        for local in [
            "/data/https://fake.mp4",
            "lectures/http://clip.mp4",
            "http_lecture.mp4",
            "https-notes.m4a",
            "http:/missing-slash.mp4",
            "file:///tmp/https://a.mp4",
            "ftp://example.com/v.mp4",
            " https://leading-space.mp4",
            "日本語https://a.mp4",
        ] {
            assert!(!is_http_stream(local, None), "misclassified: {local}");
            assert!(!is_http_stream("/data/ok.mp4", Some(local)), "misclassified extra: {local}");
        }
    }
}
