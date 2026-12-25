#![allow(dead_code)]
//! Real supervised `mpv` playback service over a private Unix domain socket (§§12, 14, 15).
//! Drives UI strictly from `mpv`'s actual player clock, playback state, and exit/error status.
//! Guarantees process-group termination, socket cleanup, stderr draining, stereo ALSA downmix,
//! and `spk-ctl` idle power-gating on stop.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::sys_tools::{set_audio_idle, set_audio_output, AudioOutput};
use crate::transcript::step_speed;

static MPV_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static MPV_AVAILABLE_CACHE: OnceLock<bool> = OnceLock::new();

#[derive(Debug, Clone, Default)]
pub struct MpvClockSnapshot {
    pub running: bool,
    pub paused: bool,
    pub time_pos_secs: f64,
    pub duration_secs: f64,
    pub speed: f64,
    pub vid_enabled: bool,
    pub decoded_fps: f64,
    pub last_error: Option<String>,
}

pub struct MpvController {
    child: Option<Child>,
    sock_path: Option<PathBuf>,
    stderr_tail: Arc<Mutex<String>>,
    pub title: String,
    pub source: String,
    pub audio_only: bool,
    pub keep_screen_on: bool,
    pub snapshot: MpvClockSnapshot,
    started_at: Option<Instant>,
    last_poll_at: Option<Instant>,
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
            title: String::new(),
            source: String::new(),
            audio_only: false,
            keep_screen_on: false, // Default OFF per §12
            snapshot: MpvClockSnapshot::default(),
            started_at: None,
            last_poll_at: None,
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

