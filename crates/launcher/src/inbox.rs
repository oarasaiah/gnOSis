#![allow(dead_code)]
//! Single Inbox staging & import routing (§09) and 2-minute authenticated local Receive session (§11).

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxRoute {
    Slides,
    AnkiImport,
    Media,
    Notebooks,
    Reader,
    InboxOnly,
}

impl InboxRoute {
    pub fn label(self) -> &'static str {
        match self {
            InboxRoute::Slides => "Slides (PDF)",
            InboxRoute::AnkiImport => "Anki Deck Preview (.apkg)",
            InboxRoute::Media => "Media (Audio / Video / Transcript)",
            InboxRoute::Notebooks => "Notebooks (CSV / Quiz)",
            InboxRoute::Reader => "Reader (EPUB / Markdown / TXT)",
            InboxRoute::InboxOnly => "Inbox (Unclassified)",
        }
    }

    pub fn destination_subdir(self) -> &'static str {
        match self {
            InboxRoute::Slides => "Slides",
            InboxRoute::AnkiImport => "Inbox",
            InboxRoute::Media => "Media",
            InboxRoute::Notebooks => "Notebooks",
            InboxRoute::Reader => "Books",
            InboxRoute::InboxOnly => "Inbox",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StagedInboxItem {
    pub file_name: String,
    pub staged_path: PathBuf,
    pub size_bytes: u64,
    pub route: InboxRoute,
    pub sender: String,
}

/// Validates an untrusted filename from local transfer / Inbox staging (§09):
/// rejects traversal, slashes, control chars, hidden dot-names, and reserved names.
pub fn validate_inbox_filename(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 180 || trimmed.starts_with('.') {
        return Err("Invalid or hidden filename".into());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.chars().any(|c| c.is_control()) {
        return Err("Filename contains path separator or control character".into());
    }
    for c in Path::new(trimmed).components() {
        if !matches!(c, Component::Normal(_)) {
            return Err("Unsafe path component".into());
        }
    }
    Ok(trimmed.to_string())
}

/// Classifies an incoming file into its proposed §09 destination route.
pub fn classify_inbox_route(file_name: &str) -> InboxRoute {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => InboxRoute::Slides,
        "apkg" | "colpkg" => InboxRoute::AnkiImport,
        "mp4" | "mkv" | "webm" | "m4a" | "mp3" | "opus" | "ogg" | "wav" | "flac" | "srt" | "vtt" => {
            InboxRoute::Media
        }
        "csv" | "tsv" | "json" => InboxRoute::Notebooks,
        "epub" | "md" | "txt" => InboxRoute::Reader,
        _ => InboxRoute::InboxOnly,
    }
}

/// Stages bytes into a private partial file under `<root>/.inbox_staging`, rejecting oversized payloads
/// and symlinks, then atomically renames to the staged item path (§09).
pub fn stage_into_inbox(
    study_root: &Path,
    raw_name: &str,
    sender: &str,
    data: &[u8],
    max_bytes: usize,
) -> Result<StagedInboxItem, String> {
    if data.len() > max_bytes {
        return Err(format!("Transfer exceeds maximum size ({max_bytes} bytes)"));
    }
    let clean_name = validate_inbox_filename(raw_name)?;
    let staging_dir = study_root.join(".inbox_staging");
    let target = staging_dir.join(&clean_name);
    ultrax_storage::write_atomic_durable_private(&target, data)
        .map_err(|e| format!("stage inbox item: {e}"))?;
    Ok(StagedInboxItem {
        route: classify_inbox_route(&clean_name),
        file_name: clean_name,
        staged_path: target,
        size_bytes: data.len() as u64,
        sender: sender.to_string(),
    })
}

/// Accepts a staged item, moving it durably into its approved content root (with collision-safe rename).
pub fn accept_staged_item(study_root: &Path, item: &StagedInboxItem) -> Result<PathBuf, String> {
    let sm = std::fs::symlink_metadata(&item.staged_path)
        .map_err(|e| format!("stat staged file: {e}"))?;
    if sm.file_type().is_symlink() || !sm.is_file() {
        return Err("Refusing non-regular or symlink staged item".into());
    }
    let dest_dir = study_root.join(item.route.destination_subdir());
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;
    let mut dest = dest_dir.join(&item.file_name);
    if dest.exists() {
        // Collision safety: keep both instead of silent overwrite (§09)
        let stem = Path::new(&item.file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("item");
        let ext = Path::new(&item.file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        for n in 1..=999 {
            let cand = dest_dir.join(format!("{stem} ({n}){ext}"));
            if !cand.exists() {
                dest = cand;
                break;
            }
        }
    }
    std::fs::rename(&item.staged_path, &dest).map_err(|e| format!("publish staged item: {e}"))?;
    Ok(dest)
}

/// Generates a 6-digit numeric pairing code for a 2-minute Receive session (§11).
pub fn generate_pairing_code(seed: u64) -> String {
    let mixed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    format!("{:06}", (mixed >> 16) % 1_000_000)
}

/// Active Receive session metadata (§11): expires automatically after 120 seconds.
#[derive(Debug, Clone)]
pub struct ReceiveSession {
    pub pairing_code: String,
    pub bind_addr: String,
    pub expires_at: Instant,
    pub failed_attempts: u32,
}

impl ReceiveSession {
    pub fn start(bind_addr: String, seed: u64) -> Self {
        Self {
            pairing_code: generate_pairing_code(seed),
            bind_addr,
            expires_at: Instant::now() + Duration::from_secs(120),
            failed_attempts: 0,
        }
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn verify_code(&mut self, submitted: &str) -> Result<(), String> {
        if self.is_expired() {
            return Err("Receive session expired".into());
        }
        if self.failed_attempts >= 5 {
            return Err("Too many failed pairing attempts — session locked".into());
        }
        if submitted.trim() == self.pairing_code {
            Ok(())
        } else {
            self.failed_attempts += 1;
            Err("Incorrect pairing code".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_rejects_traversal_and_routes_safely_without_overwrite() {
        assert!(validate_inbox_filename("../evil.pdf").is_err());
        assert!(validate_inbox_filename(".hidden").is_err());
        assert!(validate_inbox_filename("a/b.pdf").is_err());
        assert_eq!(classify_inbox_route("lecture1.pdf"), InboxRoute::Slides);
        assert_eq!(classify_inbox_route("deck.apkg"), InboxRoute::AnkiImport);
        assert_eq!(classify_inbox_route("audio.opus"), InboxRoute::Media);
        assert_eq!(classify_inbox_route("cards.csv"), InboxRoute::Notebooks);
        assert_eq!(classify_inbox_route("book.epub"), InboxRoute::Reader);

        let dir = ultrax_storage::SafeDisposableDir::create_unique("inbox_test").unwrap();
        let item1 = stage_into_inbox(dir.path(), "notes.pdf", "laptop", b"%PDF-1.4", 1024).unwrap();
        let p1 = accept_staged_item(dir.path(), &item1).unwrap();
        assert!(p1.exists());
        // Second identical filename must NOT overwrite; keeps both
        let item2 = stage_into_inbox(dir.path(), "notes.pdf", "laptop", b"%PDF-1.7", 1024).unwrap();
        let p2 = accept_staged_item(dir.path(), &item2).unwrap();
        assert_ne!(p1, p2);
        assert_eq!(std::fs::read(&p1).unwrap(), b"%PDF-1.4");
        assert_eq!(std::fs::read(&p2).unwrap(), b"%PDF-1.7");

        // Pairing code rate limit
        let mut sess = ReceiveSession::start("10.66.0.1:8787".into(), 42);
        let good = sess.pairing_code.clone();
        assert!(sess.verify_code("000000").is_err());
        assert!(sess.verify_code(&good).is_ok());
        dir.cleanup().unwrap();
    }
}
