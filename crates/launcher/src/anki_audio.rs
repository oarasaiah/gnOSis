//! Native, non-blocking, cancellable Anki card audio playback (`[sound:...]` and `<audio>`).
//! Uses pure-Rust `symphonia` decoding piped to ALSA `aplay` (zero extra OS packages required,
//! respects RK817 `Master` softvol and `SPK`/`AUX` routing), with `mpv`/`ffplay` fallback for `.opus`.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Extracts `[sound:filename]` and `<audio ... src="filename">` media filenames from Anki HTML.
pub fn extract_sound_files(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rem = html;
    while let Some(s) = rem.find("[sound:") {
        let after = &rem[s + 7..];
        if let Some(e) = after.find(']') {
            let fname = after[..e].trim();
            if !fname.is_empty() && !out.iter().any(|x| x == fname) {
                out.push(fname.to_string());
            }
            rem = &after[e + 1..];
        } else {
            break;
        }
    }
    // Also extract <audio ... src="...">
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(idx) = lower[pos..].find("<audio") {
        let abs = pos + idx;
        let Some(gt) = lower[abs..].find('>') else { break };
        let tag = &html[abs..abs + gt];
        let tag_low = &lower[abs..abs + gt];
        if let Some(src_i) = tag_low.find("src=") {
            let after_src = tag[src_i + 4..].trim_start();
            let val = if let Some(q) = after_src.strip_prefix('"') {
                q.split('"').next().unwrap_or("")
            } else if let Some(q) = after_src.strip_prefix('\'') {
                q.split('\'').next().unwrap_or("")
            } else {
                after_src.split_whitespace().next().unwrap_or("")
            };
            let fname = val.trim();
            if !fname.is_empty() && !fname.contains("://") && !out.iter().any(|x| x == fname) {
                out.push(fname.to_string());
            }
        }
        pos = abs + gt + 1;
    }
    out
}

/// Chooses which sound files to play on Replay Audio, respecting `skip_question_when_replaying_answer`.
pub fn select_replay_files(
    question_html: &str,
    answer_html: &str,
    revealed: bool,
    skip_question_when_replaying_answer: bool,
) -> Vec<String> {
    let q_files = extract_sound_files(question_html);
    if !revealed {
        return q_files;
    }
    let a_files = extract_sound_files(answer_html);
    if skip_question_when_replaying_answer {
        // Anki answer HTML often embeds the question HTML before <hr id=answer>; filter out question clips
        let only_a: Vec<String> = a_files
            .iter()
            .filter(|f| !q_files.iter().any(|q| q == *f))
            .cloned()
            .collect();
        if !only_a.is_empty() {
            return only_a;
        }
    }
    let mut combined = q_files;
    for f in a_files {
        if !combined.iter().any(|x| x == &f) {
            combined.push(f);
        }
    }
    combined
}

