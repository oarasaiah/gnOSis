#![allow(dead_code)]
//! Live interactive UI state & directory scanners for Media/Lectures (driven by real `mpv` IPC),
//! Notebooks/Quizlet (with multi-select Quiz support), Reader/Tables, and real TCP Inbox/Receive (§09, §11, §13, §14, §17).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::inbox::{
    classify_inbox_route, is_youtube_cookie_filename, is_youtube_cookie_path, InboxRoute,
    ReceiveSession, StagedInboxItem,
};
use crate::mpv_ipc::{MpvController, MpvPollUpdate};
use crate::notebooks::{
    compute_quiz_revision, delimiter_for_flashcards_path, import_flashcards_csv,
    parse_and_validate_quiz_json, quiz_source_key, read_bounded_utf8_file, LocalFlashcard,
    LocalQuizFile, QuizProgressStore, QuizSessionState, MAX_NOTEBOOK_FILE_BYTES,
};
use crate::reader::{
    delimiter_for_path, parse_text_lines, read_bounded_utf8_file as read_reader_file, ReaderGlyphWidthCache,
    ReaderTextWrapCache, TableDocument, READER_MAX_FILE_BYTES, READER_MAX_TABLE_ROWS,
    READER_MAX_TEXT_LINES,
};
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

impl ActiveMediaSession {
    pub fn is_transcript_only(&self) -> bool {
        self.entry.kind == "Transcript"
    }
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
            MediaTab::Video => vec![self.study_root.join("Videos"), self.study_root.join("Lectures"), self.study_root.join("Media")],
            MediaTab::Downloads => vec![self.study_root.join("Videos"), self.study_root.join("Inbox")],
        };
        let mut out = Vec::new();
        for dir in dirs {
            collect_media_in_dir(&dir, self.tab, &mut out, 2);
        }
        out.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| media_kind_rank(a.kind).cmp(&media_kind_rank(b.kind)))
                .then_with(|| a.path.cmp(&b.path))
        });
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
    /// For standalone transcripts, opens the cue reader cleanly without launching `mpv`.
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
            self.active = Some(ActiveMediaSession {
                entry,
                transcript,
                cue_idx: 0,
                manual_transcript_browse: false,
            });
            Ok(format!(
                "Starting {}: {title}",
                if audio_only { "audio" } else { "video" }
            ))
        } else {
            self.player.stop();
            self.active = Some(ActiveMediaSession {
                entry,
                transcript,
                cue_idx: 0,
                manual_transcript_browse: false,
            });
            Ok(format!("Opened transcript: {title}"))
        }
    }

    /// Polls real `mpv` clock, diagnostics, and shutdown events, and auto-follows synchronized
    /// transcript cues unless the user is manually browsing or viewing a standalone transcript.
    pub fn poll_player(&mut self) -> MpvPollUpdate {
        let upd = self.player.poll_status(Duration::from_secs(1));
        if upd.changed && self.player.snapshot.running {
            let pos_secs = self.player.snapshot.time_pos_secs;
            if let Some(a) = self.active.as_mut() {
                if !a.is_transcript_only() && !a.manual_transcript_browse {
                    let pos_ms = (pos_secs.max(0.0) * 1000.0) as u64;
                    if let Some(idx) = a.transcript.active_cue_at(pos_ms) {
                        a.cue_idx = idx;
                    }
                }
            }
        }
        upd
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

fn media_kind_rank(kind: &str) -> u8 {
    match kind {
        "Video" => 0,
        "Audio" => 1,
        "Transcript" => 2,
        _ => 3,
    }
}

fn transcript_ext_rank(ext: &str) -> u8 {
    match ext {
        "srt" => 0,
        "vtt" => 1,
        "json" => 2,
        _ => 3,
    }
}

fn collect_media_in_dir(dir: &Path, tab: MediaTab, out: &mut Vec<MediaEntry>, depth: u8) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut media_files: Vec<(PathBuf, &'static str, String, String, u64)> = Vec::new();
    let mut transcript_files: Vec<(PathBuf, String, String, String, u64)> = Vec::new();

    for ent in rd.flatten() {
        let p = ent.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth > 0 {
                subdirs.push(p);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Media")
            .to_string();
        let stem_low = stem.to_ascii_lowercase();
        let size_bytes = meta.len();
        match ext.as_str() {
            "mp3" | "m4a" | "opus" | "ogg" | "wav" | "flac" => {
                media_files.push((p, "Audio", stem, stem_low, size_bytes));
            }
            "mp4" | "mkv" | "webm" => {
                media_files.push((p, "Video", stem, stem_low, size_bytes));
            }
            "srt" | "vtt" | "json" => {
                transcript_files.push((p, ext, stem, stem_low, size_bytes));
            }
            _ => {}
        }
    }

    // Deterministic sidecar priority: srt > vtt > json
    transcript_files.sort_by(|a, b| {
        a.3.cmp(&b.3)
            .then_with(|| transcript_ext_rank(&a.1).cmp(&transcript_ext_rank(&b.1)))
            .then_with(|| a.0.cmp(&b.0))
    });

    let media_stems: HashSet<String> = media_files.iter().map(|m| m.3.clone()).collect();

    for (p, kind, stem, stem_low, size_bytes) in media_files {
        let keep = match tab {
            MediaTab::Lectures => true,
            MediaTab::Audio => kind == "Audio",
            MediaTab::Video => kind == "Video",
            MediaTab::Downloads => kind == "Video" || kind == "Audio",
        };
        if !keep {
            continue;
        }
        let transcript_path = transcript_files
            .iter()
            .find(|t| t.2 == stem)
            .or_else(|| transcript_files.iter().find(|t| t.3 == stem_low))
            .map(|t| t.0.clone());
        out.push(MediaEntry {
            title: stem,
            path: p,
            kind,
            size_bytes,
            transcript_path,
        });
    }

    // Preserve standalone .srt/.vtt transcripts on the Lectures tab, but never emit
    // a duplicate entry when a same-stem audio or video file exists in this directory.
    if tab == MediaTab::Lectures {
        for (p, ext, stem, stem_low, size_bytes) in transcript_files {
            if ext != "srt" && ext != "vtt" {
                continue;
            }
            if media_stems.contains(&stem_low) {
                continue;
            }
            out.push(MediaEntry {
                title: stem,
                path: p,
                kind: "Transcript",
                size_bytes,
                transcript_path: None,
            });
        }
    }

    subdirs.sort();
    for sub in subdirs {
        collect_media_in_dir(&sub, tab, out, depth - 1);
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
        import_warning: Option<String>,
    },
    Quiz {
        source_key: String,
        revision: String,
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

    pub fn quiz_progress_path(&self) -> PathBuf {
        self.dir.join(".quiz_progress.json")
    }

    pub fn active_import_warning(&self) -> Option<&str> {
        match self.active.as_ref() {
            Some(ActiveNotebook::Flashcards { import_warning, .. }) => import_warning.as_deref(),
            _ => None,
        }
    }

    pub fn save_active_quiz_progress(&self) -> Result<(), String> {
        let Some(ActiveNotebook::Quiz {
            source_key,
            revision,
            state,
            ..
        }) = self.active.as_ref()
        else {
            return Ok(());
        };
        let path = self.quiz_progress_path();
        let mut store = QuizProgressStore::load(&path)?;
        store.try_upsert(source_key.clone(), revision.clone(), state.clone())?;
        store.save_atomic(&path)
    }

    /// Submits currently toggled multi-select choices on the active quiz and persists progress.
    pub fn submit_active_quiz_selected(&mut self) -> Option<(bool, Option<String>)> {
        let ok = {
            let Some(ActiveNotebook::Quiz {
                quiz,
                item_idx,
                selected_ids,
                submitted,
                last_correct,
                state,
                ..
            }) = self.active.as_mut()
            else {
                return None;
            };
            if *submitted {
                return None;
            }
            let item = quiz.items.get(*item_idx)?;
            let ok = state.submit_answer(item, selected_ids);
            *submitted = true;
            *last_correct = Some(ok);
            ok
        };
        let save_err = self.save_active_quiz_progress().err();
        Some((ok, save_err))
    }

    /// Handles Confirm (`A`) on an active quiz: toggles multi-select choices, submits single-select
    /// (persisting durable progress), or advances to the next question after submission.
    pub fn confirm_active_quiz(&mut self) -> Option<(String, Option<String>)> {
        let (msg, should_save) = {
            let Some(ActiveNotebook::Quiz {
                quiz,
                item_idx,
                choice_idx,
                selected_ids,
                submitted,
                last_correct,
                state,
                ..
            }) = self.active.as_mut()
            else {
                return None;
            };
            if !*submitted {
                if let Some(item) = quiz.items.get(*item_idx) {
                    if let Some(ch) = item.choices.get(*choice_idx) {
                        if item.correct_ids.len() > 1 {
                            if let Some(pos) = selected_ids.iter().position(|x| x == &ch.id) {
                                selected_ids.remove(pos);
                            } else {
                                selected_ids.push(ch.id.clone());
                            }
                            ("Toggled choice (press Y to submit)".to_string(), false)
                        } else {
                            let ok = state.submit_answer(item, &[ch.id.clone()]);
                            *submitted = true;
                            *last_correct = Some(ok);
                            (
                                if ok {
                                    "Correct!".to_string()
                                } else {
                                    "Incorrect".to_string()
                                },
                                true,
                            )
                        }
                    } else {
                        ("No choice".to_string(), false)
                    }
                } else {
                    ("No choice".to_string(), false)
                }
            } else {
                *item_idx = (*item_idx + 1) % quiz.items.len().max(1);
                *choice_idx = 0;
                selected_ids.clear();
                *submitted = false;
                *last_correct = None;
                ("Next quiz item".to_string(), false)
            }
        };
        let save_err = if should_save {
            self.save_active_quiz_progress().err()
        } else {
            None
        };
        Some((msg, save_err))
    }

    pub fn refresh(&mut self) {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if std::fs::symlink_metadata(&p)
                    .map(|m| m.file_type().is_symlink() || !m.is_file())
                    .unwrap_or(true)
                {
                    continue;
                }
                let file_name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if file_name.starts_with('.') {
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
        out.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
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
        let raw = read_bounded_utf8_file(&ent.path, MAX_NOTEBOOK_FILE_BYTES, &ent.title)?;
        if ent.kind == "Quiz" {
            let quiz = parse_and_validate_quiz_json(&raw)?;
            let source_key = quiz_source_key(&self.dir, &ent.path);
            let revision = compute_quiz_revision(&raw);
            let (state, progress_notice) =
                match QuizProgressStore::load(&self.quiz_progress_path()) {
                    Ok(store) => match store.get_for_quiz(&source_key, &revision, &quiz) {
                        Some(st) if !st.answered.is_empty() || !st.missed_ids.is_empty() => {
                            let summary = format!(
                                "restored {}/{} answered, {} missed",
                                st.answered.len(),
                                quiz.items.len(),
                                st.missed_ids.len()
                            );
                            (st, Some(summary))
                        }
                        Some(st) => (st, None),
                        None => (QuizSessionState::default(), None),
                    },
                    Err(e) => (
                        QuizSessionState::default(),
                        Some(format!("progress unavailable: {e}")),
                    ),
                };
            let t = quiz.title.clone();
            self.active = Some(ActiveNotebook::Quiz {
                source_key,
                revision,
                quiz,
                item_idx: 0,
                choice_idx: 0,
                selected_ids: Vec::new(),
                submitted: false,
                last_correct: None,
                state,
            });
            if let Some(note) = progress_notice {
                Ok(format!("Opened quiz '{t}' ({note})"))
            } else {
                Ok(format!("Opened quiz '{t}'"))
            }
        } else {
            let delim = delimiter_for_flashcards_path(&ent.path);
            let rep = import_flashcards_csv(&raw, delim)?;
            let skipped = rep.rejected_rows.len();
            if rep.cards.is_empty() {
                if let Some((row_num, reason)) = rep.rejected_rows.first() {
                    return Err(format!(
                        "No valid flashcards found ({skipped} {} skipped, e.g. row {row_num}: {reason})",
                        if skipped == 1 { "row" } else { "rows" }
                    ));
                }
                return Err("No valid flashcards found".into());
            }
            let count = rep.cards.len();
            let card_word = if count == 1 { "flashcard" } else { "flashcards" };
            let import_warning = if skipped > 0 {
                let row_word = if skipped == 1 { "row" } else { "rows" };
                let detail = rep
                    .rejected_rows
                    .first()
                    .map(|(row_num, reason)| format!("row {row_num}: {reason}"))
                    .unwrap_or_default();
                Some(if skipped == 1 {
                    format!("Warning: 1 row skipped ({detail})")
                } else {
                    format!("Warning: {skipped} {row_word} skipped (e.g. {detail})")
                })
            } else {
                None
            };
            let msg = match &import_warning {
                Some(warn) => format!("Loaded {count} {card_word} · {warn}"),
                None => format!("Loaded {count} {card_word}"),
            };
            self.active = Some(ActiveNotebook::Flashcards {
                title: ent.title.clone(),
                cards: rep.cards,
                idx: 0,
                revealed: false,
                got_it: 0,
                missed: 0,
                import_warning,
            });
            Ok(msg)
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
    pub(crate) doc_gen: u64,
    pub(crate) list_scroll_idx: usize,
    pub(crate) table_row_scroll: usize,
    pub(crate) table_col_scroll: usize,
    pub(crate) table_col_count: usize,
    pub(crate) table_sig: Option<(usize, usize, usize)>,
    pub(crate) text_wrap_cache: Option<ReaderTextWrapCache>,
    pub(crate) glyph_width_cache: ReaderGlyphWidthCache,
    pub(crate) text_wrap_rebuilds: u64,
}

impl ReaderLibraryState {
    pub fn new(study_root: PathBuf) -> Self {
        Self {
            study_root,
            entries: Vec::new(),
            selected_idx: 0,
            active: None,
            doc_gen: 0,
            list_scroll_idx: 0,
            table_row_scroll: 0,
            table_col_scroll: 0,
            table_col_count: 0,
            table_sig: None,
            text_wrap_cache: None,
            glyph_width_cache: ReaderGlyphWidthCache::new(),
            text_wrap_rebuilds: 0,
        }
    }

    pub fn close_active(&mut self) {
        self.active = None;
        self.doc_gen = self.doc_gen.wrapping_add(1);
        self.text_wrap_cache = None;
        self.table_row_scroll = 0;
        self.table_col_scroll = 0;
        self.table_col_count = 0;
        self.table_sig = None;
    }

    pub fn active_table_col_count(&self) -> usize {
        let Some(ActiveReaderDoc::Table { doc, .. }) = self.active.as_ref() else {
            return 0;
        };
        let sig = (doc.rows.as_ptr() as usize, doc.rows.len(), doc.headers.len());
        if self.table_sig == Some(sig) {
            self.table_col_count
        } else {
            doc.col_count()
        }
    }

    pub fn clamp_list_scroll(&mut self, visible_rows: usize) {
        let vis = visible_rows.max(1);
        if self.entries.is_empty() {
            self.selected_idx = 0;
            self.list_scroll_idx = 0;
            return;
        }
        self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
        if self.selected_idx < self.list_scroll_idx {
            self.list_scroll_idx = self.selected_idx;
        } else if self.selected_idx >= self.list_scroll_idx + vis {
            self.list_scroll_idx = self.selected_idx + 1 - vis;
        }
        let max_scroll = self.entries.len().saturating_sub(vis);
        self.list_scroll_idx = self.list_scroll_idx.min(max_scroll);
    }

    pub fn clamp_table_scroll(&mut self, visible_rows: usize, visible_cols: usize) {
        let vis_r = visible_rows.max(1);
        let vis_c = visible_cols.max(1);
        let total_cols = self.active_table_col_count();
        let Some(ActiveReaderDoc::Table { doc, row_idx, col_idx, .. }) = self.active.as_mut() else {
            return;
        };
        let total_rows = doc.rows.len();
        if total_rows == 0 {
            *row_idx = 0;
            self.table_row_scroll = 0;
        } else {
            *row_idx = (*row_idx).min(total_rows - 1);
            if *row_idx < self.table_row_scroll {
                self.table_row_scroll = *row_idx;
            } else if *row_idx >= self.table_row_scroll + vis_r {
                self.table_row_scroll = *row_idx + 1 - vis_r;
            }
            self.table_row_scroll = self.table_row_scroll.min(total_rows.saturating_sub(vis_r));
        }
        if total_cols == 0 {
            *col_idx = 0;
            self.table_col_scroll = 0;
        } else {
            *col_idx = (*col_idx).min(total_cols - 1);
            if *col_idx < self.table_col_scroll {
                self.table_col_scroll = *col_idx;
            } else if *col_idx >= self.table_col_scroll + vis_c {
                self.table_col_scroll = *col_idx + 1 - vis_c;
            }
            self.table_col_scroll = self.table_col_scroll.min(total_cols.saturating_sub(vis_c));
        }
    }

    pub fn refresh(&mut self) {
        let mut out = Vec::new();
        for sub in ["Books", "Notes", "Inbox"] {
            let dir = self.study_root.join(sub);
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for ent in rd.flatten() {
                let p = ent.path();
                if std::fs::symlink_metadata(&p)
                    .map(|m| m.file_type().is_symlink() || !m.is_file())
                    .unwrap_or(true)
                {
                    continue;
                }
                let title = p.file_name().and_then(|s| s.to_str()).unwrap_or("Doc").to_string();
                if title.starts_with('.') || is_youtube_cookie_filename(&title) {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let kind = match ext.as_str() {
                    "md" | "txt" => "Text",
                    "csv" | "tsv" => "Table",
                    _ => continue,
                };
                let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(ReaderEntry {
                    title,
                    path: p,
                    kind,
                    size_bytes,
                });
            }
        }
        out.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        self.entries = out;
        if self.entries.is_empty() {
            self.selected_idx = 0;
            self.list_scroll_idx = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
            self.list_scroll_idx = self.list_scroll_idx.min(self.selected_idx);
        }
    }

    pub fn open_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.entries.get(self.selected_idx).cloned() else {
            return Err("No document selected".into());
        };
        if is_youtube_cookie_filename(&ent.title) || is_youtube_cookie_path(&ent.path) {
            return Err("Cookie files cannot be opened in Reader".into());
        }
        let raw = read_reader_file(&ent.path, READER_MAX_FILE_BYTES)
            .map_err(|e| format!("{}: {e}", ent.title))?;
        if ent.kind == "Table" {
            let delim = delimiter_for_path(&ent.path);
            let doc = TableDocument::parse_delimited(&raw, delim, READER_MAX_TABLE_ROWS)?;
            let rows = doc.rows.len();
            let cols = doc.col_count();
            let sig = (doc.rows.as_ptr() as usize, doc.rows.len(), doc.headers.len());
            self.doc_gen = self.doc_gen.wrapping_add(1);
            self.text_wrap_cache = None;
            self.table_row_scroll = 0;
            self.table_col_scroll = 0;
            self.table_col_count = cols;
            self.table_sig = Some(sig);
            self.active = Some(ActiveReaderDoc::Table {
                title: ent.title.clone(),
                doc,
                row_idx: 0,
                col_idx: 0,
            });
            Ok(format!("Opened table ({rows} rows, {cols} cols)"))
        } else {
            let lines = parse_text_lines(&raw, READER_MAX_TEXT_LINES)?;
            self.doc_gen = self.doc_gen.wrapping_add(1);
            self.text_wrap_cache = None;
            self.table_row_scroll = 0;
            self.table_col_scroll = 0;
            self.table_col_count = 0;
            self.table_sig = None;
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
                if name.is_empty() || name.starts_with('.') {
                    continue;
                }
                let route = classify_inbox_route(&name);
                if route == InboxRoute::YouTubeCookies {
                    continue;
                }
                if sub == "Inbox" && route.destination_subdir() == "Inbox" {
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
        out.sort_by(|a, b| {
            a.file_name
                .to_ascii_lowercase()
                .cmp(&b.file_name.to_ascii_lowercase())
                .then_with(|| a.staged_path.cmp(&b.staged_path))
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_collapses_video_or_audio_plus_sidecar_and_preserves_standalone_transcripts() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_media_sidecar_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lec = dir.join("Lectures");
        std::fs::create_dir_all(&lec).unwrap();

        // Video + same-name .srt and .vtt sidecars -> must collapse to ONE Video + CC entry
        std::fs::write(lec.join("Cardiology_01.mp4"), b"vid").unwrap();
        std::fs::write(
            lec.join("Cardiology_01.srt"),
            "1\n00:00:01,000 --> 00:00:03,000\nHeart sounds.\n",
        )
        .unwrap();
        std::fs::write(
            lec.join("Cardiology_01.vtt"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHeart sounds.\n",
        )
        .unwrap();

        // Audio + same-name .vtt sidecar -> must collapse to ONE Audio + CC entry
        std::fs::write(lec.join("Neuro_02.mp3"), b"aud").unwrap();
        std::fs::write(
            lec.join("Neuro_02.vtt"),
            "WEBVTT\n\n00:00:00.500 --> 00:00:02.000\nCranial nerves.\n",
        )
        .unwrap();

        // Standalone .srt and .vtt with no matching audio/video -> preserved!
        std::fs::write(
            lec.join("Standalone_Notes.srt"),
            "1\n00:00:00,000 --> 00:00:04,000\nStandalone SRT cue.\n",
        )
        .unwrap();
        std::fs::write(
            lec.join("Standalone_Web.vtt"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:05,000\nStandalone VTT cue.\n",
        )
        .unwrap();

        let mut lib = MediaLibraryState::new(dir.clone());
        lib.tab = MediaTab::Lectures;
        lib.refresh();

        assert_eq!(
            lib.entries.len(),
            4,
            "Expected 4 entries (1 video+cc, 1 audio+cc, 2 standalone transcripts), got: {:?}",
            lib.entries
        );

        let cardio: Vec<_> = lib
            .entries
            .iter()
            .filter(|e| e.title == "Cardiology_01")
            .collect();
        assert_eq!(cardio.len(), 1, "Video + sidecars must not duplicate");
        assert_eq!(cardio[0].kind, "Video");
        assert_eq!(
            cardio[0].transcript_path.as_deref(),
            Some(lec.join("Cardiology_01.srt").as_path())
        );

        let neuro: Vec<_> = lib
            .entries
            .iter()
            .filter(|e| e.title == "Neuro_02")
            .collect();
        assert_eq!(neuro.len(), 1, "Audio + sidecar must not duplicate");
        assert_eq!(neuro[0].kind, "Audio");
        assert_eq!(
            neuro[0].transcript_path.as_deref(),
            Some(lec.join("Neuro_02.vtt").as_path())
        );

        let st_srt = lib
            .entries
            .iter()
            .find(|e| e.title == "Standalone_Notes")
            .expect("standalone .srt preserved");
        assert_eq!(st_srt.kind, "Transcript");
        assert!(st_srt.transcript_path.is_none());

        let st_vtt = lib
            .entries
            .iter()
            .find(|e| e.title == "Standalone_Web")
            .expect("standalone .vtt preserved");
        assert_eq!(st_vtt.kind, "Transcript");
        assert!(st_vtt.transcript_path.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_and_inbox_hide_cookie_case_variants_and_reader_refuses_opening_them() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_reader_inbox_cookie_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Books", "Notes", "Inbox", ".inbox_staging"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let synthetic_cookie =
            b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_READER_CANARY\n";
        std::fs::write(dir.join("Inbox/cookies.txt"), synthetic_cookie).unwrap();
        std::fs::write(dir.join("Inbox/COOKIES.TXT"), synthetic_cookie).unwrap();
        std::fs::write(dir.join("Books/youtube_cookies.txt"), synthetic_cookie).unwrap();
        std::fs::write(dir.join("Notes/owner_COOKIES.TXT"), synthetic_cookie).unwrap();
        std::fs::write(dir.join(".inbox_staging/YT_COOKIES.txt"), synthetic_cookie).unwrap();

        std::fs::write(dir.join("Books/guide.txt"), "Study summary line 1\n").unwrap();
        std::fs::write(dir.join("Notes/table.csv"), "Day,Topic\nMon,Anatomy\n").unwrap();
        std::fs::write(dir.join("Inbox/handout.pdf"), b"%PDF-1.4").unwrap();

        let mut reader = ReaderLibraryState::new(dir.clone());
        reader.refresh();
        let reader_titles: Vec<&str> = reader.entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(reader_titles, vec!["guide.txt", "table.csv"]);

        // Direct open guard must refuse cookie file without reading/printing contents
        reader.entries.push(ReaderEntry {
            title: "COOKIES.TXT".into(),
            path: dir.join("Inbox/COOKIES.TXT"),
            kind: "Text",
            size_bytes: synthetic_cookie.len() as u64,
        });
        reader.selected_idx = reader.entries.len() - 1;
        let err = reader.open_selected().unwrap_err();
        assert!(!err.contains("SYNTHETIC_READER_CANARY"));
        assert!(reader.active.is_none());

        // Normal study document still opens
        reader.selected_idx = 0;
        assert!(reader.open_selected().is_ok());
        assert!(reader.active.is_some());

        // Regular Inbox hides cookie files while keeping normal study items
        let mut inbox = InboxUiState::new(dir.clone());
        inbox.refresh();
        let staged_names: Vec<&str> = inbox.staged.iter().map(|i| i.file_name.as_str()).collect();
        assert_eq!(staged_names, vec!["handout.pdf"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebooks_uppercase_headerless_tsv_partial_csv_warning_and_quiz_validation() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_notebooks_import_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("vocab.TSV"), "First\tUno\nSecond\tDos").unwrap();
        std::fs::write(dir.join("partial.csv"), "Front,Back\n,Blank front\nMitosis,PMAT\n").unwrap();
        std::fs::write(
            dir.join("bad_v77.json"),
            r#"{"schema_version":77,"title":"Bad","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]}]}"#,
        )
        .unwrap();

        let mut nb = NotebooksLibraryState::new(dir.clone());
        nb.refresh();
        assert_eq!(nb.entries.len(), 3);

        // 1. Uppercase headerless .TSV keeps first and second cards with no false warning
        nb.selected_idx = nb.entries.iter().position(|e| e.title == "vocab").unwrap();
        let msg = nb.open_selected().unwrap();
        assert!(msg.contains("Loaded 2 flashcards"));
        assert!(nb.active_import_warning().is_none());
        match nb.active.as_ref() {
            Some(ActiveNotebook::Flashcards { cards, .. }) => {
                assert_eq!(cards.len(), 2);
                assert_eq!(cards[0].front, "First");
                assert_eq!(cards[0].back, "Uno");
                assert_eq!(cards[1].front, "Second");
                assert_eq!(cards[1].back, "Dos");
            }
            other => panic!("expected Flashcards, got {other:?}"),
        }

        // 2. partial.csv loads 1 good card and exposes a visible skipped-row warning
        nb.active = None;
        nb.selected_idx = nb.entries.iter().position(|e| e.title == "partial").unwrap();
        let pmsg = nb.open_selected().unwrap();
        assert!(pmsg.contains("1 flashcard"));
        assert!(pmsg.contains("1 row skipped"));
        let warn = nb.active_import_warning().expect("expected partial import warning");
        assert!(warn.contains("1 row skipped"));

        // 3. Invalid schema_version 77 quiz is rejected
        nb.active = None;
        nb.selected_idx = nb.entries.iter().position(|e| e.title == "bad_v77").unwrap();
        assert!(nb.open_selected().is_err());
        assert!(nb.active.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebooks_quiz_progress_persists_across_reopen_and_ignores_changed_content() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_notebooks_quiz_persist_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let quiz_path = dir.join("cardio.json");
        let quiz_v1 = r#"{
          "schema_version": 1,
          "title": "Cardio",
          "items": [
            {
              "item_id": "q1",
              "prompt": "Left AV valve?",
              "choices": [
                {"id": "a", "text": "Mitral"},
                {"id": "b", "text": "Tricuspid"}
              ],
              "correct_ids": ["a"],
              "explanation": "Mitral is the left AV valve."
            },
            {
              "item_id": "q2",
              "prompt": "Select both semilunar valves",
              "choices": [
                {"id": "a", "text": "Aortic"},
                {"id": "b", "text": "Mitral"},
                {"id": "c", "text": "Pulmonary"}
              ],
              "correct_ids": ["a", "c"]
            }
          ]
        }"#;
        std::fs::write(&quiz_path, quiz_v1).unwrap();

        let mut nb = NotebooksLibraryState::new(dir.clone());
        nb.refresh();
        assert_eq!(nb.entries.len(), 1);
        nb.selected_idx = 0;
        assert!(nb.open_selected().is_ok());

        // Miss q1 via single-select confirm
        if let Some(ActiveNotebook::Quiz { choice_idx, .. }) = nb.active.as_mut() {
            *choice_idx = 1; // Tricuspid (wrong)
        }
        let (msg, save_err) = nb.confirm_active_quiz().unwrap();
        assert_eq!(msg, "Incorrect");
        assert!(save_err.is_none());

        // Hidden .quiz_progress.json must not show up in notebook entries
        nb.refresh();
        assert_eq!(nb.entries.len(), 1);
        assert!(nb.quiz_progress_path().exists());

        // Back + reopen restores missed q1
        nb.active = None;
        let reopen_msg = nb.open_selected().unwrap();
        assert!(reopen_msg.contains("1 missed"));
        match nb.active.as_ref() {
            Some(ActiveNotebook::Quiz { state, .. }) => {
                assert_eq!(state.missed_ids, vec!["q1"]);
                assert_eq!(state.answered.get("q1"), Some(&false));
            }
            other => panic!("expected Quiz, got {other:?}"),
        }

        // Answer q1 correctly -> clears missed and persists
        let (msg_ok, save_err) = nb.confirm_active_quiz().unwrap();
        assert_eq!(msg_ok, "Correct!");
        assert!(save_err.is_none());
        nb.active = None;
        assert!(nb.open_selected().is_ok());
        match nb.active.as_ref() {
            Some(ActiveNotebook::Quiz { state, .. }) => {
                assert!(state.missed_ids.is_empty());
                assert_eq!(state.answered.get("q1"), Some(&true));
            }
            other => panic!("expected Quiz, got {other:?}"),
        }

        // Edit quiz content on disk -> progress must NOT apply to changed revision
        nb.active = None;
        let quiz_v2 = quiz_v1.replace("Left AV valve?", "Left atrioventricular valve?");
        std::fs::write(&quiz_path, quiz_v2).unwrap();
        assert!(nb.open_selected().is_ok());
        match nb.active.as_ref() {
            Some(ActiveNotebook::Quiz { state, .. }) => {
                assert!(state.answered.is_empty());
                assert!(state.missed_ids.is_empty());
            }
            other => panic!("expected Quiz, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebooks_rejects_oversized_file_and_preserves_progress_fail_closed() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_notebooks_fail_closed_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Oversized notebook file is rejected before loading into memory
        let huge_csv = vec![b'a'; MAX_NOTEBOOK_FILE_BYTES + 32];
        std::fs::write(dir.join("huge.csv"), &huge_csv).unwrap();

        let quiz_json = r#"{
          "schema_version": 1,
          "title": "Preserved Quiz",
          "items": [{
            "item_id": "q1",
            "prompt": "Prompt",
            "choices": [{"id": "a", "text": "A"}, {"id": "b", "text": "B"}],
            "correct_ids": ["a"]
          }]
        }"#;
        std::fs::write(dir.join("quiz.json"), quiz_json).unwrap();

        let mut nb = NotebooksLibraryState::new(dir.clone());
        nb.refresh();
        nb.selected_idx = nb.entries.iter().position(|e| e.title == "huge").unwrap();
        let err = nb.open_selected().unwrap_err();
        assert!(err.contains("exceeds maximum size"), "unexpected error: {err}");
        assert!(nb.active.is_none());

        // 2. Malformed / incompatible existing progress file is preserved untouched and save fails explicitly
        let prog_path = nb.quiz_progress_path();
        let corrupt = b"{corrupt progress bytes";
        std::fs::write(&prog_path, corrupt).unwrap();
        nb.selected_idx = nb.entries.iter().position(|e| e.title == "quiz").unwrap();
        let open_msg = nb.open_selected().unwrap();
        assert!(open_msg.contains("progress unavailable"));
        assert_eq!(std::fs::read(&prog_path).unwrap(), corrupt);
        let (_msg, save_err) = nb.confirm_active_quiz().unwrap();
        assert!(save_err.is_some(), "expected save error on corrupt existing progress");
        assert_eq!(std::fs::read(&prog_path).unwrap(), corrupt);

        // 3. Unreadable / non-regular existing progress path fails closed without overwriting
        std::fs::remove_file(&prog_path).unwrap();
        std::fs::create_dir(&prog_path).unwrap();
        nb.active = None;
        assert!(nb.open_selected().unwrap().contains("progress unavailable"));
        let (_msg, dir_save_err) = nb.confirm_active_quiz().unwrap();
        assert!(dir_save_err.is_some());
        assert!(prog_path.is_dir());
        std::fs::remove_dir(&prog_path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let secret = b"{\"schema_version\":1,\"next_seq\":1,\"entries\":[]}";
            std::fs::write(&prog_path, secret).unwrap();
            std::fs::set_permissions(&prog_path, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&prog_path).is_err() {
                nb.active = None;
                assert!(nb.open_selected().unwrap().contains("progress unavailable"));
                let (_msg, perm_save_err) = nb.confirm_active_quiz().unwrap();
                assert!(perm_save_err.is_some());
            }
            std::fs::set_permissions(&prog_path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read(&prog_path).unwrap(), secret);
        }

        // 4. Full progress store (64 other quizzes) fails explicitly and retains all other quizzes
        let mut full_store = QuizProgressStore::default();
        for i in 0..crate::notebooks::MAX_QUIZ_PROGRESS_ENTRIES {
            full_store
                .try_upsert(
                    format!("other_{i}.json"),
                    format!("rev_{i}"),
                    QuizSessionState::default(),
                )
                .unwrap();
        }
        full_store.save_atomic(&prog_path).unwrap();
        let before_full = std::fs::read(&prog_path).unwrap();
        nb.active = None;
        assert!(nb.open_selected().is_ok());
        let (_msg, full_save_err) = nb.confirm_active_quiz().unwrap();
        assert!(
            full_save_err.as_deref().unwrap_or("").contains("full"),
            "expected full-store error, got {full_save_err:?}"
        );
        assert_eq!(std::fs::read(&prog_path).unwrap(), before_full);
        let retained = QuizProgressStore::load(&prog_path).unwrap();
        assert_eq!(retained.entries.len(), crate::notebooks::MAX_QUIZ_PROGRESS_ENTRIES);
        assert!(retained.entries.iter().any(|e| e.source == "other_0.json"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_refresh_does_not_relist_accepted_apkg_epub_or_colpkg_files() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_inbox_apkg_relist_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let _ = crate::inbox::stage_into_inbox(&dir, "deck.apkg", "peer", b"APKG", 64 * 1024)
            .unwrap();
        let _ = crate::inbox::stage_into_inbox(&dir, "book.epub", "peer", b"EPUB", 64 * 1024)
            .unwrap();
        let _ = crate::inbox::stage_into_inbox(&dir, "backup.colpkg", "peer", b"COLPKG", 64 * 1024)
            .unwrap();

        let mut inbox = InboxUiState::new(dir.clone());
        inbox.refresh();
        let names: Vec<&str> = inbox.staged.iter().map(|i| i.file_name.as_str()).collect();
        assert_eq!(names, vec!["backup.colpkg", "book.epub", "deck.apkg"]);

        for item in inbox.staged.clone() {
            let dest = crate::inbox::accept_staged_item(&dir, &item).unwrap();
            assert_eq!(dest, dir.join("Inbox").join(&item.file_name));
        }

        // After acceptance into Inbox/, none of these Inbox-destined files may reappear.
        inbox.refresh();
        assert!(
            inbox.staged.is_empty(),
            "accepted Inbox-destined files must not reappear for acceptance: {:?}",
            inbox.staged
        );
        assert!(dir.join("Inbox/deck.apkg").exists());
        assert!(!dir.join("Inbox/deck (1).apkg").exists());
        assert!(dir.join("Inbox/book.epub").exists());
        assert!(dir.join("Inbox/backup.colpkg").exists());

        // Externally dropped PDF in Inbox/ still appears so it can be routed to Slides/.
        std::fs::write(dir.join("Inbox/slides.pdf"), b"%PDF-1.4").unwrap();
        inbox.refresh();
        let names_after: Vec<&str> = inbox.staged.iter().map(|i| i.file_name.as_str()).collect();
        assert_eq!(names_after, vec!["slides.pdf"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_video_and_lectures_show_accepted_media_mp4_and_exclude_dot_entries() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_media_video_dot_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Media/.hidden_dir")).unwrap();
        std::fs::create_dir_all(dir.join("Media/sub/.nested_hidden")).unwrap();
        std::fs::create_dir_all(dir.join("Videos/.yt_staging")).unwrap();

        let staged_vid =
            crate::inbox::stage_into_inbox(&dir, "accepted_lec.mp4", "peer", b"MP4", 64 * 1024)
                .unwrap();
        let accepted_vid = crate::inbox::accept_staged_item(&dir, &staged_vid).unwrap();
        assert_eq!(accepted_vid, dir.join("Media/accepted_lec.mp4"));

        std::fs::write(
            dir.join("Media/accepted_lec.srt"),
            "1\n00:00:00,000 --> 00:00:02,000\nAccepted video cue.\n",
        )
        .unwrap();
        std::fs::write(dir.join("Media/audio_only.mp3"), b"MP3").unwrap();
        std::fs::write(dir.join("Media/sub/nested_vid.mp4"), b"MP4").unwrap();
        std::fs::write(dir.join("Media/.hidden_file.mp4"), b"HIDDEN").unwrap();
        std::fs::write(dir.join("Media/.hidden_dir/in_hidden.mp4"), b"HIDDEN").unwrap();
        std::fs::write(
            dir.join("Media/sub/.nested_hidden/in_nested_hidden.mp4"),
            b"HIDDEN",
        )
        .unwrap();
        std::fs::write(dir.join("Videos/.yt_staging/temp_dl.mp4"), b"HIDDEN").unwrap();

        let mut lib = MediaLibraryState::new(dir.clone());

        // Video tab must show Media/*.mp4 (with sidecar) and nested non-dot videos, excluding audio and all dot paths.
        lib.tab = MediaTab::Video;
        lib.refresh();
        let video_titles: Vec<&str> = lib.entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(video_titles, vec!["accepted_lec", "nested_vid"]);
        assert_eq!(
            lib.entries[0].transcript_path.as_deref(),
            Some(dir.join("Media/accepted_lec.srt").as_path())
        );

        // Lectures tab must show accepted Media/*.mp4, audio, and nested non-dot videos, excluding all dot paths.
        lib.tab = MediaTab::Lectures;
        lib.refresh();
        let lecture_titles: Vec<&str> = lib.entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(lecture_titles, vec!["accepted_lec", "audio_only", "nested_vid"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_opens_uppercase_tsv_2001_row_csv_5002_line_txt_and_enforces_explicit_limits() {
        let dir = std::env::temp_dir().join(format!(
            "gnosis_reader_data_loss_regression_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["Books", "Notes", "Inbox"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }

        // 1. Books/table.TSV (uppercase extension must parse as tab-delimited multi-column)
        std::fs::write(
            dir.join("Books/table.TSV"),
            "Term\tMechanism\tClass\nAtropine\tM-blocker\tAnticholinergic\nPropranolol\tBeta-blocker\tSympatholytic\n",
        )
        .unwrap();

        // 2. Books/rows.csv (header + 2001 rows must retain row 2001)
        let mut rows_csv = String::from("RowNum,Value\n");
        for i in 1..=2001 {
            rows_csv.push_str(&format!("{i},VAL_{i}\n"));
        }
        std::fs::write(dir.join("Books/rows.csv"), rows_csv).unwrap();

        // 3. Notes/test.txt (5002 lines must retain line 5002)
        let mut lines_txt = String::new();
        for i in 1..=5002 {
            lines_txt.push_str(&format!("LINE_{i}\n"));
        }
        std::fs::write(dir.join("Notes/test.txt"), lines_txt).unwrap();

        // 4. Notes/paragraph.md (single long logical line)
        let long_para = format!(
            "{} FINAL_PARA_MARKER",
            "Neuroanatomy ".repeat(80)
        );
        std::fs::write(dir.join("Notes/paragraph.md"), &long_para).unwrap();

        // 5. Oversized file (> READER_MAX_FILE_BYTES) rejected before allocation
        let oversized_path = dir.join("Inbox/oversized.txt");
        let f = std::fs::File::create(&oversized_path).unwrap();
        f.set_len(READER_MAX_FILE_BYTES + 1).unwrap();
        drop(f);

        // 6. Over-line-limit file (> READER_MAX_TEXT_LINES) rejected explicitly without silent drop
        let over_lines = "\n".repeat(READER_MAX_TEXT_LINES + 1);
        std::fs::write(dir.join("Inbox/over_lines.txt"), over_lines).unwrap();

        // 7. PDF stays outside Reader (handled by Slides/Inbox as before)
        std::fs::write(dir.join("Inbox/lecture.pdf"), b"%PDF-1.4").unwrap();

        let mut reader = ReaderLibraryState::new(dir.clone());
        reader.refresh();
        assert!(reader.entries.iter().all(|e| !e.title.ends_with(".pdf")));

        // Verify table.TSV parses into 3 columns
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "table.TSV").unwrap();
        assert!(reader.open_selected().is_ok());
        match &reader.active {
            Some(ActiveReaderDoc::Table { doc, .. }) => {
                assert_eq!(doc.headers, vec!["Term", "Mechanism", "Class"]);
                assert_eq!(doc.rows.len(), 2);
                assert_eq!(doc.cell(1, 2), "Sympatholytic");
            }
            other => panic!("expected Table for table.TSV, got {other:?}"),
        }

        // Verify rows.csv retains all 2001 data rows
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "rows.csv").unwrap();
        assert!(reader.open_selected().is_ok());
        match &reader.active {
            Some(ActiveReaderDoc::Table { doc, .. }) => {
                assert_eq!(doc.rows.len(), 2001);
                assert_eq!(doc.cell(2000, 1), "VAL_2001");
            }
            other => panic!("expected Table for rows.csv, got {other:?}"),
        }

        // Verify test.txt retains all 5002 lines
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "test.txt").unwrap();
        assert!(reader.open_selected().is_ok());
        match &reader.active {
            Some(ActiveReaderDoc::Text { lines, .. }) => {
                assert_eq!(lines.len(), 5002);
                assert_eq!(lines[5001], "LINE_5002");
            }
            other => panic!("expected Text for test.txt, got {other:?}"),
        }

        // Verify paragraph.md loads intact
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "paragraph.md").unwrap();
        assert!(reader.open_selected().is_ok());
        match &reader.active {
            Some(ActiveReaderDoc::Text { lines, .. }) => {
                assert_eq!(lines.len(), 1);
                assert!(lines[0].ends_with("FINAL_PARA_MARKER"));
            }
            other => panic!("expected Text for paragraph.md, got {other:?}"),
        }

        // Verify oversized file returns explicit limit error and does not replace active doc
        reader.close_active();
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "oversized.txt").unwrap();
        let big_err = reader.open_selected().unwrap_err();
        assert!(big_err.contains("too large"), "unexpected error: {big_err}");
        assert!(reader.active.is_none());

        // Verify over-line-limit file returns explicit limit error
        reader.selected_idx = reader.entries.iter().position(|e| e.title == "over_lines.txt").unwrap();
        let lines_err = reader.open_selected().unwrap_err();
        assert!(lines_err.contains("lines max"), "unexpected error: {lines_err}");
        assert!(reader.active.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
