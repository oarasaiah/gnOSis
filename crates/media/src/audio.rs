//! Shared background/foreground audio engine with focus/ducking and ALSA CLI backend (R03, R05, R14).
//! Supports Anki `[sound:...]` clips interrupting/ducking background lectures, podcasts, or YouTube audio.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    pub path: PathBuf,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioChannelState {
    Stopped,
    Playing(AudioTrack),
    Paused(AudioTrack),
}

pub trait AudioBackend {
    fn play_foreground(&mut self, path: &Path) -> Result<(), String>;
    fn stop_foreground(&mut self);
    fn play_background(&mut self, path: &Path) -> Result<(), String>;
    fn pause_background(&mut self);
    fn resume_background(&mut self);
    fn stop_background(&mut self);
}

/// Manages foreground Anki clips and long-form background audio with automatic pause/resume focus.
pub struct AudioEngine<B: AudioBackend> {
    pub backend: B,
    pub foreground: AudioChannelState,
    pub background: AudioChannelState,
    paused_bg_for_fg: bool,
}

impl<B: AudioBackend> AudioEngine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            foreground: AudioChannelState::Stopped,
            background: AudioChannelState::Stopped,
            paused_bg_for_fg: false,
        }
    }

    pub fn play_background(&mut self, track: AudioTrack) -> Result<(), String> {
        self.backend.play_background(&track.path)?;
        self.background = AudioChannelState::Playing(track);
        self.paused_bg_for_fg = false;
        Ok(())
    }

    pub fn stop_background(&mut self) {
        self.backend.stop_background();
        self.background = AudioChannelState::Stopped;
        self.paused_bg_for_fg = false;
    }

    /// Plays an Anki card `[sound:...]` clip, pausing active background audio until the clip ends or is cancelled.
    pub fn play_foreground(&mut self, track: AudioTrack) -> Result<(), String> {
        self.backend.stop_foreground();
        if let AudioChannelState::Playing(bg) = self.background.clone() {
            self.backend.pause_background();
            self.background = AudioChannelState::Paused(bg);
            self.paused_bg_for_fg = true;
        }
        self.backend.play_foreground(&track.path)?;
        self.foreground = AudioChannelState::Playing(track);
        Ok(())
    }

    /// Cancels active foreground card audio (e.g., on card flip) and restores paused background audio.
    pub fn cancel_foreground(&mut self) {
        self.backend.stop_foreground();
        self.foreground = AudioChannelState::Stopped;
        if self.paused_bg_for_fg {
            if let AudioChannelState::Paused(bg) = self.background.clone() {
                self.backend.resume_background();
                self.background = AudioChannelState::Playing(bg);
            }
            self.paused_bg_for_fg = false;
        }
    }

    pub fn on_foreground_finished(&mut self) {
        self.cancel_foreground();
    }
}

/// Lightweight Linux ALSA/CLI audio backend (`aplay` for WAV; `mpg123`/`ffplay`/`paplay` for MP3/Opus/Ogg).
pub struct LinuxAlsaCliBackend {
    fg_child: Option<Child>,
    bg_child: Option<Child>,
}

impl LinuxAlsaCliBackend {
    pub fn new() -> Self {
        Self {
            fg_child: None,
            bg_child: None,
        }
    }

    fn spawn_player(path: &Path) -> Result<Child, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let candidates: &[(&str, &[&str])] = if ext == "wav" {
            &[("aplay", &["-q"]), ("paplay", &[]), ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"])]
        } else {
            &[
                ("mpg123", &["-q"]),
                ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
                ("paplay", &[]),
            ]
        };
        for (bin, args) in candidates {
            if let Ok(child) = Command::new(bin)
                .args(*args)
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                return Ok(child);
            }
        }
        Err(format!("no Linux audio player available for {}", path.display()))
    }

    fn kill_child(slot: &mut Option<Child>) {
        if let Some(mut c) = slot.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Default for LinuxAlsaCliBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LinuxAlsaCliBackend {
    fn drop(&mut self) {
        Self::kill_child(&mut self.fg_child);
        Self::kill_child(&mut self.bg_child);
    }
}

impl AudioBackend for LinuxAlsaCliBackend {
    fn play_foreground(&mut self, path: &Path) -> Result<(), String> {
        Self::kill_child(&mut self.fg_child);
        self.fg_child = Some(Self::spawn_player(path)?);
        Ok(())
    }

    fn stop_foreground(&mut self) {
        Self::kill_child(&mut self.fg_child);
    }

    fn play_background(&mut self, path: &Path) -> Result<(), String> {
        Self::kill_child(&mut self.bg_child);
        self.bg_child = Some(Self::spawn_player(path)?);
        Ok(())
    }

    fn pause_background(&mut self) {
        #[cfg(unix)]
        if let Some(c) = &self.bg_child {
            let _ = Command::new("kill").args(["-STOP", &c.id().to_string()]).status();
        }
    }

    fn resume_background(&mut self) {
        #[cfg(unix)]
        if let Some(c) = &self.bg_child {
            let _ = Command::new("kill").args(["-CONT", &c.id().to_string()]).status();
        }
    }

    fn stop_background(&mut self) {
        Self::kill_child(&mut self.bg_child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockAudio {
        fg_plays: usize,
        fg_stops: usize,
        bg_paused: usize,
        bg_resumed: usize,
    }

    impl AudioBackend for MockAudio {
        fn play_foreground(&mut self, _path: &Path) -> Result<(), String> {
            self.fg_plays += 1;
            Ok(())
        }
        fn stop_foreground(&mut self) {
            self.fg_stops += 1;
        }
        fn play_background(&mut self, _path: &Path) -> Result<(), String> {
            Ok(())
        }
        fn pause_background(&mut self) {
            self.bg_paused += 1;
        }
        fn resume_background(&mut self) {
            self.bg_resumed += 1;
        }
        fn stop_background(&mut self) {}
    }

    #[test]
    fn foreground_anki_clip_pauses_and_resumes_background_lecture() {
        let mut eng = AudioEngine::new(MockAudio::default());
        let bg = AudioTrack { path: PathBuf::from("lecture01.opus"), label: "Lecture 1".into() };
        let fg = AudioTrack { path: PathBuf::from("murmur.mp3"), label: "Murmur".into() };
        eng.play_background(bg.clone()).unwrap();
        assert_eq!(eng.background, AudioChannelState::Playing(bg.clone()));

        eng.play_foreground(fg.clone()).unwrap();
        assert_eq!(eng.backend.bg_paused, 1);
        assert_eq!(eng.background, AudioChannelState::Paused(bg.clone()));

        eng.cancel_foreground();
        assert_eq!(eng.backend.bg_resumed, 1);
        assert_eq!(eng.background, AudioChannelState::Playing(bg));
        assert_eq!(eng.foreground, AudioChannelState::Stopped);
    }
}
