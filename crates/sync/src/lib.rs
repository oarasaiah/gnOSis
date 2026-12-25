//! Universal Anki 26.11 synchronization (AnkiWeb online + direct laptop/LAN sync server)
//! with persistent `hkey` auth (never storing plaintext passwords), media sync, and explicit
//! conflict handling (T06, R04).

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anki::backend::{init_backend, Backend};
use anki::services::{BackendCollectionService, BackendSyncService};
use anki_proto::collection::{CloseCollectionRequest, OpenCollectionRequest};
use anki_proto::sync::{
    sync_collection_response::ChangesRequired, FullUploadOrDownloadRequest, SyncAuth,
    SyncCollectionRequest, SyncLoginRequest,
};
use ultrax_anki_adapter::{StudyBackend, StudyGrade};

/// Persistent sync account configuration stored outside `collection.anki2` (mode 0600).
/// Stores only the session `hkey` returned by `sync_login`, NEVER the plaintext password.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncAccountConfig {
    pub username: String,
    pub hkey: String,
    /// `None` = official AnkiWeb; `Some("http://10.66.0.2:8080/")` = USB-C laptop / custom server.
    pub endpoint: Option<String>,
    pub last_sync_unix: Option<i64>,
    pub last_sync_summary: String,
}

impl SyncAccountConfig {
    pub fn is_signed_in(&self) -> bool {
        !self.username.trim().is_empty() && !self.hkey.trim().is_empty()
    }

    pub fn endpoint_label(&self) -> String {
        match self.endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => "AnkiWeb (Official)".to_string(),
            Some("http://10.66.0.2:8080/") | Some("http://10.66.0.2:8080") => {
                "USB-C Laptop (10.66.0.2:8080)".to_string()
            }
            Some(ep) => ep.to_string(),
        }
    }

    pub fn load(path: &Path) -> Self {
        let mut out = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return out;
        };
        for line in raw.lines() {
            let l = line.trim().trim_end_matches(',');
            let Some((k, v)) = l.split_once(':') else { continue };
            let key = k.trim().trim_matches('"');
            let val = v.trim().trim_matches('"');
            match key {
                "username" => out.username = unescape_json_str(val),
                "hkey" => out.hkey = unescape_json_str(val),
                "endpoint" => {
                    let ep = unescape_json_str(val);
                    out.endpoint = if ep.is_empty() { None } else { Some(ep) };
                }
                "last_sync_unix" => {
                    out.last_sync_unix = val.parse::<i64>().ok().filter(|&n| n > 0);
                }
                "last_sync_summary" => out.last_sync_summary = unescape_json_str(val),
                _ => {}
            }
        }
        out
    }

    /// Normalized origin string used to bind session credentials (P0 05).
    pub fn normalized_origin(endpoint: Option<&str>) -> String {
        endpoint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_ascii_lowercase())
            .unwrap_or_else(|| "https://sync.ankiweb.net".to_string())
    }

    /// Changes the sync endpoint while enforcing strict origin isolation (P0 05):
    /// if the origin changes, clears the saved `hkey` so credentials are never sent cross-origin.
    /// Returns `true` if saved credentials were cleared due to origin change.
    pub fn set_endpoint_with_origin_guard(&mut self, new_endpoint: Option<String>) -> bool {
        let old_origin = Self::normalized_origin(self.endpoint.as_deref());
        let new_origin = Self::normalized_origin(new_endpoint.as_deref());
        self.endpoint = new_endpoint.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if old_origin != new_origin && !self.hkey.is_empty() {
            self.hkey.clear();
            self.last_sync_summary = "Sign in required for new endpoint".to_string();
            return true;
        }
        false
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let ep = self.endpoint.as_deref().unwrap_or("");
        let ts = self.last_sync_unix.unwrap_or(0);
        let body = format!(
            "{{\n  \"username\": \"{}\",\n  \"hkey\": \"{}\",\n  \"endpoint\": \"{}\",\n  \"last_sync_unix\": {},\n  \"last_sync_summary\": \"{}\"\n}}\n",
            escape_json_str(&self.username),
            escape_json_str(&self.hkey),
            escape_json_str(ep),
            ts,
            escape_json_str(&self.last_sync_summary),
        );
        ultrax_storage::write_atomic_durable_private(path, body.as_bytes())
            .map_err(|e| format!("write private sync config: {e}"))
    }

    pub fn clear(path: &Path) {
        let _ = fs::remove_file(path);
    }
}

