#![allow(dead_code)]
//! Live interactive UI state & directory scanners for Media/Lectures (driven by real `mpv` IPC),
//! Notebooks/Quizlet (with multi-select Quiz support), Reader/Tables, and real TCP Inbox/Receive (§09, §11, §13, §14, §17).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::inbox::{classify_inbox_route, InboxRoute, ReceiveSession, StagedInboxItem};
use crate::mpv_ipc::MpvController;
use crate::notebooks::{import_flashcards_csv, LocalFlashcard, LocalQuizFile, QuizSessionState};
use crate::reader::TableDocument;
use crate::sys_tools::AudioOutput;
use crate::transcript::TranscriptIndex;

// ─────────────────────────── MEDIA / LECTURES (§14) ───────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaTab {
    Lectures,
    Audio,
    Video,
    Downloads,
}

impl MediaTab {
    pub const ALL: [MediaTab; 4] = [
        MediaTab::Lectures,
        MediaTab::Audio,
        MediaTab::Video,
        MediaTab::Downloads,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MediaTab::Lectures => "Lectures",
            MediaTab::Audio => "Audio",
            MediaTab::Video => "Video",
            MediaTab::Downloads => "Downloads",
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone)]
pub struct MediaEntry {
    pub title: String,
    pub path: PathBuf,
    pub kind: &'static str,
    pub size_bytes: u64,
    pub transcript_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ActiveMediaSession {
    pub entry: MediaEntry,
    pub transcript: TranscriptIndex,
    pub cue_idx: usize,
    pub manual_transcript_browse: bool,
}

pub struct MediaLibraryState {
    pub study_root: PathBuf,
    pub tab: MediaTab,
    pub entries: Vec<MediaEntry>,
    pub selected_idx: usize,
    pub active: Option<ActiveMediaSession>,
    /// Independent supervised `mpv` controller owned by local Media (isolated from YouTube — §15).
    pub player: MpvController,
    pub keep_screen_on_video: bool,
}

impl MediaLibraryState {
    pub fn new(study_root: PathBuf) -> Self {
        Self {
            study_root,
            tab: MediaTab::Lectures,
            entries: Vec::new(),
            selected_idx: 0,
            active: None,
            player: MpvController::new(),
            keep_screen_on_video: false, // Default OFF (§12)
        }
    }

    pub fn refresh(&mut self) {
        let dirs: Vec<PathBuf> = match self.tab {
            MediaTab::Lectures => vec![self.study_root.join("Lectures"), self.study_root.join("Media")],
            MediaTab::Audio => vec![self.study_root.join("Music"), self.study_root.join("Audio"), self.study_root.join("Media")],
            MediaTab::Video => vec![self.study_root.join("Videos"), self.study_root.join("Lectures")],
            MediaTab::Downloads => vec![self.study_root.join("Videos"), self.study_root.join("Inbox")],
        };
        let mut out = Vec::new();
        for dir in dirs {
            collect_media_in_dir(&dir, self.tab, &mut out, 2);
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        out.dedup_by(|a, b| a.path == b.path);
        self.entries = out;
        if self.entries.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
        }
    }

    /// Opens the selected media item. For Audio/Video files, ACTUALLY launches supervised `mpv`
    /// and returns an explicit error if `mpv` is unavailable or fails to start (never fakes Playing!).
    pub fn open_selected(&mut self, audio_out: AudioOutput) -> Result<String, String> {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return Err("No media item selected".into());
        };
        let transcript = if let Some(tp) = &entry.transcript_path {
            load_transcript_file(tp)
        } else if entry.kind == "Transcript" {
            load_transcript_file(&entry.path)
        } else {
            TranscriptIndex::default()
        };
        let title = entry.title.clone();
        if entry.kind == "Audio" || entry.kind == "Video" {
            let audio_only = entry.kind == "Audio";
            self.player.start(
                &entry.path.to_string_lossy(),
                &title,
                audio_only,
                0.0,
                1.0,
                audio_out,
                None,
                None,
            )?;
        }
        self.active = Some(ActiveMediaSession {
            entry,
            transcript,
            cue_idx: 0,
            manual_transcript_browse: false,
        });
        Ok(format!("Opened {title}"))
    }

    /// Polls real `mpv` clock and auto-follows synchronized transcript cues unless user is manually browsing.
    pub fn poll_player(&mut self) -> bool {
        if !self.player.is_active() {
            return false;
        }
        let changed = self.player.poll_clock_throttled(Duration::from_secs(1));
        if changed {
            let pos_secs = self.player.snapshot.time_pos_secs;
            if let Some(a) = self.active.as_mut() {
                if !a.manual_transcript_browse {
                    let pos_ms = (pos_secs.max(0.0) * 1000.0) as u64;
                    if let Some(idx) = a.transcript.active_cue_at(pos_ms) {
                        a.cue_idx = idx;
                    }
                }
            }
        }
        changed
    }
}

