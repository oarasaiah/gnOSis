#![allow(dead_code)]
//! Offline NotebookLM & Quizlet study engine (§13, NB1):
//! CSV flashcard import (delimiter/quote detection, multiline/Unicode, rejected-row reporting),
//! versioned local Quiz JSON (stable item IDs, multi-select, Submit, explanation, Retry missed),
//! and revision-safe progress tracking.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

pub const SUPPORTED_QUIZ_SCHEMA_VERSION: u32 = 1;
pub const QUIZ_PROGRESS_SCHEMA_VERSION: u32 = 1;
pub const MAX_NOTEBOOK_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_FLASHCARD_RECORDS: usize = 4_096;
pub const MAX_FLASHCARD_RECORD_BYTES: usize = 16 * 1024;
pub const MAX_FLASHCARD_FIELDS_PER_RECORD: usize = 32;
pub const MAX_QUIZ_ITEMS: usize = 256;
pub const MAX_QUIZ_CHOICES_PER_ITEM: usize = 16;
pub const MAX_QUIZ_ID_BYTES: usize = 128;
pub const MAX_QUIZ_TITLE_BYTES: usize = 256;
pub const MAX_QUIZ_PROMPT_BYTES: usize = 4 * 1024;
pub const MAX_QUIZ_CHOICE_TEXT_BYTES: usize = 1024;
pub const MAX_QUIZ_EXPLANATION_BYTES: usize = 4 * 1024;
pub const MAX_QUIZ_PROGRESS_ENTRIES: usize = 64;
pub const MAX_QUIZ_PROGRESS_FILE_BYTES: usize = 256 * 1024;