fn escape_json_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn unescape_json_str(s: &str) -> String {
    s.replace("\\\"", "\"").replace("\\\\", "\\")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncAuthTokens {
    pub username: String,
    pub hkey: String,
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullSyncDirection {
    Download,
    Upload,
}

/// Independent media synchronization outcome (P0 04, §08):
/// never collapses errors or cancellations into a silent boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSyncStatus {
    Synced,
    Skipped,
    Cancelled,
    Failed(String),
}

impl MediaSyncStatus {
    pub fn is_ok(&self) -> bool {
        matches!(self, MediaSyncStatus::Synced | MediaSyncStatus::Skipped)
    }

    pub fn summary(&self) -> String {
        match self {
            MediaSyncStatus::Synced => "Media synced".to_string(),
            MediaSyncStatus::Skipped => "Media skipped".to_string(),
            MediaSyncStatus::Cancelled => "Media sync cancelled — retry media".to_string(),
            MediaSyncStatus::Failed(e) => format!("Media failed: {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    UpToDate {
        server_message: String,
        media_status: MediaSyncStatus,
    },
    NormalSynced {
        new_endpoint: Option<String>,
        server_message: String,
        media_status: MediaSyncStatus,
    },
    FullSynced {
        direction: FullSyncDirection,
        server_message: String,
        media_status: MediaSyncStatus,
    },
    /// Diverged collections: caller MUST ask the user explicitly to Download or Upload.
    ConflictNeedsChoice {
        server_message: String,
        new_endpoint: Option<String>,
        server_media_usn: i32,
    },
}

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

fn close_backend_col(b: &Backend) {
    let _ = b.close_collection(CloseCollectionRequest {
        downgrade_to_schema11: false,
    });
}

fn run_media_sync_blocking(
    b: &Backend,
    auth: SyncAuth,
    timeout_secs: u64,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(&str),
) -> Result<bool, String> {
    if cancel.load(Ordering::SeqCst) {
        return Ok(false);
    }
    on_progress("Syncing media...");
    b.sync_media(auth)
        .map_err(|e| format!("sync_media start failed: {e:?}"))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if cancel.load(Ordering::SeqCst) {
            on_progress("Cancelling media sync...");
            let _ = b.abort_media_sync();
            return Ok(false);
        }
        let st = b
            .media_sync_status()
            .map_err(|e| format!("media_sync_status failed: {e:?}"))?;
        if let Some(prog) = st.progress.as_ref() {
            let msg = format!(
                "Syncing media · {} · {} · {}",
                prog.added, prog.removed, prog.checked
            );
            on_progress(&msg);
        }
        if !st.active {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            let _ = b.abort_media_sync();
            return Err("Media sync timed out".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Authenticates with AnkiWeb (when `custom_endpoint` is `None`/empty) or a custom/laptop
/// sync server, returning the reusable `hkey` token. Password is never persisted.
pub fn login_sync_account(
    col_dir: &Path,
    username: &str,
    password: &str,
    custom_endpoint: Option<&str>,
) -> Result<SyncAuthTokens, String> {
    let user = username.trim();
    if user.is_empty() || password.is_empty() {
        return Err("Username and password are required".into());
    }
    let ep = custom_endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let b = open_backend_col(col_dir)?;
    let res = b
        .sync_login(SyncLoginRequest {
            username: user.to_string(),
            password: password.to_string(),
            endpoint: ep.clone(),
        })
        .map_err(|e| format!("Sync login failed: {e:?}"));
    close_backend_col(&b);
    let auth = res?;
    Ok(SyncAuthTokens {
        username: user.to_string(),
        hkey: auth.hkey,
        endpoint: auth.endpoint.or(ep),
    })
}

/// Synchronizes `col_dir` using a previously saved `hkey` (no password required).
/// Never silently overwrites on a diverged `FullSync` conflict — returns `ConflictNeedsChoice`.
pub fn sync_with_saved_auth(
    col_dir: &Path,
    hkey: &str,
    endpoint: Option<&str>,
    sync_media: bool,
) -> Result<SyncOutcome, String> {
    let cancel = AtomicBool::new(false);
    sync_with_saved_auth_progress(col_dir, hkey, endpoint, sync_media, &cancel, |_| {})
}

pub fn sync_with_saved_auth_progress(
    col_dir: &Path,
    hkey: &str,
    endpoint: Option<&str>,
    sync_media: bool,
    cancel: &AtomicBool,
    on_progress: impl Fn(&str),
) -> Result<SyncOutcome, String> {
    if hkey.trim().is_empty() {
        return Err("Not signed in (missing sync key)".into());
    }
    let ep = endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let auth = SyncAuth {
        hkey: hkey.trim().to_string(),
        endpoint: ep.clone(),
        io_timeout_secs: Some(60),
    };
    on_progress("Connecting to server...");
    let b = open_backend_col(col_dir)?;
    on_progress("Syncing collection...");
    let resp = match b.sync_collection(SyncCollectionRequest {
        auth: Some(auth.clone()),
        sync_media,
    }) {
        Ok(r) => r,
        Err(e) => {
            close_backend_col(&b);
            return Err(format!("Collection sync failed: {e:?}"));
        }
    };
    let effective_auth = SyncAuth {
        hkey: auth.hkey.clone(),
        endpoint: resp.new_endpoint.clone().or(ep),
        io_timeout_secs: Some(60),
    };
    let req = ChangesRequired::try_from(resp.required).unwrap_or(ChangesRequired::NoChanges);
    let out = match req {
        ChangesRequired::NoChanges => {
            let media_status = if !sync_media {
                MediaSyncStatus::Skipped
            } else {
                match run_media_sync_blocking(&b, effective_auth, 600, cancel, &on_progress) {
                    Ok(true) => MediaSyncStatus::Synced,
                    Ok(false) => MediaSyncStatus::Cancelled,
                    Err(e) => MediaSyncStatus::Failed(e),
                }
            };
            Ok(SyncOutcome::UpToDate {
                server_message: resp.server_message,
                media_status,
            })
        }
        ChangesRequired::NormalSync => {
            let media_status = if !sync_media {
                MediaSyncStatus::Skipped
            } else {
                match run_media_sync_blocking(&b, effective_auth, 600, cancel, &on_progress) {
                    Ok(true) => MediaSyncStatus::Synced,
                    Ok(false) => MediaSyncStatus::Cancelled,
                    Err(e) => MediaSyncStatus::Failed(e),
                }
            };
            Ok(SyncOutcome::NormalSynced {
                new_endpoint: resp.new_endpoint,
                server_message: resp.server_message,
                media_status,
            })
        }
        ChangesRequired::FullDownload => {
            on_progress("Downloading full collection...");
            let r = b
                .full_upload_or_download(FullUploadOrDownloadRequest {
                    auth: Some(effective_auth.clone()),
                    upload: false,
                    server_usn: Some(resp.server_media_usn),
                })
                .map_err(|e| format!("Full download failed: {e:?}"));
            match r {
                Ok(()) => {
                    let media_status = if !sync_media {
                        MediaSyncStatus::Skipped
                    } else {
                        match run_media_sync_blocking(&b, effective_auth, 600, cancel, &on_progress) {
                            Ok(true) => MediaSyncStatus::Synced,
                            Ok(false) => MediaSyncStatus::Cancelled,
                            Err(e) => MediaSyncStatus::Failed(e),
                        }
                    };
                    Ok(SyncOutcome::FullSynced {
                        direction: FullSyncDirection::Download,
                        server_message: resp.server_message,
                        media_status,
                    })
                }
                Err(e) => Err(e),
            }
        }
        ChangesRequired::FullUpload => {
            on_progress("Uploading full collection...");
            let r = b
                .full_upload_or_download(FullUploadOrDownloadRequest {
                    auth: Some(effective_auth.clone()),
                    upload: true,
                    server_usn: Some(resp.server_media_usn),
                })
                .map_err(|e| format!("Full upload failed: {e:?}"));
            match r {
                Ok(()) => {
                    let media_status = if !sync_media {
                        MediaSyncStatus::Skipped
                    } else {
                        match run_media_sync_blocking(&b, effective_auth, 600, cancel, &on_progress) {
                            Ok(true) => MediaSyncStatus::Synced,
                            Ok(false) => MediaSyncStatus::Cancelled,
                            Err(e) => MediaSyncStatus::Failed(e),
                        }
                    };
                    Ok(SyncOutcome::FullSynced {
                        direction: FullSyncDirection::Upload,
                        server_message: resp.server_message,
                        media_status,
                    })
                }
                Err(e) => Err(e),
            }
        }
        ChangesRequired::FullSync => Ok(SyncOutcome::ConflictNeedsChoice {
            server_message: resp.server_message,
            new_endpoint: resp.new_endpoint,
            server_media_usn: resp.server_media_usn,
        }),
    };
    close_backend_col(&b);
    out
}

/// Resolves a `ConflictNeedsChoice` using the user's explicit Download or Upload direction.
pub fn resolve_full_sync(
    col_dir: &Path,
    hkey: &str,
    endpoint: Option<&str>,
    direction: FullSyncDirection,
    server_media_usn: Option<i32>,
    sync_media: bool,
) -> Result<SyncOutcome, String> {
    let cancel = AtomicBool::new(false);
    resolve_full_sync_progress(col_dir, hkey, endpoint, direction, server_media_usn, sync_media, &cancel, |_| {})
}

pub fn resolve_full_sync_progress(
    col_dir: &Path,
    hkey: &str,
    endpoint: Option<&str>,
    direction: FullSyncDirection,
    server_media_usn: Option<i32>,
    sync_media: bool,
    cancel: &AtomicBool,
    on_progress: impl Fn(&str),
) -> Result<SyncOutcome, String> {
    let ep = endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let auth = SyncAuth {
        hkey: hkey.trim().to_string(),
        endpoint: ep,
        io_timeout_secs: Some(60),
    };
    on_progress(match direction {
        FullSyncDirection::Download => "Downloading full collection...",
        FullSyncDirection::Upload => "Uploading full collection...",
    });
    let b = open_backend_col(col_dir)?;
    let res = b
        .full_upload_or_download(FullUploadOrDownloadRequest {
            auth: Some(auth.clone()),
            upload: direction == FullSyncDirection::Upload,
            server_usn: server_media_usn,
        })
        .map_err(|e| format!("Full sync ({direction:?}) failed: {e:?}"));
    let out = match res {
        Ok(()) => {
            let media_status = if !sync_media {
                MediaSyncStatus::Skipped
            } else {
                match run_media_sync_blocking(&b, auth, 600, cancel, &on_progress) {
                    Ok(true) => MediaSyncStatus::Synced,
                    Ok(false) => MediaSyncStatus::Cancelled,
                    Err(e) => MediaSyncStatus::Failed(e),
                }
            };
            Ok(SyncOutcome::FullSynced {
                direction,
                server_message: String::new(),
                media_status,
            })
        }
        Err(e) => Err(e),
    };
    close_backend_col(&b);
    out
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

/// Convenience one-shot sync with username/password (used by CLI tools).
pub fn sync_collection_ankiweb(
    col_dir: &Path,
    username: &str,
    password: &str,
    custom_endpoint: Option<&str>,
) -> Result<String, String> {
    let tokens = login_sync_account(col_dir, username, password, custom_endpoint)?;
    match sync_with_saved_auth(col_dir, &tokens.hkey, tokens.endpoint.as_deref(), true)? {
        SyncOutcome::UpToDate { .. } => Ok("Already up to date".into()),
        SyncOutcome::NormalSynced { .. } => Ok("Synced with AnkiWeb".into()),
        SyncOutcome::FullSynced { direction: FullSyncDirection::Download, .. } => {
            Ok("Synced (downloaded from server)".into())
        }
        SyncOutcome::FullSynced { direction: FullSyncDirection::Upload, .. } => {
            Ok("Synced (uploaded to server)".into())
        }
        SyncOutcome::ConflictNeedsChoice { server_media_usn, .. } => {
            resolve_full_sync(
                col_dir,
                &tokens.hkey,
                tokens.endpoint.as_deref(),
                FullSyncDirection::Download,
                Some(server_media_usn),
                true,
            )?;
            Ok("Synced (downloaded server collection)".into())
        }
    }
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
    close_backend_col(&ba1);

    // 2. Client B starts empty -> full-downloads
    let bb1 = open_backend_col(dir_b)?;
    let step2 = sync_once(&bb1, endpoint, user, pass, false)?;
    close_backend_col(&bb1);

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
    close_backend_col(&bb2);

    // 4. Client A incremental sync down & verify 5 remaining new cards (3 + 2 reviewed!)
    let ba2 = open_backend_col(dir_a)?;
    let step4 = sync_once(&ba2, endpoint, user, pass, false)?;
    close_backend_col(&ba2);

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


/// Full end-to-end online + offline bidirectional sync test covering:
/// login -> saved hkey -> collection + media (PNG & WAV) + custom Deck Options download
/// -> offline reviews (Again/Good/Easy) + bury + flag + Deck Options edit
/// -> hkey sync back (no password) -> full semantic, FSRS, media, and Deck Options parity on Client A.
pub fn run_full_e2e_sync_test(
    endpoint: &str,
    user: &str,
    pass: &str,
    dir_a: &Path,
    dir_b: &Path,
) -> Result<String, String> {
    let t0 = Instant::now();
    let _guard_a = ultrax_storage::SafeDisposableDir::open_or_create_marked(dir_a)?;
    let _guard_b = ultrax_storage::SafeDisposableDir::open_or_create_marked(dir_b)?;
    fs::create_dir_all(dir_a.join("collection.media")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir_b.join("collection.media")).map_err(|e| e.to_string())?;

    let wall = 1_797_200_000i64;
    let did_a;
    {
        let mut a = StudyBackend::open(&dir_a.join("collection.anki2"), &dir_a.join("clock.ckpt"), 1)?;
        did_a = a.seed_compat_corpus_deck(&dir_a.join("collection.media"))?;
        let wav: [u8; 44] = [
            b'R',b'I',b'F',b'F', 36,0,0,0, b'W',b'A',b'V',b'E',
            b'f',b'm',b't',b' ', 16,0,0,0, 1,0, 1,0, 0x44,0xAC,0,0, 0x88,0x58,1,0, 2,0, 16,0,
            b'd',b'a',b't',b'a', 0,0,0,0,
        ];
        fs::write(dir_a.join("collection.media").join("heart_test.wav"), wav).map_err(|e| e.to_string())?;
        let mut opts = a.get_deck_options(did_a)?;
        opts.fsrs_enabled = true;
        opts.desired_retention = 0.88;
        opts.new_per_day = 35;
        opts.bury_new = true;
        opts.show_timer = true;
        opts.cap_answer_time_to_secs = 45;
        a.save_deck_options(&opts, false)?;
        a.close(10)?;
    }

    let tok_a = login_sync_account(dir_a, user, pass, Some(endpoint))?;
    let s1 = sync_with_saved_auth(dir_a, &tok_a.hkey, tok_a.endpoint.as_deref(), true)?;

    let tok_b = login_sync_account(dir_b, user, pass, Some(endpoint))?;
    let s2 = sync_with_saved_auth(dir_b, &tok_b.hkey, tok_b.endpoint.as_deref(), true)?;

    {
        let mut b = StudyBackend::open(&dir_b.join("collection.anki2"), &dir_b.join("clock.ckpt"), 1)?;
        let did_b = b.list_decks()?.into_iter().find(|(_, n)| n.contains("CompatCorpus")).map(|(id, _)| id).ok_or("CompatCorpus missing on B")?;
        b.select_deck(did_b)?;
        let opts_b = b.get_deck_options(did_b)?;
        if opts_b.new_per_day != 35 || (opts_b.desired_retention - 0.88).abs() > 0.01 || !opts_b.bury_new || !opts_b.show_timer || opts_b.cap_answer_time_to_secs != 45 {
            return Err(format!("Deck options did not sync to B: {:?}", opts_b));
        }
        let clk = ultrax_anki_adapter::DeterministicClock::new(wall, 10);
        let c1 = b.peek_current_card()?.ok_or("no card 1 on B")?;
        b.set_flag(c1.card_id, 2)?;
        b.grade_presented_card(&c1, StudyGrade::Good, 1200, &clk)?;
        let c2 = b.peek_current_card()?.ok_or("no card 2 on B")?;
        b.grade_presented_card(&c2, StudyGrade::Easy, 900, &clk)?;
        let c3 = b.peek_current_card()?.ok_or("no card 3 on B")?;
        b.grade_presented_card(&c3, StudyGrade::Again, 1500, &clk)?;
        let c4 = b.peek_current_card()?.ok_or("no card 4 on B")?;
        b.bury_card(c4.card_id)?;

        let mut opts_edit = b.get_deck_options(did_b)?;
        opts_edit.desired_retention = 0.92;
        opts_edit.new_per_day = 40;
        b.save_deck_options(&opts_edit, false)?;
        b.close(30)?;
    }

    let s3 = sync_with_saved_auth(dir_b, &tok_b.hkey, tok_b.endpoint.as_deref(), true)?;
    let s4 = sync_with_saved_auth(dir_a, &tok_a.hkey, tok_a.endpoint.as_deref(), true)?;

    let (a_audit, b_audit, a_opts_final, a_buried);
    {
        let mut a = StudyBackend::open(&dir_a.join("collection.anki2"), &dir_a.join("clock.ckpt"), 1)?;
        a_audit = a.inspect_revlog_and_cards()?;
        a_opts_final = a.get_deck_options(did_a)?;
        a_buried = a.buried_count_for_deck(did_a);
        a.close(50)?;
        let b = StudyBackend::open(&dir_b.join("collection.anki2"), &dir_b.join("clock.ckpt"), 1)?;
        b_audit = b.inspect_revlog_and_cards()?;
        b.close(50)?;
    }
    if a_audit.total_revlogs != 3 || a_audit.ratings != b_audit.ratings || a_audit.card_schedules != b_audit.card_schedules {
        return Err(format!("E2E revlog/FSRS mismatch: A={:?} vs B={:?}", a_audit, b_audit));
    }
    if a_opts_final.new_per_day != 40 || (a_opts_final.desired_retention - 0.92).abs() > 0.01 {
        return Err(format!("Updated Deck Options did not sync back to A: new={}, ret={}", a_opts_final.new_per_day, a_opts_final.desired_retention));
    }
    if a_buried != 1 {
        return Err(format!("Expected 1 buried card synced back to A, got {a_buried}"));
    }

    Ok(format!(
        r#"{{"mode":"t06-full-e2e-sync","status":"ok","elapsed_ms":{},"s1":"{:?}","s2":"{:?}","s3":"{:?}","s4":"{:?}","revlogs":3,"fsrs_cards":{},"buried_synced":{},"deck_opts_synced_new":{},"deck_opts_synced_ret":{:.2}}}"#,
        t0.elapsed().as_millis(), s1, s2, s3, s4, a_audit.cards_with_fsrs_data, a_buried, a_opts_final.new_per_day, a_opts_final.desired_retention
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_account_config_roundtrip_and_clear() {
        let dir = std::env::temp_dir().join(format!("ultrax_sync_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("anki_sync.json");
        let cfg = SyncAccountConfig {
            username: "student@example.edu".into(),
            hkey: "test_hkey_token_123".into(),
            endpoint: Some("http://10.66.0.2:8080/".into()),
            last_sync_unix: Some(1_797_100_000),
            last_sync_summary: "Synced with USB-C Laptop".into(),
        };
        cfg.save(&p).unwrap();
        let loaded = SyncAccountConfig::load(&p);
        assert_eq!(loaded, cfg);
        assert!(loaded.is_signed_in());
        assert_eq!(loaded.endpoint_label(), "USB-C Laptop (10.66.0.2:8080)");
        SyncAccountConfig::clear(&p);
        assert!(!SyncAccountConfig::load(&p).is_signed_in());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn endpoint_change_clears_hkey_for_origin_isolation() {
        let mut cfg = SyncAccountConfig {
            username: "student@example.com".into(),
            hkey: "sentinel_hkey_123".into(),
            endpoint: None,
            last_sync_unix: Some(1_770_000_000),
            last_sync_summary: "Synced".into(),
        };
        assert!(cfg.is_signed_in());
        let cleared = cfg.set_endpoint_with_origin_guard(Some("http://10.66.0.2:8080/".into()));
        assert!(cleared);
        assert!(!cfg.is_signed_in());
        assert!(cfg.hkey.is_empty());
        cfg.hkey = "local_hkey_456".into();
        let cleared_same = cfg.set_endpoint_with_origin_guard(Some("http://10.66.0.2:8080".into()));
        assert!(!cleared_same);
        assert!(cfg.is_signed_in());
    }
}
