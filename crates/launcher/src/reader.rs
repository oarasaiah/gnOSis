#![allow(dead_code)]
//! Offline Reader (Markdown/TXT/CSV/TSV) & Goodnotes/Notability incremental backup state (§17, NOTES1).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDocument {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub frozen_header: bool,
}

impl TableDocument {
    pub fn parse_delimited(raw: &str, delimiter: u8, max_rows: usize) -> Result<Self, String> {
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .flexible(true)
            .has_headers(true)
            .from_reader(raw.as_bytes());
        let headers: Vec<String> = rdr
            .headers()
            .map_err(|e| format!("parse table headers: {e}"))?
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut rows = Vec::new();
        for rec in rdr.records().take(max_rows) {
            if let Ok(r) = rec {
                rows.push(r.iter().map(|s| s.to_string()).collect());
            }
        }
        Ok(Self {
            headers,
            rows,
            frozen_header: true,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudBackupProvider {
    Dropbox,
    GoogleDrive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePdfEntry {
    pub file_id: String,
    pub path: String,
    pub revision: String,
    pub size_bytes: u64,
    pub content_hash: Option<String>,
}

/// Incremental cloud backup state machine for Goodnotes / Notability PDFs (§17, NOTES1).
/// Tracks durable cursor (Dropbox) or change token (Google Drive) so unchanged files are never redownloaded.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NotesBackupSyncState {
    pub provider: Option<CloudBackupProvider>,
    pub cursor_or_token: Option<String>,
    pub last_check_unix: Option<i64>,
    pub files: HashMap<String, RemotePdfEntry>,
}

impl NotesBackupSyncState {
    /// Applies a batch of remote PDF metadata updates and returns only the file IDs whose revision changed.
    pub fn apply_remote_delta(&mut self, incoming: Vec<RemotePdfEntry>, new_cursor: String, now_unix: i64) -> Vec<String> {
        let mut changed = Vec::new();
        for entry in incoming {
            let needs_fetch = match self.files.get(&entry.file_id) {
                Some(prev) => prev.revision != entry.revision,
                None => true,
            };
            if needs_fetch {
                changed.push(entry.file_id.clone());
            }
            self.files.insert(entry.file_id.clone(), entry);
        }
        self.cursor_or_token = Some(new_cursor);
        self.last_check_unix = Some(now_unix);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes1_incremental_delta_skips_unchanged_pdfs_and_parses_table() {
        let tbl = TableDocument::parse_delimited("Day,Topic,Room\nMon,Anatomy,101\nTue,Physio,202\n", b',', 100).unwrap();
        assert_eq!(tbl.headers.len(), 3);
        assert_eq!(tbl.rows.len(), 2);

        let mut st = NotesBackupSyncState::default();
        let batch1 = vec![RemotePdfEntry {
            file_id: "id_1".into(),
            path: "/Apps/Goodnotes/Physio.pdf".into(),
            revision: "rev_a".into(),
            size_bytes: 120_000,
            content_hash: Some("abc".into()),
        }];
        let c1 = st.apply_remote_delta(batch1.clone(), "cur_1".into(), 1_770_000_000);
        assert_eq!(c1, vec!["id_1"]);
        // Unchanged second pass returns zero redownloads (NOTES1)
        let c2 = st.apply_remote_delta(batch1, "cur_2".into(), 1_770_000_600);
        assert!(c2.is_empty());
    }
}
