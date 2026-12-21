//! Disposable two-client Anki 26.11 synchronization harness (T06, R04).
//! Strictly for local official `anki-sync-server` or authorized disposable test endpoints.

use std::fs;
use std::path::Path;
use std::time::Instant;

use anki::backend::{init_backend, Backend};
use anki::services::{BackendCollectionService, BackendSyncService};
use anki_proto::collection::OpenCollectionRequest;
use anki_proto::sync::{
    sync_collection_response::ChangesRequired, FullUploadOrDownloadRequest, SyncCollectionRequest,
    SyncLoginRequest,
};
use ultrax_anki_adapter::{StudyBackend, StudyGrade};

fn open_backend_col(col_dir: &Path) -> Result<Backend, String> {
    let b = init_backend(&[])?;
    b.open_collection(OpenCollectionRequest {
        collection_path: col_dir.join("collection.anki2").to_string_lossy().into_owned(),
        media_folder_path: col_dir.join("collection.media").to_string_lossy().into_owned(),
        media_db_path: col_dir.join("collection.media.db2").to_string_lossy().into_owned(),
    })
    .map_err(|e| format!("Backend::open_collection failed: {e:?}"))?;
    Ok(b)
}

fn sync_once(b: &Backend, endpoint: &str, user: &str, pass: &str, prefer_upload: bool) -> Result<String, String> {
    let auth = b
        .sync_login(SyncLoginRequest {
            username: user.into(),
            password: pass.into(),
            endpoint: Some(endpoint.into()),
        })
        .map_err(|e| format!("sync_login failed: {e:?}"))?;
    let resp = b
        .sync_collection(SyncCollectionRequest {
            auth: Some(auth.clone()),
            sync_media: false,
        })
        .map_err(|e| format!("sync_collection failed: {e:?}"))?;
    let req = ChangesRequired::try_from(resp.required).unwrap_or(ChangesRequired::NoChanges);
    match req {
        ChangesRequired::FullUpload | ChangesRequired::FullDownload | ChangesRequired::FullSync => {
            let upload = match req {
                ChangesRequired::FullUpload => true,
                ChangesRequired::FullDownload => false,
                _ => prefer_upload,
            };
            b.full_upload_or_download(FullUploadOrDownloadRequest {
                auth: Some(auth),
                upload,
                server_usn: None,
            })
            .map_err(|e| format!("full_upload_or_download(upload={upload}) failed: {e:?}"))?;
            Ok(if upload { "full_upload" } else { "full_download" }.into())
        }
        ChangesRequired::NormalSync => Ok("normal_sync".into()),
        ChangesRequired::NoChanges => Ok("no_changes".into()),
    }
}


/// Synchronizes a local Anki 26.11 collection directly with official AnkiWeb (when `custom_endpoint`
/// is `None` or empty) or a custom sync server. Password is used transiently and never persisted.
pub fn sync_collection_ankiweb(
    col_dir: &Path,
    username: &str,
    password: &str,
    custom_endpoint: Option<&str>,
) -> Result<String, String> {
    if username.trim().is_empty() || password.is_empty() {
        return Err("AnkiWeb username and password are required".into());
    }
    let b = open_backend_col(col_dir)?;
    let ep = custom_endpoint.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let auth = b
        .sync_login(SyncLoginRequest {
            username: username.trim().to_string(),
            password: password.to_string(),
            endpoint: ep,
        })
        .map_err(|e| format!("AnkiWeb login failed: {e:?}"))?;
    let resp = b
        .sync_collection(SyncCollectionRequest {
            auth: Some(auth.clone()),
            sync_media: true,
        })
        .map_err(|e| format!("AnkiWeb sync failed: {e:?}"))?;
    let req = ChangesRequired::try_from(resp.required).unwrap_or(ChangesRequired::NoChanges);
    let summary = match req {
        ChangesRequired::FullDownload => {
            b.full_upload_or_download(FullUploadOrDownloadRequest {
                auth: Some(auth),
                upload: false,
                server_usn: None,
            })
            .map_err(|e| format!("Full download failed: {e:?}"))?;
            "Synced (downloaded from AnkiWeb)".to_string()
        }
        ChangesRequired::FullUpload => {
            b.full_upload_or_download(FullUploadOrDownloadRequest {
                auth: Some(auth),
                upload: true,
                server_usn: None,
            })
            .map_err(|e| format!("Full upload failed: {e:?}"))?;
            "Synced (uploaded to AnkiWeb)".to_string()
        }
        ChangesRequired::FullSync => {
            // Default to downloading from AnkiWeb so existing desktop progress is preserved
            b.full_upload_or_download(FullUploadOrDownloadRequest {
                auth: Some(auth),
                upload: false,
                server_usn: None,
            })
            .map_err(|e| format!("Full sync download failed: {e:?}"))?;
            "Synced (downloaded desktop progress)".to_string()
        }
        ChangesRequired::NormalSync => "Synced with AnkiWeb".to_string(),
        ChangesRequired::NoChanges => "Already up to date".to_string(),
    };
    let _ = b.close_collection(anki_proto::collection::CloseCollectionRequest { downgrade_to_schema11: false });
    Ok(summary)
}