fn load_transcript_file(path: &Path) -> TranscriptIndex {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return TranscriptIndex::default();
    };
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "json" {
        TranscriptIndex::parse_json(&raw).unwrap_or_default()
    } else {
        TranscriptIndex::parse_srt_or_vtt(&raw)
    }
}

fn collect_media_in_dir(dir: &Path, tab: MediaTab, out: &mut Vec<MediaEntry>, depth: u8) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if std::fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink()).unwrap_or(true) {
            continue;
        }
        if p.is_dir() {
            if depth > 0 {
                collect_media_in_dir(&p, tab, out, depth - 1);
            }
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let kind: Option<&'static str> = match ext.as_str() {
            "mp3" | "m4a" | "opus" | "ogg" | "wav" | "flac" => Some("Audio"),
            "mp4" | "mkv" | "webm" => Some("Video"),
            "srt" | "vtt" => Some("Transcript"),
            _ => None,
        };
        let Some(kind) = kind else { continue };
        let keep = match tab {
            MediaTab::Lectures => true,
            MediaTab::Audio => kind == "Audio",
            MediaTab::Video => kind == "Video",
            MediaTab::Downloads => kind == "Video" || kind == "Audio",
        };
        if !keep {
            continue;
        }
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Media").to_string();
        let transcript_path = ["srt", "vtt", "json"]
            .iter()
            .map(|e| p.with_extension(e))
            .find(|cand| cand.is_file() && cand != &p);
        let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(MediaEntry {
            title: stem,
            path: p,
            kind,
            size_bytes,
            transcript_path,
        });
    }
}

// ─────────────────────────── NOTEBOOKS / QUIZLET (§13) ───────────────────────────

#[derive(Debug, Clone)]
pub struct NotebookEntry {
    pub title: String,
    pub path: PathBuf,
    pub kind: &'static str,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub enum ActiveNotebook {
    Flashcards {
        title: String,
        cards: Vec<LocalFlashcard>,
        idx: usize,
        revealed: bool,
        got_it: usize,
        missed: usize,
    },
    Quiz {
        quiz: LocalQuizFile,
        item_idx: usize,
        choice_idx: usize,
        /// Multi-select choice IDs toggled by the learner before explicit Submit (§13).
        selected_ids: Vec<String>,
        submitted: bool,
        last_correct: Option<bool>,
        state: QuizSessionState,
    },
}

pub struct NotebooksLibraryState {
    pub dir: PathBuf,
    pub entries: Vec<NotebookEntry>,
    pub selected_idx: usize,
    pub active: Option<ActiveNotebook>,
}

impl NotebooksLibraryState {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            entries: Vec::new(),
            selected_idx: 0,
            active: None,
        }
    }

    pub fn refresh(&mut self) {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let kind = match ext.as_str() {
                    "csv" | "tsv" => "Flashcards",
                    "json" => "Quiz",
                    _ => continue,
                };
                let title = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Notebook").to_string();
                let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(NotebookEntry {
                    title,
                    path: p,
                    kind,
                    size_bytes,
                });
            }
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        self.entries = out;
        if self.entries.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
        }
    }

    pub fn open_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.entries.get(self.selected_idx).cloned() else {
            return Err("No notebook selected".into());
        };
        let raw = std::fs::read_to_string(&ent.path)
            .map_err(|e| format!("Read {}: {e}", ent.title))?;
        if ent.kind == "Quiz" {
            let quiz: LocalQuizFile = serde_json::from_str(&raw)
                .map_err(|e| format!("Invalid quiz JSON: {e}"))?;
            if quiz.items.is_empty() {
                return Err("Quiz has 0 questions".into());
            }
            let t = quiz.title.clone();
            self.active = Some(ActiveNotebook::Quiz {
                quiz,
                item_idx: 0,
                choice_idx: 0,
                selected_ids: Vec::new(),
                submitted: false,
                last_correct: None,
                state: QuizSessionState::default(),
            });
            Ok(format!("Opened quiz '{t}'"))
        } else {
            let delim = if ent.path.extension().and_then(|e| e.to_str()) == Some("tsv") { b'\t' } else { b',' };
            let rep = import_flashcards_csv(&raw, delim)?;
            if rep.cards.is_empty() {
                return Err("No valid flashcards found in CSV".into());
            }
            let count = rep.cards.len();
            self.active = Some(ActiveNotebook::Flashcards {
                title: ent.title.clone(),
                cards: rep.cards,
                idx: 0,
                revealed: false,
                got_it: 0,
                missed: 0,
            });
            Ok(format!("Loaded {count} flashcards"))
        }
    }
}

// ─────────────────────────── READER / TABLES (§17) ───────────────────────────

#[derive(Debug, Clone)]
pub struct ReaderEntry {
    pub title: String,
    pub path: PathBuf,
    pub kind: &'static str,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub enum ActiveReaderDoc {
    Text {
        title: String,
        lines: Vec<String>,
        scroll_line: usize,
    },
    Table {
        title: String,
        doc: TableDocument,
        row_idx: usize,
        col_idx: usize,
    },
}

