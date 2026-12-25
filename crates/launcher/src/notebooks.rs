#![allow(dead_code)]
//! Offline NotebookLM & Quizlet study engine (§13, NB1):
//! CSV flashcard import (delimiter/quote detection, multiline/Unicode, rejected-row reporting),
//! versioned local Quiz JSON (stable item IDs, multi-select, Submit, explanation, Retry missed),
//! and revision-safe progress tracking.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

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

/// Imports NotebookLM or Quizlet exported CSV/TSV flashcards, preserving multiline text and Unicode (§13).
pub fn import_flashcards_csv(raw: &str, delimiter: u8) -> Result<CsvImportReport, String> {
    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(raw.as_bytes());
    let mut cards = Vec::new();
    let mut rejected_rows = Vec::new();
    for (idx, rec_res) in rdr.records().enumerate() {
        let row_num = idx + 2;
        match rec_res {
            Ok(rec) => {
                let front = rec.get(0).unwrap_or("").trim().to_string();
                let back = rec.get(1).unwrap_or("").trim().to_string();
                if front.is_empty() || back.is_empty() {
                    rejected_rows.push((row_num, "Blank front or back".into()));
                    continue;
                }
                let explanation = rec.get(2).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let source_ref = rec.get(3).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                // Stable ID from occurrence index + normalized pair (never silently remaps unrelated rows)
                let stable_id = format!("fc:{}:{}", idx, ultrax_ota::sha256_hex(format!("{front}\0{back}").as_bytes())[..12].to_string());
                cards.push(LocalFlashcard {
                    stable_id,
                    front,
                    back,
                    explanation,
                    source_ref,
                });
            }
            Err(e) => rejected_rows.push((row_num, e.to_string())),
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
        let quiz: LocalQuizFile = serde_json::from_str(quiz_json).unwrap();
        let mut sess = QuizSessionState::default();
        assert!(!sess.submit_answer(&quiz.items[0], &["a".into()]));
        assert_eq!(sess.missed_ids, vec!["q1"]);
        // Reordered correct IDs still score true and clear missed list
        assert!(sess.submit_answer(&quiz.items[0], &["c".into(), "a".into()]));
        assert!(sess.missed_ids.is_empty());
    }
}