    pub fn last_stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn is_active(&mut self) -> bool {
        if let Some(ch) = self.child.as_mut() {
            match ch.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    self.cleanup_socket();
                    set_audio_idle();
                    self.snapshot.running = false;
                    self.snapshot.vid_enabled = false;
                    self.snapshot.decoded_fps = 0.0;
                    if !status.success() && self.snapshot.last_error.is_none() {
                        let tail = self.last_stderr_tail();
                        let snippet = tail
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .map(|l| format!("mpv exited ({status}): {}", l.trim()))
                            .unwrap_or_else(|| format!("mpv exited with {status}"));
                        self.snapshot.last_error = Some(snippet);
                    }
                    false
                }
                Ok(None) => true,
                Err(e) => {
                    self.snapshot.last_error = Some(format!("mpv wait error: {e}"));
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
            .arg("--no-terminal")
            .arg("--aid=auto")
            .arg("--mute=no")
            // Force 2ch stereo downmix so 5.1 YouTube tracks (e.g. itag 258/328) never fail on
            // 2-channel embedded ALSA codecs like rockchip-rk817.
            .arg("--audio-channels=stereo")
            .arg("--audio-pitch-correction=yes")
            .arg("--cache=yes")
            .arg("--demuxer-max-bytes=16MiB")
            .arg("--demuxer-max-back-bytes=4MiB")
            .arg(format!("--speed={speed:.2}"))
            .arg(format!("--input-ipc-server={}", sock.display()));

        if let Some(ua) = user_agent {
            let trimmed = ua.trim();
            if !trimmed.is_empty() && !trimmed.contains('\n') && !trimmed.contains('\r') {
                cmd.arg(format!("--user-agent={trimmed}"));
            }
        }

        if start_secs > 0.5 {
            cmd.arg(format!("--start={start_secs:.2}"));
        }
        if audio_only {
            cmd.arg("--vid=no");
            cmd.arg("--vo=null");
        } else if let Some(vo) = vo_override {
            cmd.arg(format!("--vo={vo}"));
        } else {
            // Prefer DRM on RK3326 handheld; mpv falls back gracefully if unavailable
            cmd.arg("--vo=drm,null");
            cmd.arg("--hwdec=auto-safe");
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
            // and apply umask(0077) so the IPC socket is owner-only (0600) from creation.
            unsafe {
                cmd.pre_exec(|| {
                    libc_setsid();
                    libc_umask(0o077);
                    Ok(())
                });
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch mpv (is mpv installed?): {e}"))?;

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut err_pipe) = child.stderr.take() {
            let sink = Arc::clone(&stderr_buf);
            let _ = std::thread::Builder::new()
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
                });
        }

        self.child = Some(child);
        self.sock_path = Some(sock.clone());
        self.stderr_tail = stderr_buf;
        self.title = title.to_string();
        self.source = source.to_string();
        self.audio_only = audio_only;
        self.started_at = Some(Instant::now());
        self.last_poll_at = None;
        self.snapshot = MpvClockSnapshot {
            running: true,
            paused: false,
            time_pos_secs: start_secs.max(0.0),
            duration_secs: 0.0,
            speed: speed as f64,
            vid_enabled: !audio_only,
            decoded_fps: 0.0,
            last_error: None,
        };

        // Brief non-blocking wait (up to 250ms) so fast startups have an IPC socket ready without
        // stalling the UI thread on slow network streams.
        let deadline = Instant::now() + Duration::from_millis(250);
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
                return Err(self
                    .snapshot
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "mpv terminated immediately on startup".into()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn send_ipc(&self, json_line: &str) -> Result<serde_json::Value, String> {
        let Some(sock) = &self.sock_path else {
            return Err("No active mpv IPC socket".into());
        };
        let mut stream = UnixStream::connect(sock)
            .map_err(|e| format!("connect mpv IPC: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));
        stream
            .write_all(format!("{json_line}\n").as_bytes())
            .map_err(|e| format!("write mpv IPC: {e}"))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        for _ in 0..12 {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("read mpv IPC: {e}"))?;
            if n == 0 {
                break;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                if v.get("error").is_some() {
                    return Ok(v);
                }
            }
        }
        Err("No IPC reply from mpv".into())
    }

    /// Throttled clock poll for the main event loop: runs at most once per `min_interval`
    /// and never stalls button presses. Returns `true` if any visible playback state changed.
    pub fn poll_clock_throttled(&mut self, min_interval: Duration) -> bool {
        if !self.is_active() {
            return false;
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
        let snap = self.poll_clock();
        (snap.time_pos_secs as u64) != prev_sec
            || snap.paused != prev_paused
            || snap.vid_enabled != prev_vid
            || (snap.duration_secs as u64) != prev_dur
    }

    /// Queries real `mpv` clock & playback properties in a SINGLE batched IPC socket round-trip
    /// with a tight 80ms timeout so UI responsiveness stays crisp even during network buffering.
    pub fn poll_clock(&mut self) -> MpvClockSnapshot {
        self.last_poll_at = Some(Instant::now());
        if !self.is_active() {
            return self.snapshot.clone();
        }
        let Some(sock) = &self.sock_path else {
            return self.snapshot.clone();
        };
        let Ok(mut stream) = UnixStream::connect(sock) else {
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
            "{\"command\":[\"get_property\",\"estimated-vf-fps\"],\"request_id\":6}\n"
        );
        if stream.write_all(batch.as_bytes()).is_err() {
            return self.snapshot.clone();
        }

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut replies = 0u8;
        for _ in 0..24 {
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
                    match rid {
                        1 => {
                            if let Some(pos) = v.get("data").and_then(|d| d.as_f64()) {
                                self.snapshot.time_pos_secs = pos;
                            }
                        }
                        2 => {
                            if let Some(dur) = v.get("data").and_then(|d| d.as_f64()) {
                                self.snapshot.duration_secs = dur;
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
                        _ => {}
                    }
                    if replies >= 6 {
                        break;
                    }
                }
            }
        }
        self.snapshot.running = true;
        self.snapshot.clone()
    }

    pub fn toggle_pause(&mut self) -> Result<bool, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        let next = !self.snapshot.paused;
        self.send_ipc(&format!("{{\"command\":[\"set_property\",\"pause\",{next}]}}"))?;
        self.snapshot.paused = next;
        Ok(next)
    }

    pub fn seek_relative(&mut self, delta_secs: f64) -> Result<f64, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        self.send_ipc(&format!("{{\"command\":[\"seek\",{delta_secs:.2},\"relative\"]}}"))?;
        let snap = self.poll_clock();
        Ok(snap.time_pos_secs)
    }

    pub fn step_playback_speed(&mut self, delta: isize) -> Result<f64, String> {
        if !self.is_active() {
            return Err("No active playback".into());
        }
        let next = step_speed(self.snapshot.speed as f32, delta) as f64;
        self.send_ipc(&format!("{{\"command\":[\"set_property\",\"speed\",{next:.2}]}}"))?;
        self.snapshot.speed = next;
        Ok(next)
    }

    /// Screen-off / background audio continuity (§12, §15): disables video track so zero video
    /// frames decode or present and `vo_drm` releases DRM master while audio continues seamlessly.
    pub fn enter_audio_only_mode(&mut self) -> Result<(), String> {
        if !self.is_active() {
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
        if !self.is_active() || self.audio_only {
            return Ok(());
        }
        self.send_ipc("{\"command\":[\"set_property\",\"vid\",\"auto\"]}")?;
        self.snapshot.vid_enabled = true;
        Ok(())
    }

    /// Stops and reaps the ENTIRE supervised `mpv` process group, closes sockets, and power-gates `spk-ctl`.
    pub fn stop(&mut self) {
        if let Some(mut ch) = self.child.take() {
            let _ = self.send_ipc("{\"command\":[\"quit\"]}");
            let deadline = Instant::now() + Duration::from_millis(400);
            let mut exited = false;
            while Instant::now() < deadline {
                if let Ok(Some(_)) = ch.try_wait() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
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
        self.last_poll_at = None;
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
unsafe fn kill_pgid(pgid: i32, sig: i32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let _ = kill(pgid, sig);
}
