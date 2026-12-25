#![allow(dead_code)]
//! Real supervised `mpv` playback service over a private Unix domain socket (§§12, 14, 15).
//! Drives UI strictly from `mpv`'s actual player clock, playback state, and exit/error status.
//! Guarantees process-group termination, socket cleanup, and `spk-ctl` idle power-gating on stop.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::sys_tools::{set_audio_idle, set_audio_output, AudioOutput};
use crate::transcript::step_speed;

static MPV_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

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
    pub title: String,
    pub source: String,
    pub audio_only: bool,
    pub keep_screen_on: bool,
    pub snapshot: MpvClockSnapshot,
    started_at: Option<Instant>,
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
            title: String::new(),
            source: String::new(),
            audio_only: false,
            keep_screen_on: false, // Default OFF per §12
            snapshot: MpvClockSnapshot::default(),
            started_at: None,
        }
    }

    pub fn is_available() -> bool {
        Command::new("mpv")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    pub fn is_active(&mut self) -> bool {
        if let Some(ch) = self.child.as_mut() {
            match ch.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    self.cleanup_socket();
                    set_audio_idle();
                    self.snapshot.running = false;
                    if !status.success() && self.snapshot.last_error.is_none() {
                        self.snapshot.last_error = Some(format!("mpv exited with {status}"));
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
    /// `vo_driver` is e.g. `"drm"` on R36 hardware or `"null"` in headless tests.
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
            .arg("--idle=no")
            .arg("--no-terminal")
            .arg("--audio-pitch-correction=yes")
            .arg("--cache=yes")
            .arg("--demuxer-max-bytes=16MiB")
            .arg("--demuxer-max-back-bytes=4MiB")
            .arg(format!("--speed={speed:.2}"))
            .arg(format!("--input-ipc-server={}", sock.display()));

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
            cmd.arg(format!("--audio-file={aurl}"));
        }
        cmd.arg("--").arg(source);

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Put mpv in its own process group so stop()/disable() reaps the entire tree (§15)
            unsafe {
                cmd.pre_exec(|| {
                    libc_setsid();
                    Ok(())
                });
            }
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch mpv (is mpv installed?): {e}"))?;

        self.child = Some(child);
        self.sock_path = Some(sock.clone());
        self.title = title.to_string();
        self.source = source.to_string();
        self.audio_only = audio_only;
        self.started_at = Some(Instant::now());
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

        // Wait briefly for the private IPC socket to appear (up to 1.5s)
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if sock.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
                }
                let _ = self.poll_clock();
                return Ok(());
            }
            if !self.is_active() {
                return Err(self
                    .snapshot
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "mpv terminated immediately on startup".into()));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    }

    fn send_ipc(&self, json_line: &str) -> Result<serde_json::Value, String> {
        let Some(sock) = &self.sock_path else {
            return Err("No active mpv IPC socket".into());
        };
        let mut stream = UnixStream::connect(sock)
            .map_err(|e| format!("connect mpv IPC: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        stream
            .write_all(format!("{json_line}\n").as_bytes())
            .map_err(|e| format!("write mpv IPC: {e}"))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        for _ in 0..8 {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("read mpv IPC: {e}"))?;
            if n == 0 {
                break;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                // Skip async event lines; wait for our command response with "error"
                if v.get("error").is_some() {
                    return Ok(v);
                }
            }
        }
        Err("No IPC reply from mpv".into())
    }

    fn get_f64(&self, prop: &str) -> Option<f64> {
        let v = self
            .send_ipc(&format!("{{\"command\":[\"get_property\",\"{prop}\"]}}"))
            .ok()?;
        v.get("data").and_then(|d| d.as_f64())
    }

    fn get_bool(&self, prop: &str) -> Option<bool> {
        let v = self
            .send_ipc(&format!("{{\"command\":[\"get_property\",\"{prop}\"]}}"))
            .ok()?;
        v.get("data").and_then(|d| d.as_bool())
    }

    /// Queries real `mpv` clock & playback properties over IPC (§14, §15).
    pub fn poll_clock(&mut self) -> MpvClockSnapshot {
        if !self.is_active() {
            return self.snapshot.clone();
        }
        if let Some(pos) = self.get_f64("time-pos") {
            self.snapshot.time_pos_secs = pos;
        }
        if let Some(dur) = self.get_f64("duration") {
            self.snapshot.duration_secs = dur;
        }
        if let Some(paused) = self.get_bool("pause") {
            self.snapshot.paused = paused;
        }
        if let Some(spd) = self.get_f64("speed") {
            self.snapshot.speed = spd;
        }
        if let Ok(v) = self.send_ipc("{\"command\":[\"get_property\",\"vid\"]}") {
            if let Some(d) = v.get("data") {
                self.snapshot.vid_enabled = d.as_bool().unwrap_or(true) && d.as_str() != Some("no");
            }
        }
        if let Some(fps) = self.get_f64("estimated-vf-fps") {
            self.snapshot.decoded_fps = fps;
        } else if !self.snapshot.vid_enabled {
            self.snapshot.decoded_fps = 0.0;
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
    /// frames decode or present while audio continues seamlessly on the master clock.
    pub fn enter_audio_only_mode(&mut self) -> Result<(), String> {
        if !self.is_active() {
            return Ok(());
        }
        self.send_ipc("{\"command\":[\"set_property\",\"vid\",\"no\"]}")?;
        self.snapshot.vid_enabled = false;
        self.snapshot.decoded_fps = 0.0;
        Ok(())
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
unsafe fn kill_pgid(pgid: i32, sig: i32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let _ = kill(pgid, sig);
}