pub struct ReaderLibraryState {
    pub study_root: PathBuf,
    pub entries: Vec<ReaderEntry>,
    pub selected_idx: usize,
    pub active: Option<ActiveReaderDoc>,
}

impl ReaderLibraryState {
    pub fn new(study_root: PathBuf) -> Self {
        Self {
            study_root,
            entries: Vec::new(),
            selected_idx: 0,
            active: None,
        }
    }

    pub fn refresh(&mut self) {
        let mut out = Vec::new();
        for sub in ["Books", "Notes", "Inbox"] {
            let dir = self.study_root.join(sub);
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let kind = match ext.as_str() {
                    "md" | "txt" => "Text",
                    "csv" | "tsv" => "Table",
                    _ => continue,
                };
                let title = p.file_name().and_then(|s| s.to_str()).unwrap_or("Doc").to_string();
                let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(ReaderEntry {
                    title,
                    path: p,
                    kind,
                    size_bytes,
                });
            }
        }
        out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
        self.entries = out;
        if self.entries.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
        }
    }

    pub fn open_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.entries.get(self.selected_idx).cloned() else {
            return Err("No document selected".into());
        };
        let raw = std::fs::read_to_string(&ent.path)
            .map_err(|e| format!("Read {}: {e}", ent.title))?;
        if ent.kind == "Table" {
            let delim = if ent.path.extension().and_then(|e| e.to_str()) == Some("tsv") { b'\t' } else { b',' };
            let doc = TableDocument::parse_delimited(&raw, delim, 2000)?;
            let rows = doc.rows.len();
            self.active = Some(ActiveReaderDoc::Table {
                title: ent.title.clone(),
                doc,
                row_idx: 0,
                col_idx: 0,
            });
            Ok(format!("Opened table ({rows} rows)"))
        } else {
            let lines: Vec<String> = raw.lines().take(5000).map(str::to_string).collect();
            self.active = Some(ActiveReaderDoc::Text {
                title: ent.title.clone(),
                lines,
                scroll_line: 0,
            });
            Ok(format!("Opened {}", ent.title))
        }
    }
}

// ─────────────────────────── INBOX / RECEIVE (§09, §11) ───────────────────────────

pub struct InboxUiState {
    pub study_root: PathBuf,
    pub staged: Vec<StagedInboxItem>,
    pub selected_idx: usize,
    pub receive_session: Option<ReceiveSession>,
}

impl InboxUiState {
    pub fn new(study_root: PathBuf) -> Self {
        Self {
            study_root,
            staged: Vec::new(),
            selected_idx: 0,
            receive_session: None,
        }
    }

    pub fn refresh(&mut self) {
        if let Some(sess) = &self.receive_session {
            if sess.is_expired() {
                self.stop_receive();
            }
        }
        let mut out = Vec::new();
        for sub in [".inbox_staging", "Inbox"] {
            let dir = self.study_root.join(sub);
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for ent in rd.flatten() {
                let p = ent.path();
                if std::fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink() || !m.is_file()).unwrap_or(true) {
                    continue;
                }
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
                if name.starts_with('.') {
                    continue;
                }
                let route = classify_inbox_route(&name);
                if sub == "Inbox" && route == InboxRoute::InboxOnly {
                    continue;
                }
                let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(StagedInboxItem {
                    file_name: name,
                    staged_path: p,
                    size_bytes,
                    route,
                    sender: if sub == ".inbox_staging" { "Transfer".into() } else { "Inbox".into() },
                });
            }
        }
        out.sort_by(|a, b| a.file_name.to_ascii_lowercase().cmp(&b.file_name.to_ascii_lowercase()));
        self.staged = out;
        if self.staged.is_empty() {
            self.selected_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.staged.len());
        }
    }

    /// Starts a REAL bound TCP HTTP Receive listener on the active `wlan0` IPv4 (or `127.0.0.1`/ephemeral fallback).
    pub fn start_receive(&mut self, seed: u64) -> Result<String, String> {
        self.stop_receive();
        let bind_ip = crate::sys_tools::wlan0_ipv4_addr().unwrap_or_else(|| "0.0.0.0".to_string());
        let sess = ReceiveSession::start_bound(
            &bind_ip,
            8787,
            self.study_root.clone(),
            seed,
            Duration::from_secs(120),
            64 * 1024 * 1024,
        )
        .or_else(|_| {
            ReceiveSession::start_bound(
                "127.0.0.1",
                0,
                self.study_root.clone(),
                seed,
                Duration::from_secs(120),
                64 * 1024 * 1024,
            )
        })?;
        let msg = format!(
            "Receive listening on {} · Code {}",
            sess.bind_addr, sess.pairing_code
        );
        self.receive_session = Some(sess);
        Ok(msg)
    }

    pub fn stop_receive(&mut self) {
        if let Some(mut s) = self.receive_session.take() {
            s.stop();
        }
    }
}