/// Runs a full two-client bidirectional sync test against a local official `anki-sync-server`:
/// 1. Client A creates 10 synthetic FSRS cards, reviews 3, full-uploads to server.
/// 2. Client B starts empty, full-downloads from server, verifies 10 cards & 3 reviews arrived.
/// 3. Client B reviews 2 more cards, performs incremental normal sync up to server.
/// 4. Client A performs incremental normal sync down from server, verifies all 5 reviews propagated!
pub fn run_two_client_sync_test(
    endpoint: &str,
    user: &str,
    pass: &str,
    dir_a: &Path,
    dir_b: &Path,
) -> Result<String, String> {
    let t0 = Instant::now();
    let _guard_a = ultrax_storage::SafeDisposableDir::open_or_create_marked(dir_a)?;
    let _guard_b = ultrax_storage::SafeDisposableDir::open_or_create_marked(dir_b)?;
    fs::create_dir_all(dir_a).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir_b).map_err(|e| e.to_string())?;

    let wall = 1_797_100_000i64;
    // 1. Client A seeds 10 cards + reviews 3
    {
        let mut a = StudyBackend::open(&dir_a.join("collection.anki2"), &dir_a.join("clock.ckpt"), 1)?;
        let did = a.seed_synthetic_deck("T06::SyncTest", 10)?;
        a.configure_deck_limits(did, 9999, 9999, true)?;
        for i in 0..3 {
            a.review_next_card(StudyGrade::Good, 1000, wall + i * 5, (i + 1) as u64)?;
        }
        a.close(20)?;
    }

    // Client A full-uploads
    let ba1 = open_backend_col(dir_a)?;
    let step1 = sync_once(&ba1, endpoint, user, pass, true)?;
    drop(ba1);

    // 2. Client B starts empty -> full-downloads
    let bb1 = open_backend_col(dir_b)?;
    let step2 = sync_once(&bb1, endpoint, user, pass, false)?;
    drop(bb1);

    // Verify Client B received all 10 cards (7 remaining new + 3 learning/reviewed) & reviews 2 more
    let b_counts_after_dl;
    {
        let mut b = StudyBackend::open(&dir_b.join("collection.anki2"), &dir_b.join("clock.ckpt"), 1)?;
        b_counts_after_dl = b.due_counts()?;
        if b_counts_after_dl.new_count != 7 {
            return Err(format!("Client B expected 7 new after download, got {}", b_counts_after_dl.new_count));
        }
        for i in 3..5 {
            b.review_next_card(StudyGrade::Easy, 900, wall + i * 5, (i + 1) as u64)?;
        }
        b.close(40)?;
    }

    // 3. Client B incremental sync up
    let bb2 = open_backend_col(dir_b)?;
    let step3 = sync_once(&bb2, endpoint, user, pass, true)?;
    drop(bb2);

    // 4. Client A incremental sync down & verify 5 remaining new cards (3 + 2 reviewed!)
    let ba2 = open_backend_col(dir_a)?;
    let step4 = sync_once(&ba2, endpoint, user, pass, false)?;
    drop(ba2);

    let (a_counts_final, a_audit, b_audit);
    {
        let mut a = StudyBackend::open(&dir_a.join("collection.anki2"), &dir_a.join("clock.ckpt"), 1)?;
        a_counts_final = a.due_counts()?;
        a_audit = a.inspect_revlog_and_cards()?;
        a.close(50)?;
        let b = StudyBackend::open(&dir_b.join("collection.anki2"), &dir_b.join("clock.ckpt"), 1)?;
        b_audit = b.inspect_revlog_and_cards()?;
        b.close(50)?;
    }
    if a_audit.total_revlogs != 5 || a_audit.ratings != b_audit.ratings || a_audit.card_schedules != b_audit.card_schedules {
        return Err(format!("revlog mismatch: A={:?} vs B={:?}", a_audit, b_audit));
    }
    if a_counts_final.new_count != 5 {
        return Err(format!("Client A expected 5 new after bidirectional sync, got {}", a_counts_final.new_count));
    }

    Ok(format!(
        r#"{{"mode":"t06-local-sync","status":"ok","elapsed_ms":{},"step1_a_upload":"{}","step2_b_download":"{}","step3_b_inc_sync":"{}","step4_a_inc_sync":"{}","b_new_after_dl":{},"a_new_final":{},"revlogs_matched":{},"reviewed_cards":{},"fsrs_cards":{}}}"#,
        t0.elapsed().as_millis(),
        step1,
        step2,
        step3,
        step4,
        b_counts_after_dl.new_count,
        a_counts_final.new_count,
        a_audit.total_revlogs,
        a_audit.reviewed_cards_with_reps,
        a_audit.cards_with_fsrs_data
    ))
}