/// Reads a regular, non-symlink UTF-8 file up to `max_bytes`, failing honestly if oversized.
pub fn read_bounded_utf8_file(
    path: &Path,
    max_bytes: usize,
    label: &str,
) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("Stat {label}: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refusing non-regular or symlink {label}"));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{label} exceeds maximum size of {max_bytes} bytes"
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("Read {label}: {e}"))?;
    let cap = (meta.len() as usize).min(max_bytes).min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read {label}: {e}"))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "{label} exceeds maximum size of {max_bytes} bytes"
        ));
    }
    String::from_utf8(buf).map_err(|_| format!("{label} is not valid UTF-8"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFlashcard {
    pub stable_id: String,
    pub front: String,
    pub back: String,
    pub explanation: Option<String>,
    pub source_ref: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CsvImportReport {
    pub cards: Vec<LocalFlashcard>,
    pub rejected_rows: Vec<(usize, String)>,
}

/// Selects CSV/TSV delimiter from file extension case-insensitively.
pub fn delimiter_for_flashcards_path(path: &Path) -> u8 {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("tsv") => b'\t',
        _ => b',',
    }
}

fn normalize_header_token(cell: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in cell.trim().chars() {
        let c = if ch == '_' || ch == '-' || ch.is_whitespace() {
            ' '
        } else {
            ch.to_ascii_lowercase()
        };
        if c == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

/// Conservatively identifies a flashcard CSV/TSV header row so headerless files never lose card 1.
fn is_flashcard_header_record(rec: &csv::StringRecord) -> bool {
    if rec.len() < 2 {
        return false;
    }
    let c0_raw = rec.get(0).unwrap_or("");
    let c1_raw = rec.get(1).unwrap_or("");
    if c0_raw.contains('\n')
        || c0_raw.contains('\r')
        || c1_raw.contains('\n')
        || c1_raw.contains('\r')
    {
        return false;
    }
    let c0 = normalize_header_token(c0_raw);
    let c1 = normalize_header_token(c1_raw);
    let front_ok = matches!(
        c0.as_str(),
        "front" | "question" | "term" | "prompt" | "card front"
    );
    let back_ok = matches!(
        c1.as_str(),
        "back" | "answer" | "definition" | "response" | "card back" | "meaning"
    );
    if !front_ok || !back_ok {
        return false;
    }
    rec.iter().skip(2).all(|extra| {
        if extra.trim().is_empty() {
            return true;
        }
        if extra.contains('\n') || extra.contains('\r') {
            return false;
        }
        let tok = normalize_header_token(extra);
        matches!(
            tok.as_str(),
            "explanation"
                | "note"
                | "notes"
                | "hint"
                | "source"
                | "source ref"
                | "reference"
                | "citation"
                | "tags"
                | "tag"
                | "extra"
                | "details"
        )
    })
}

/// Imports NotebookLM or Quizlet exported CSV/TSV flashcards, preserving multiline text and Unicode (§13).
pub fn import_flashcards_csv(raw: &str, delimiter: u8) -> Result<CsvImportReport, String> {
    if raw.len() > MAX_NOTEBOOK_FILE_BYTES {
        return Err(format!(
            "Flashcard file exceeds maximum size of {} bytes",
            MAX_NOTEBOOK_FILE_BYTES
        ));
    }
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(false)
        .from_reader(raw.as_bytes());
    let mut cards = Vec::new();
    let mut rejected_rows = Vec::new();
    let mut rec = csv::StringRecord::new();
    let mut total_records: usize = 0;
    let mut data_idx: usize = 0;
    loop {
        match rdr.read_record(&mut rec) {
            Ok(false) => break,
            Ok(true) => {
                total_records += 1;
                if total_records > MAX_FLASHCARD_RECORDS {
                    return Err(format!(
                        "Flashcard file exceeds maximum of {} records",
                        MAX_FLASHCARD_RECORDS
                    ));
                }
                let row_num = total_records;
                if rec.len() > MAX_FLASHCARD_FIELDS_PER_RECORD {
                    return Err(format!(
                        "Flashcard row {row_num} exceeds maximum of {} columns",
                        MAX_FLASHCARD_FIELDS_PER_RECORD
                    ));
                }
                let record_bytes: usize = rec.iter().map(str::len).sum();
                if record_bytes > MAX_FLASHCARD_RECORD_BYTES {
                    return Err(format!(
                        "Flashcard row {row_num} exceeds maximum record size of {} bytes",
                        MAX_FLASHCARD_RECORD_BYTES
                    ));
                }
                if total_records == 1 && is_flashcard_header_record(&rec) {
                    continue;
                }
                let front = rec.get(0).unwrap_or("").trim().to_string();
                let back = rec.get(1).unwrap_or("").trim().to_string();
                if front.is_empty() || back.is_empty() {
                    rejected_rows.push((row_num, "Blank front or back".into()));
                    data_idx += 1;
                    continue;
                }
                let explanation = rec.get(2).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let source_ref = rec.get(3).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                // Stable ID from occurrence index + normalized pair (never silently remaps unrelated rows)
                let hash = ultrax_ota::sha256_hex(format!("{front}\0{back}").as_bytes());
                let stable_id = format!("fc:{}:{}", data_idx, &hash[..12]);
                cards.push(LocalFlashcard {
                    stable_id,
                    front,
                    back,
                    explanation,
                    source_ref,
                });
                data_idx += 1;
            }
            Err(e) => {
                total_records += 1;
                if total_records > MAX_FLASHCARD_RECORDS {
                    return Err(format!(
                        "Flashcard file exceeds maximum of {} records",
                        MAX_FLASHCARD_RECORDS
                    ));
                }
                rejected_rows.push((total_records, e.to_string()));
                data_idx += 1;
            }
        }
    }
    Ok(CsvImportReport { cards, rejected_rows })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizChoice {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizItem {
    pub item_id: String,
    pub prompt: String,
    pub choices: Vec<QuizChoice>,
    pub correct_ids: Vec<String>,
    pub explanation: Option<String>,
    pub source_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalQuizFile {
    pub schema_version: u32,
    pub title: String,
    pub items: Vec<QuizItem>,
}

impl LocalQuizFile {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SUPPORTED_QUIZ_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported quiz schema_version {} (expected {})",
                self.schema_version, SUPPORTED_QUIZ_SCHEMA_VERSION
            ));
        }
        if self.title.trim().is_empty() {
            return Err("Quiz title must not be empty".into());
        }
        if self.title.len() > MAX_QUIZ_TITLE_BYTES {
            return Err(format!(
                "Quiz title exceeds maximum size of {} bytes",
                MAX_QUIZ_TITLE_BYTES
            ));
        }
        if self.items.is_empty() {
            return Err("Quiz has 0 questions".into());
        }
        if self.items.len() > MAX_QUIZ_ITEMS {
            return Err(format!(
                "Quiz exceeds maximum of {} questions",
                MAX_QUIZ_ITEMS
            ));
        }
        let mut seen_item_ids: HashSet<&str> = HashSet::with_capacity(self.items.len());
        for (idx, item) in self.items.iter().enumerate() {
            let q_num = idx + 1;
            let trimmed_item_id = item.item_id.trim();
            if trimmed_item_id.is_empty() {
                return Err(format!("Question {q_num} has empty item_id"));
            }
            if item.item_id.len() > MAX_QUIZ_ID_BYTES {
                return Err(format!(
                    "Question {q_num} item_id exceeds maximum size of {} bytes",
                    MAX_QUIZ_ID_BYTES
                ));
            }
            if !seen_item_ids.insert(trimmed_item_id) {
                return Err(format!("Duplicate quiz item_id '{}'", item.item_id));
            }
            if item.prompt.trim().is_empty() {
                return Err(format!("Question '{}' has empty prompt", item.item_id));
            }
            if item.prompt.len() > MAX_QUIZ_PROMPT_BYTES {
                return Err(format!(
                    "Question '{}' prompt exceeds maximum size of {} bytes",
                    item.item_id, MAX_QUIZ_PROMPT_BYTES
                ));
            }
            if item
                .explanation
                .as_deref()
                .map_or(false, |s| s.len() > MAX_QUIZ_EXPLANATION_BYTES)
            {
                return Err(format!(
                    "Question '{}' explanation exceeds maximum size of {} bytes",
                    item.item_id, MAX_QUIZ_EXPLANATION_BYTES
                ));
            }
            if item
                .source_ref
                .as_deref()
                .map_or(false, |s| s.len() > MAX_QUIZ_TITLE_BYTES)
            {
                return Err(format!(
                    "Question '{}' source_ref exceeds maximum size of {} bytes",
                    item.item_id, MAX_QUIZ_TITLE_BYTES
                ));
            }
            if item.choices.is_empty() {
                return Err(format!("Question '{}' has no choices", item.item_id));
            }
            if item.choices.len() > MAX_QUIZ_CHOICES_PER_ITEM {
                return Err(format!(
                    "Question '{}' exceeds maximum of {} choices",
                    item.item_id, MAX_QUIZ_CHOICES_PER_ITEM
                ));
            }
            let mut exact_choice_ids: HashSet<&str> = HashSet::with_capacity(item.choices.len());
            let mut trimmed_choice_ids: HashSet<&str> = HashSet::with_capacity(item.choices.len());
            for (c_idx, ch) in item.choices.iter().enumerate() {
                let trimmed_cid = ch.id.trim();
                if trimmed_cid.is_empty() {
                    return Err(format!(
                        "Question '{}' choice {} has empty id",
                        item.item_id,
                        c_idx + 1
                    ));
                }
                if ch.id.len() > MAX_QUIZ_ID_BYTES {
                    return Err(format!(
                        "Question '{}' choice {} id exceeds maximum size of {} bytes",
                        item.item_id,
                        c_idx + 1,
                        MAX_QUIZ_ID_BYTES
                    ));
                }
                if !exact_choice_ids.insert(ch.id.as_str())
                    || !trimmed_choice_ids.insert(trimmed_cid)
                {
                    return Err(format!(
                        "Question '{}' has duplicate choice id '{}'",
                        item.item_id, ch.id
                    ));
                }
                if ch.text.trim().is_empty() {
                    return Err(format!(
                        "Question '{}' choice '{}' has empty text",
                        item.item_id, ch.id
                    ));
                }
                if ch.text.len() > MAX_QUIZ_CHOICE_TEXT_BYTES {
                    return Err(format!(
                        "Question '{}' choice '{}' text exceeds maximum size of {} bytes",
                        item.item_id, ch.id, MAX_QUIZ_CHOICE_TEXT_BYTES
                    ));
                }
            }
            if item.correct_ids.is_empty() {
                return Err(format!("Question '{}' has no correct_ids", item.item_id));
            }
            let mut seen_correct: HashSet<&str> = HashSet::with_capacity(item.correct_ids.len());
            for cid in &item.correct_ids {
                if cid.trim().is_empty() {
                    return Err(format!("Question '{}' has empty correct_id", item.item_id));
                }
                if cid.len() > MAX_QUIZ_ID_BYTES {
                    return Err(format!(
                        "Question '{}' correct_id exceeds maximum size of {} bytes",
                        item.item_id, MAX_QUIZ_ID_BYTES
                    ));
                }
                if !seen_correct.insert(cid.as_str()) {
                    return Err(format!(
                        "Question '{}' has duplicate correct_id '{}'",
                        item.item_id, cid
                    ));
                }
                if !exact_choice_ids.contains(cid.as_str()) {
                    return Err(format!(
                        "Question '{}' references unknown correct_id '{}'",
                        item.item_id, cid
                    ));
                }
            }
        }
        Ok(())
    }
}

pub fn parse_and_validate_quiz_json(raw: &str) -> Result<LocalQuizFile, String> {
    if raw.len() > MAX_NOTEBOOK_FILE_BYTES {
        return Err(format!(
            "Quiz file exceeds maximum size of {} bytes",
            MAX_NOTEBOOK_FILE_BYTES
        ));
    }
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let quiz: LocalQuizFile =
        serde_json::from_str(clean).map_err(|e| format!("Invalid quiz JSON: {e}"))?;
    quiz.validate()?;
    Ok(quiz)
}

pub fn compute_quiz_revision(raw: &str) -> String {
    ultrax_ota::sha256_hex(raw.as_bytes())
}

pub fn quiz_source_key(notebooks_dir: &Path, quiz_path: &Path) -> String {
    if let Ok(rel) = quiz_path.strip_prefix(notebooks_dir) {
        let s = rel.to_string_lossy();
        if !s.is_empty() {
            return s.into_owned();
        }
    }
    quiz_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("quiz.json")
        .to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuizSessionState {
    pub answered: HashMap<String, bool>,
    pub missed_ids: Vec<String>,
}

impl QuizSessionState {
    /// Scores a submitted set of choice IDs against `item.correct_ids` (order-independent, multi-select safe).
    pub fn submit_answer(&mut self, item: &QuizItem, selected_ids: &[String]) -> bool {
        let expected: HashSet<&str> = item.correct_ids.iter().map(String::as_str).collect();
        let actual: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
        let ok = !expected.is_empty() && expected == actual;
        self.answered.insert(item.item_id.clone(), ok);
        if !ok && !self.missed_ids.contains(&item.item_id) {
            self.missed_ids.push(item.item_id.clone());
        } else if ok {
            self.missed_ids.retain(|id| id != &item.item_id);
        }
        ok
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuizProgressRecord {
    pub source: String,
    pub revision: String,
    pub updated_seq: u64,
    pub state: QuizSessionState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuizProgressStore {
    pub schema_version: u32,
    pub next_seq: u64,
    pub entries: Vec<QuizProgressRecord>,
}

impl Default for QuizProgressStore {
    fn default() -> Self {
        Self {
            schema_version: QUIZ_PROGRESS_SCHEMA_VERSION,
            next_seq: 1,
            entries: Vec::new(),
        }
    }
}

impl QuizProgressStore {
    /// Loads an existing quiz progress store fail-closed.
    /// Returns an empty default store ONLY when the file does not exist (`NotFound`).
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Unable to read quiz progress store: {e}")),
        }
        let raw = read_bounded_utf8_file(path, MAX_QUIZ_PROGRESS_FILE_BYTES, "quiz progress file")?;
        let store: Self =
            serde_json::from_str(&raw).map_err(|e| format!("Invalid quiz progress file: {e}"))?;
        if store.schema_version != QUIZ_PROGRESS_SCHEMA_VERSION {
            return Err(format!(
                "Incompatible quiz progress schema_version {} (expected {})",
                store.schema_version, QUIZ_PROGRESS_SCHEMA_VERSION
            ));
        }
        if store.entries.len() > MAX_QUIZ_PROGRESS_ENTRIES {
            return Err(format!(
                "Quiz progress store exceeds maximum of {} entries",
                MAX_QUIZ_PROGRESS_ENTRIES
            ));
        }
        let mut seen_sources = HashSet::with_capacity(store.entries.len());
        for entry in &store.entries {
            if entry.source.trim().is_empty()
                || entry.revision.trim().is_empty()
                || !seen_sources.insert(entry.source.as_str())
            {
                return Err("Malformed quiz progress store entries".into());
            }
        }
        Ok(store)
    }

    pub fn get_for_quiz(
        &self,
        source: &str,
        revision: &str,
        quiz: &LocalQuizFile,
    ) -> Option<QuizSessionState> {
        let rec = self
            .entries
            .iter()
            .find(|e| e.source == source && e.revision == revision)?;
        if is_valid_progress_state_for_quiz(&rec.state, quiz) {
            Some(rec.state.clone())
        } else {
            None
        }
    }

    fn allocate_next_seq(&mut self) -> u64 {
        let max_existing = self.entries.iter().map(|e| e.updated_seq).max().unwrap_or(0);
        if self.next_seq == 0 || self.next_seq <= max_existing || self.next_seq == u64::MAX {
            self.entries.sort_by(|a, b| {
                a.updated_seq
                    .cmp(&b.updated_seq)
                    .then_with(|| a.source.cmp(&b.source))
            });
            for (i, entry) in self.entries.iter_mut().enumerate() {
                entry.updated_seq = (i as u64) + 1;
            }
            let next = (self.entries.len() as u64) + 1;
            self.next_seq = next + 1;
            next
        } else {
            let seq = self.next_seq;
            self.next_seq = seq + 1;
            seq
        }
    }

    /// Inserts or updates progress for `source` without silently evicting other quizzes.
    pub fn try_upsert(
        &mut self,
        source: String,
        revision: String,
        state: QuizSessionState,
    ) -> Result<(), String> {
        if source.trim().is_empty() || revision.trim().is_empty() {
            return Err("Quiz progress source and revision must not be empty".into());
        }
        let existing_pos = self.entries.iter().position(|e| e.source == source);
        if existing_pos.is_none() && self.entries.len() >= MAX_QUIZ_PROGRESS_ENTRIES {
            return Err(format!(
                "Quiz progress store is full (max {} quizzes)",
                MAX_QUIZ_PROGRESS_ENTRIES
            ));
        }
        let seq = self.allocate_next_seq();
        if let Some(pos) = self.entries.iter().position(|e| e.source == source) {
            self.entries[pos] = QuizProgressRecord {
                source,
                revision,
                updated_seq: seq,
                state,
            };
        } else {
            self.entries.push(QuizProgressRecord {
                source,
                revision,
                updated_seq: seq,
                state,
            });
        }
        Ok(())
    }

    /// Atomically persists the store fail-closed, never evicting attempts or overwriting on overflow.
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("Refusing non-regular or symlink quiz progress path".into());
            }
        }
        if self.schema_version != QUIZ_PROGRESS_SCHEMA_VERSION {
            return Err(format!(
                "Incompatible quiz progress schema_version {} (expected {})",
                self.schema_version, QUIZ_PROGRESS_SCHEMA_VERSION
            ));
        }
        if self.entries.len() > MAX_QUIZ_PROGRESS_ENTRIES {
            return Err(format!(
                "Quiz progress store exceeds maximum of {} entries",
                MAX_QUIZ_PROGRESS_ENTRIES
            ));
        }
        let json = serde_json::to_string(self)
            .map_err(|e| format!("serialize quiz progress: {e}"))?;
        if json.len() > MAX_QUIZ_PROGRESS_FILE_BYTES {
            return Err(format!(
                "Quiz progress store exceeds maximum size of {} bytes",
                MAX_QUIZ_PROGRESS_FILE_BYTES
            ));
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        ultrax_storage::write_atomic_durable(path, json.as_bytes())
            .map_err(|e| format!("save quiz progress: {e}"))
    }
}

fn is_valid_progress_state_for_quiz(state: &QuizSessionState, quiz: &LocalQuizFile) -> bool {
    let valid_ids: HashSet<&str> = quiz.items.iter().map(|i| i.item_id.as_str()).collect();
    if !state.answered.keys().all(|k| valid_ids.contains(k.as_str())) {
        return false;
    }
    let mut seen_missed: HashSet<&str> = HashSet::with_capacity(state.missed_ids.len());
    for id in &state.missed_ids {
        if !valid_ids.contains(id.as_str()) || !seen_missed.insert(id.as_str()) {
            return false;
        }
        if state.answered.get(id) != Some(&false) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nb1_csv_flashcards_and_multiselect_quiz_work_offline() {
        let csv_data = "Front,Back,Explanation\n\"ATP\nSynthase\",\"Complex V\",\"Proton gradient\"\n\"\",\"Missing front\",\"\"\n\"Mitosis\",\"PMAT\",\"\"\n";
        let rep = import_flashcards_csv(csv_data, b',').unwrap();
        assert_eq!(rep.cards.len(), 2);
        assert_eq!(rep.rejected_rows.len(), 1);
        assert!(rep.cards[0].front.contains('\n'));

        let quiz_json = r#"{
          "schema_version": 1,
          "title": "Cardio Quiz",
          "items": [{
            "item_id": "q1",
            "prompt": "Select both atrioventricular valves",
            "choices": [
              {"id": "a", "text": "Mitral"},
              {"id": "b", "text": "Aortic"},
              {"id": "c", "text": "Tricuspid"}
            ],
            "correct_ids": ["a", "c"],
            "explanation": "Mitral and tricuspid are AV valves."
          }]
        }"#;
        let quiz = parse_and_validate_quiz_json(quiz_json).unwrap();
        let mut sess = QuizSessionState::default();
        assert!(!sess.submit_answer(&quiz.items[0], &["a".into()]));
        assert_eq!(sess.missed_ids, vec!["q1"]);
        // Reordered correct IDs still score true and clear missed list
        assert!(sess.submit_answer(&quiz.items[0], &["c".into(), "a".into()]));
        assert!(sess.missed_ids.is_empty());
    }

    #[test]
    fn headerless_tsv_preserves_first_card_and_delimiter_is_case_insensitive() {
        assert_eq!(delimiter_for_flashcards_path(Path::new("deck.tsv")), b'\t');
        assert_eq!(delimiter_for_flashcards_path(Path::new("DECK.TSV")), b'\t');
        assert_eq!(delimiter_for_flashcards_path(Path::new("Deck.Tsv")), b'\t');
        assert_eq!(delimiter_for_flashcards_path(Path::new("deck.CSV")), b',');

        let rep = import_flashcards_csv("First\tUno\nSecond\tDos", b'\t').unwrap();
        assert_eq!(rep.cards.len(), 2);
        assert!(rep.rejected_rows.is_empty());
        assert_eq!(rep.cards[0].front, "First");
        assert_eq!(rep.cards[0].back, "Uno");
        assert_eq!(rep.cards[1].front, "Second");
        assert_eq!(rep.cards[1].back, "Dos");

        // Standard headered TSV and BOM-prefixed header are skipped conservatively
        let hdr_rep = import_flashcards_csv("\u{feff}Term\tDefinition\nFirst\tUno\nSecond\tDos", b'\t').unwrap();
        assert_eq!(hdr_rep.cards.len(), 2);
        assert_eq!(hdr_rep.cards[0].front, "First");

        // Real vocab row whose col 0 happens to be "Term" must not be mistaken for a header
        let vocab_rep = import_flashcards_csv("Term,Término\nWord,Palabra\n", b',').unwrap();
        assert_eq!(vocab_rep.cards.len(), 2);
        assert_eq!(vocab_rep.cards[0].front, "Term");
        assert_eq!(vocab_rep.cards[0].back, "Término");
    }

    #[test]
    fn quiz_validation_rejects_bad_version_missing_correct_and_duplicate_or_empty_ids() {
        let cases = [
            // Unsupported schema_version
            r#"{"schema_version":77,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]}]}"#,
            // Missing/unknown correct choice ID
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":["z"]}]}"#,
            // Duplicate choice IDs
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"},{"id":"a","text":"B"}],"correct_ids":["a"]}]}"#,
            // Duplicate item IDs
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P1","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]},{"item_id":"q1","prompt":"P2","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]}]}"#,
            // Duplicate correct_ids
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":["a","a"]}]}"#,
            // Empty title
            r#"{"schema_version":1,"title":"  ","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]}]}"#,
            // Empty prompt
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":" ","choices":[{"id":"a","text":"A"}],"correct_ids":["a"]}]}"#,
            // Empty choices
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[],"correct_ids":["a"]}]}"#,
            // Empty choice text
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"  "}],"correct_ids":["a"]}]}"#,
            // Empty correct_ids
            r#"{"schema_version":1,"title":"T","items":[{"item_id":"q1","prompt":"P","choices":[{"id":"a","text":"A"}],"correct_ids":[]}]}"#,
        ];
        for raw in cases {
            assert!(
                parse_and_validate_quiz_json(raw).is_err(),
                "expected quiz validation failure for: {raw}"
            );
        }
    }

    #[test]
    fn quiz_progress_store_fails_closed_preserves_attempts_and_handles_seq_overflow() {
        let dir = std::env::temp_dir().join(format!("gnosis_quiz_prog_unit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".quiz_progress.json");

        let raw_v1 = r#"{"schema_version":1,"title":"Bio","items":[{"item_id":"q1","prompt":"P1","choices":[{"id":"a","text":"A"},{"id":"b","text":"B"}],"correct_ids":["a"]}]}"#;
        let raw_v2 = r#"{"schema_version":1,"title":"Bio","items":[{"item_id":"q1","prompt":"P1 edited","choices":[{"id":"a","text":"A"},{"id":"b","text":"B"}],"correct_ids":["a"]}]}"#;
        let quiz_v1 = parse_and_validate_quiz_json(raw_v1).unwrap();
        let quiz_v2 = parse_and_validate_quiz_json(raw_v2).unwrap();
        let rev1 = compute_quiz_revision(raw_v1);
        let rev2 = compute_quiz_revision(raw_v2);
        assert_ne!(rev1, rev2);

        let mut sess = QuizSessionState::default();
        assert!(!sess.submit_answer(&quiz_v1.items[0], &["b".into()]));
        assert_eq!(sess.missed_ids, vec!["q1"]);

        let mut store = QuizProgressStore::default();
        store.try_upsert("bio.json".into(), rev1.clone(), sess.clone()).unwrap();
        store.save_atomic(&path).unwrap();

        let loaded = QuizProgressStore::load(&path).unwrap();
        assert_eq!(loaded.get_for_quiz("bio.json", &rev1, &quiz_v1), Some(sess.clone()));
        // Never applies to changed content or a different source file
        assert_eq!(loaded.get_for_quiz("bio.json", &rev2, &quiz_v2), None);
        assert_eq!(loaded.get_for_quiz("other.json", &rev1, &quiz_v1), None);

        // Full store (64 entries): rejects 65th quiz explicitly without evicting prior attempts,
        // while still allowing updates to an existing tracked quiz.
        let mut full = QuizProgressStore::default();
        for i in 0..MAX_QUIZ_PROGRESS_ENTRIES {
            full.try_upsert(format!("q_{i}.json"), format!("rev_{i}"), sess.clone()).unwrap();
        }
        full.save_atomic(&path).unwrap();
        let before_full_bytes = std::fs::read(&path).unwrap();
        assert!(full.try_upsert("q_overflow.json".into(), "rev_x".into(), sess.clone()).is_err());
        assert_eq!(full.entries.len(), MAX_QUIZ_PROGRESS_ENTRIES);
        assert!(full.entries.iter().any(|e| e.source == "q_0.json"));
        assert_eq!(std::fs::read(&path).unwrap(), before_full_bytes);
        // Updating existing entry in full store still succeeds
        full.try_upsert("q_0.json".into(), "rev_0_new".into(), QuizSessionState::default()).unwrap();
        full.save_atomic(&path).unwrap();
        let reloaded = QuizProgressStore::load(&path).unwrap();
        assert_eq!(reloaded.entries.len(), MAX_QUIZ_PROGRESS_ENTRIES);
        assert!(reloaded.entries.iter().any(|e| e.source == "q_0.json" && e.revision == "rev_0_new"));

        // Oversized save fails explicitly and preserves original file untouched
        let before_oversize = std::fs::read(&path).unwrap();
        let mut big_state = QuizSessionState::default();
        for i in 0..3_000 {
            let id = format!("item_{i:04}_{}", "x".repeat(80));
            big_state.answered.insert(id.clone(), false);
            big_state.missed_ids.push(id);
        }
        let mut oversized_store = QuizProgressStore::default();
        oversized_store
            .try_upsert("huge.json".into(), "rev_huge".into(), big_state)
            .unwrap();
        assert!(oversized_store.save_atomic(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before_oversize);

        // Invalid JSON, unrecognized fields, incompatible schema_version, and oversized existing file
        // all fail load() explicitly without silently falling back to Default
        let bad_payloads: [&[u8]; 3] = [
            b"{not json",
            br#"{"schema_version":1,"next_seq":1,"entries":[],"extra":true}"#,
            br#"{"schema_version":99,"next_seq":1,"entries":[]}"#,
        ];
        for bad_payload in bad_payloads {
            std::fs::write(&path, bad_payload).unwrap();
            assert!(QuizProgressStore::load(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bad_payload);
        }
        let huge_existing = vec![b' '; MAX_QUIZ_PROGRESS_FILE_BYTES + 16];
        std::fs::write(&path, &huge_existing).unwrap();
        assert!(QuizProgressStore::load(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), huge_existing);

        // Sequence overflow compacts cleanly while preserving relative order
        let mut seq_store = QuizProgressStore {
            schema_version: QUIZ_PROGRESS_SCHEMA_VERSION,
            next_seq: u64::MAX,
            entries: vec![
                QuizProgressRecord {
                    source: "first.json".into(),
                    revision: "r1".into(),
                    updated_seq: u64::MAX - 1,
                    state: sess.clone(),
                },
                QuizProgressRecord {
                    source: "second.json".into(),
                    revision: "r2".into(),
                    updated_seq: u64::MAX,
                    state: sess.clone(),
                },
            ],
        };
        seq_store.try_upsert("third.json".into(), "r3".into(), sess).unwrap();
        let s1 = seq_store.entries.iter().find(|e| e.source == "first.json").unwrap().updated_seq;
        let s2 = seq_store.entries.iter().find(|e| e.source == "second.json").unwrap().updated_seq;
        let s3 = seq_store.entries.iter().find(|e| e.source == "third.json").unwrap().updated_seq;
        assert!(s1 < s2 && s2 < s3);
        assert!(seq_store.next_seq > s3 && seq_store.next_seq < u64::MAX);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notebook_import_rejects_oversized_inputs_records_columns_and_quiz_limits() {
        // 1. Flashcard record cap (including malformed/blank rows)
        let too_many_blanks = ",\n".repeat(MAX_FLASHCARD_RECORDS + 1);
        assert!(import_flashcards_csv(&too_many_blanks, b',').is_err());

        // 2. Flashcard single oversized record & excessive column count
        let huge_row = format!("Front,{}\n", "a".repeat(MAX_FLASHCARD_RECORD_BYTES + 1));
        assert!(import_flashcards_csv(&huge_row, b',').is_err());
        let too_many_cols = format!("{}\n", vec!["x"; MAX_FLASHCARD_FIELDS_PER_RECORD + 1].join(","));
        assert!(import_flashcards_csv(&too_many_cols, b',').is_err());

        // 3. Quiz limits: too many questions, too many choices, oversized item/choice ID
        let many_items: Vec<QuizItem> = (0..=MAX_QUIZ_ITEMS)
            .map(|i| QuizItem {
                item_id: format!("q{i}"),
                prompt: "P".into(),
                choices: vec![QuizChoice { id: "a".into(), text: "A".into() }],
                correct_ids: vec!["a".into()],
                explanation: None,
                source_ref: None,
            })
            .collect();
        assert!(LocalQuizFile {
            schema_version: 1,
            title: "Too many".into(),
            items: many_items,
        }
        .validate()
        .is_err());

        let many_choices: Vec<QuizChoice> = (0..=MAX_QUIZ_CHOICES_PER_ITEM)
            .map(|i| QuizChoice { id: format!("c{i}"), text: format!("Choice {i}") })
            .collect();
        assert!(LocalQuizFile {
            schema_version: 1,
            title: "Too many choices".into(),
            items: vec![QuizItem {
                item_id: "q1".into(),
                prompt: "P".into(),
                choices: many_choices,
                correct_ids: vec!["c0".into()],
                explanation: None,
                source_ref: None,
            }],
        }
        .validate()
        .is_err());

        let long_id = "i".repeat(MAX_QUIZ_ID_BYTES + 1);
        assert!(LocalQuizFile {
            schema_version: 1,
            title: "Long ID".into(),
            items: vec![QuizItem {
                item_id: long_id.clone(),
                prompt: "P".into(),
                choices: vec![QuizChoice { id: "a".into(), text: "A".into() }],
                correct_ids: vec!["a".into()],
                explanation: None,
                source_ref: None,
            }],
        }
        .validate()
        .is_err());
        assert!(LocalQuizFile {
            schema_version: 1,
            title: "Long choice ID".into(),
            items: vec![QuizItem {
                item_id: "q1".into(),
                prompt: "P".into(),
                choices: vec![QuizChoice { id: long_id.clone(), text: "A".into() }],
                correct_ids: vec![long_id],
                explanation: None,
                source_ref: None,
            }],
        }
        .validate()
        .is_err());
    }
}