/// Non-blocking, cancellable background audio player for Anki cards.
pub struct AnkiAudioPlayer {
    stop_flag: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    output: Arc<AtomicU8>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Default for AnkiAudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AnkiAudioPlayer {
    pub fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            playing: Arc::new(AtomicBool::new(false)),
            output: Arc::new(AtomicU8::new(0)),
            child: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_output(&self, out: crate::sys_tools::AudioOutput) {
        let v = match out {
            crate::sys_tools::AudioOutput::Speaker => 0,
            crate::sys_tools::AudioOutput::Aux => 1,
        };
        self.output.store(v, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        let was_playing = self.playing.swap(false, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        if was_playing {
            crate::sys_tools::set_audio_idle();
        }
    }

    pub fn play_files(&mut self, media_dir: &Path, files: Vec<String>) {
        self.stop();
        if files.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = files
            .into_iter()
            .map(|f| media_dir.join(f))
            .filter(|p| p.is_file())
            .collect();
        if paths.is_empty() {
            return;
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = stop_flag.clone();
        self.playing.store(true, Ordering::SeqCst);
        let playing = self.playing.clone();
        let child_slot = self.child.clone();
        let out_mode = if self.output.load(Ordering::Relaxed) == 1 {
            crate::sys_tools::AudioOutput::Aux
        } else {
            crate::sys_tools::AudioOutput::Speaker
        };

        let _ = thread::Builder::new()
            .name("anki-audio".into())
            .spawn(move || {
                crate::sys_tools::set_audio_output(out_mode);
                std::thread::sleep(std::time::Duration::from_millis(25));
                for p in paths {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    play_single_file(&p, &stop_flag, &child_slot);
                }
                playing.store(false, Ordering::SeqCst);
                crate::sys_tools::set_audio_idle();
            });
    }
}

impl Drop for AnkiAudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn play_single_file(path: &Path, stop: &Arc<AtomicBool>, child_slot: &Arc<Mutex<Option<Child>>>) {
    // Try pure-Rust symphonia -> aplay first (works out of the box on R36 Ultra X!)
    if play_via_symphonia_aplay(path, stop, child_slot).is_ok() {
        return;
    }
    if stop.load(Ordering::SeqCst) {
        return;
    }
    // Fallback to mpv or ffplay if available (e.g., for .opus)
    for (bin, args) in [
        ("mpv", &["--no-video", "--really-quiet"][..]),
        ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"][..]),
    ] {
        if let Ok(c) = Command::new(bin)
            .args(args)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Ok(mut g) = child_slot.lock() {
                *g = Some(c);
            }
            loop {
                if stop.load(Ordering::SeqCst) {
                    if let Ok(mut g) = child_slot.lock() {
                        if let Some(mut ch) = g.take() {
                            let _ = ch.kill();
                            let _ = ch.wait();
                        }
                    }
                    return;
                }
                let done = if let Ok(mut g) = child_slot.lock() {
                    if let Some(ch) = g.as_mut() {
                        matches!(ch.try_wait(), Ok(Some(_)) | Err(_))
                    } else {
                        true
                    }
                } else {
                    true
                };
                if done {
                    if let Ok(mut g) = child_slot.lock() {
                        let _ = g.take();
                    }
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }
}

fn play_via_symphonia_aplay(
    path: &Path,
    stop: &Arc<AtomicBool>,
    child_slot: &Arc<Mutex<Option<Child>>>,
) -> Result<(), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("probe: {e}"))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "no default audio track".to_string())?;
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(44100);
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(2)
        .clamp(1, 2);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("decoder: {e}"))?;

    let mut aplay = Command::new("aplay")
        .args([
            "-q",
            "-f",
            "S16_LE",
            "-r",
            &sample_rate.to_string(),
            "-c",
            &channels.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("aplay spawn: {e}"))?;

    let mut stdin = aplay.stdin.take().ok_or_else(|| "aplay stdin missing".to_string())?;
    if let Ok(mut g) = child_slot.lock() {
        *g = Some(aplay);
    }

    let mut sample_buf: Option<SampleBuffer<i16>> = None;
    let mut pcm_bytes: Vec<u8> = Vec::new();
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::ResetRequired) => break,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        if sample_buf.is_none() {
            let spec = *decoded.spec();
            let dur = decoded.capacity() as u64;
            sample_buf = Some(SampleBuffer::<i16>::new(dur, spec));
        }
        if let Some(buf) = sample_buf.as_mut() {
            buf.copy_interleaved_ref(decoded);
            let samples = buf.samples();
            pcm_bytes.clear();
            pcm_bytes.reserve(samples.len() * 2);
            for &s in samples {
                pcm_bytes.extend_from_slice(&s.to_le_bytes());
            }
            if stdin.write_all(&pcm_bytes).is_err() {
                break;
            }
        }
    }
    drop(stdin);
    if let Ok(mut g) = child_slot.lock() {
        if let Some(mut ch) = g.take() {
            if stop.load(Ordering::SeqCst) {
                let _ = ch.kill();
            }
            let _ = ch.wait();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_sound_tags_and_audio_elements() {
        let html = r#"<p>Heart sound [sound:murmur 1.mp3] and [sound:s3.wav] <audio src="extra.ogg"></audio> [sound:s3.wav]</p>"#;
        let files = extract_sound_files(html);
        assert_eq!(files, vec!["murmur 1.mp3", "s3.wav", "extra.ogg"]);
    }

    #[test]
    fn replay_respects_skip_question_setting() {
        let q = "Front [sound:q.mp3]";
        let a = "Front [sound:q.mp3]<hr id=answer>Back [sound:a.mp3]";
        assert_eq!(select_replay_files(q, a, false, true), vec!["q.mp3"]);
        assert_eq!(select_replay_files(q, a, true, true), vec!["a.mp3"]);
        assert_eq!(select_replay_files(q, a, true, false), vec!["q.mp3", "a.mp3"]);
    }
}
