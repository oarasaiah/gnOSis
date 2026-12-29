#![allow(dead_code)]
//! Single Inbox staging & import routing (§09) and REAL 2-minute authenticated local HTTP Receive listener (§11).

use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const STREAM_CHUNK_BYTES: usize = 16 * 1024;
const MAX_CLOBBER_SUFFIX: u32 = 999;

static STAGING_SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxRoute {
    Slides,
    AnkiImport,
    Media,
    Notebooks,
    Reader,
    YouTubeCookies,
    InboxOnly,
}

impl InboxRoute {
    pub fn label(self) -> &'static str {
        match self {
            InboxRoute::Slides => "Slides (PDF)",
            InboxRoute::AnkiImport => "Save to Inbox (.apkg)",
            InboxRoute::Media => "Media (Audio / Video / Transcript)",
            InboxRoute::Notebooks => "Notebooks (CSV / Quiz)",
            InboxRoute::Reader => "Reader (Markdown / TXT)",
            InboxRoute::YouTubeCookies => "YouTube Cookies (Account Import Only)",
            InboxRoute::InboxOnly => "Inbox (File Only)",
        }
    }

    pub fn destination_subdir(self) -> &'static str {
        match self {
            InboxRoute::Slides => "Slides",
            InboxRoute::AnkiImport => "Inbox",
            InboxRoute::Media => "Media",
            InboxRoute::Notebooks => "Notebooks",
            InboxRoute::Reader => "Books",
            InboxRoute::YouTubeCookies => "Inbox",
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

/// Shared classifier for supported YouTube cookie filenames (including all ASCII case variants).
pub fn is_youtube_cookie_filename(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    lower == "cookies.txt" || lower == "youtube_cookies.txt" || lower.ends_with("_cookies.txt")
}

/// Shared path classifier for supported YouTube cookie filenames (including case variants).
pub fn is_youtube_cookie_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(is_youtube_cookie_filename)
        .unwrap_or(false)
}

/// Result of resolving an owner-staged YouTube cookie file for explicit Account import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedCookieLookup {
    /// Exactly one unambiguous owner-staged cookie file was found.
    Unique(PathBuf),
    /// No regular non-symlink staged cookie file was found in `Inbox/` or `.inbox_staging/`.
    None,
    /// Multiple staged cookie files exist — never guess; report relative names so the owner resolves ambiguity.
    Ambiguous(Vec<String>),
}

/// Snapshot identity of an owner-staged cookie file captured when opening a replacement confirmation.
/// Stores metadata + a 64-bit FNV-1a content hash (never raw cookie bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFileFingerprint {
    pub path: PathBuf,
    pub display_name: String,
    pub len: u64,
    pub modified_nanos: Option<u128>,
    #[cfg(unix)]
    pub dev_ino: Option<(u64, u64)>,
    pub content_hash: u64,
}

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn format_staged_cookie_source(study_root: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(study_root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cookies.txt")
        .to_string()
}

fn metadata_modified_nanos(meta: &std::fs::Metadata) -> Option<u128> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

#[cfg(unix)]
fn metadata_dev_ino(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

impl StagedFileFingerprint {
    pub fn capture(study_root: &Path, path: &Path, max_bytes: usize) -> Result<Self, String> {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("stat staged cookie file: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("Refusing non-regular or symlink cookie file".into());
        }
        if meta.len() as usize > max_bytes {
            return Err("Cookie file exceeds 512 KiB limit".into());
        }
        let raw = std::fs::read(path).map_err(|e| format!("read staged cookie file: {e}"))?;
        if raw.len() > max_bytes {
            return Err("Cookie file exceeds 512 KiB limit".into());
        }
        Ok(Self {
            path: path.to_path_buf(),
            display_name: format_staged_cookie_source(study_root, path),
            len: meta.len(),
            modified_nanos: metadata_modified_nanos(&meta),
            #[cfg(unix)]
            dev_ino: metadata_dev_ino(&meta),
            content_hash: fnv1a_64(&raw),
        })
    }

    /// Reads the staged file once while verifying its metadata and content hash still match.
    pub fn read_verified(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        let meta = std::fs::symlink_metadata(&self.path)
            .map_err(|_| "Staged cookie file disappeared; review and try again".to_string())?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("Refusing non-regular or symlink cookie file".into());
        }
        if meta.len() as usize > max_bytes {
            return Err("Cookie file exceeds 512 KiB limit".into());
        }
        if meta.len() != self.len || metadata_modified_nanos(&meta) != self.modified_nanos {
            return Err(
                "Staged cookie file changed since confirmation opened; review and try again".into(),
            );
        }
        #[cfg(unix)]
        if metadata_dev_ino(&meta) != self.dev_ino {
            return Err(
                "Staged cookie file changed since confirmation opened; review and try again".into(),
            );
        }
        let raw = std::fs::read(&self.path)
            .map_err(|e| format!("read staged cookie file: {e}"))?;
        if raw.len() as u64 != self.len || fnv1a_64(&raw) != self.content_hash {
            return Err(
                "Staged cookie file changed since confirmation opened; review and try again".into(),
            );
        }
        Ok(raw)
    }
}

/// Resolves an owner-staged YouTube cookie file placed via a trusted local transfer
/// in `Inbox/` or `.inbox_staging/` (regular non-symlink files only).
/// Never prefers stale `.inbox_staging/` over `Inbox/` and never guesses when multiple
/// staged cookie files exist.
pub fn resolve_staged_youtube_cookie_file(study_root: &Path) -> StagedCookieLookup {
    let mut candidates: Vec<(u8, String, String, PathBuf)> = Vec::new();
    for (dir_rank, sub) in ["Inbox", ".inbox_staging"].iter().enumerate() {
        let dir = study_root.join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if std::fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_symlink() || !m.is_file())
                .unwrap_or(true)
            {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !is_youtube_cookie_filename(name) {
                continue;
            }
            let display = format!("{sub}/{name}");
            candidates.push((dir_rank as u8, name.to_ascii_lowercase(), display, p));
        }
    }
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.3.cmp(&b.3))
    });
    match candidates.len() {
        0 => StagedCookieLookup::None,
        1 => StagedCookieLookup::Unique(candidates.into_iter().next().unwrap().3),
        _ => StagedCookieLookup::Ambiguous(candidates.into_iter().map(|c| c.2).collect()),
    }
}

/// Convenience wrapper returning `Some(path)` only when an unambiguous staged cookie file exists.
pub fn find_staged_youtube_cookie_file(study_root: &Path) -> Option<PathBuf> {
    match resolve_staged_youtube_cookie_file(study_root) {
        StagedCookieLookup::Unique(p) => Some(p),
        StagedCookieLookup::None | StagedCookieLookup::Ambiguous(_) => None,
    }
}

pub fn classify_inbox_route(file_name: &str) -> InboxRoute {
    if is_youtube_cookie_filename(file_name) {
        return InboxRoute::YouTubeCookies;
    }
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => InboxRoute::Slides,
        "apkg" => InboxRoute::AnkiImport,
        "mp4" | "mkv" | "webm" | "m4a" | "mp3" | "opus" | "ogg" | "wav" | "flac" | "srt" | "vtt" => {
            InboxRoute::Media
        }
        "csv" | "tsv" | "json" => InboxRoute::Notebooks,
        "md" | "txt" => InboxRoute::Reader,
        _ => InboxRoute::InboxOnly,
    }
}

#[derive(Debug)]
enum PublishError {
    Conflict(String),
    Io(String),
}

impl PublishError {
    fn into_message(self) -> String {
        match self {
            Self::Conflict(s) | Self::Io(s) => s,
        }
    }
}

enum StageStreamError {
    Truncated,
    TooLarge,
    Conflict(String),
    Storage(String),
}

struct ScratchFileGuard {
    path: Option<PathBuf>,
}

impl ScratchFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("scratch file guard still armed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for ScratchFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn is_renameat2_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) || matches!(e.raw_os_error(), Some(22 | 38 | 95))
}

fn sync_file_durable(path: &Path) -> Result<(), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("open file for sync: {e}"))?;
    match f.sync_all() {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(format!("sync file: {e}")),
    }
}

fn sync_dir_durable(dir: &Path) -> Result<(), String> {
    let d = std::fs::File::open(dir).map_err(|e| format!("open dir for sync: {e}"))?;
    match d.sync_all() {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(format!("sync dir: {e}")),
    }
}

fn is_same_dir(parent: Option<&Path>, dest_dir: &Path) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    if parent == dest_dir {
        return true;
    }
    if let (Ok(cp), Ok(cd)) = (std::fs::canonicalize(parent), std::fs::canonicalize(dest_dir)) {
        return cp == cd;
    }
    false
}

fn ensure_private_staging_dir(study_root: &Path) -> Result<PathBuf, String> {
    let staging_dir = study_root.join(".inbox_staging");
    if let Ok(meta) = std::fs::symlink_metadata(&staging_dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("Refusing non-directory or symlink .inbox_staging".into());
        }
    } else {
        std::fs::create_dir_all(&staging_dir)
            .map_err(|e| format!("mkdir .inbox_staging: {e}"))?;
        let meta = std::fs::symlink_metadata(&staging_dir)
            .map_err(|e| format!("stat .inbox_staging: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("Refusing non-directory or symlink .inbox_staging".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staging_dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(staging_dir)
}

fn create_exclusive_private_scratch(
    staging_dir: &Path,
) -> Result<(std::fs::File, ScratchFileGuard), String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = STAGING_SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let cand = staging_dir.join(format!(".inbox_tmp_{pid}_{seq}.part"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&cand) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
                }
                return Ok((file, ScratchFileGuard::new(cand)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create private staging scratch: {e}")),
        }
    }
    Err("create private staging scratch: exhausted unique scratch names".into())
}

fn candidate_name_for_slot(file_name: &str, stem: &str, ext: Option<&str>, slot: u32) -> String {
    if slot == 0 {
        return file_name.to_string();
    }
    match ext {
        Some(e) if !e.is_empty() => format!("{stem} ({slot}).{e}"),
        Some(_) => format!("{stem} ({slot})."),
        None => format!("{stem} ({slot})"),
    }
}

fn publish_no_clobber(
    src: &Path,
    dest_dir: &Path,
    file_name: &str,
    allow_suffix: bool,
) -> Result<PathBuf, PublishError> {
    publish_no_clobber_with(
        src,
        dest_dir,
        file_name,
        allow_suffix,
        crate::youtube::atomic_noreplace_rename,
        |s, d| std::fs::hard_link(s, d),
    )
}

fn publish_no_clobber_with<FR, FL>(
    src: &Path,
    dest_dir: &Path,
    file_name: &str,
    allow_suffix: bool,
    mut rename_noreplace: FR,
    mut hard_link_fn: FL,
) -> Result<PathBuf, PublishError>
where
    FR: FnMut(&Path, &Path) -> std::io::Result<()>,
    FL: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = Path::new(file_name).extension().and_then(|e| e.to_str());
    let max_slot = if allow_suffix { MAX_CLOBBER_SUFFIX } else { 0 };
    let mut use_hard_link_only = false;

    for slot in 0..=max_slot {
        let cand_name = candidate_name_for_slot(file_name, stem, ext, slot);
        let candidate = dest_dir.join(&cand_name);

        if !use_hard_link_only {
            match rename_noreplace(src, &candidate) {
                Ok(()) => {
                    sync_dir_durable(dest_dir).map_err(PublishError::Io)?;
                    if let Some(src_parent) = src.parent() {
                        if !is_same_dir(Some(src_parent), dest_dir) {
                            let _ = sync_dir_durable(src_parent);
                        }
                    }
                    return Ok(candidate);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(PublishError::Io(format!(
                        "publish item: source missing: {e}"
                    )));
                }
                Err(e) if is_renameat2_unsupported(&e) => {
                    use_hard_link_only = true;
                }
                Err(e) => {
                    return Err(PublishError::Io(format!(
                        "Refused to overwrite existing file during atomic publish ({e})"
                    )));
                }
            }
        }

        match hard_link_fn(src, &candidate) {
            Ok(()) => {
                if let Err(sync_err) = sync_dir_durable(dest_dir) {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(PublishError::Io(sync_err));
                }
                if let Err(rm_err) = std::fs::remove_file(src) {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(PublishError::Io(format!(
                        "unlink source after hard-link publish: {rm_err}"
                    )));
                }
                if let Some(src_parent) = src.parent() {
                    if !is_same_dir(Some(src_parent), dest_dir) {
                        let _ = sync_dir_durable(src_parent);
                    }
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(PublishError::Io(format!(
                    "publish item: source missing: {e}"
                )));
            }
            Err(e) => {
                return Err(PublishError::Io(format!(
                    "Refused unsafe non-atomic publish: filesystem lacks renameat2(RENAME_NOREPLACE) and hard-link support ({e})"
                )));
            }
        }
    }

    if allow_suffix {
        Err(PublishError::Conflict(format!(
            "Refused to overwrite existing files: '{file_name}' and numbered copies (1)..({max_slot}) are all occupied"
        )))
    } else {
        Err(PublishError::Conflict(format!(
            "Refused to overwrite existing staged file '{file_name}'"
        )))
    }
}

fn stage_reader_exact_into_inbox<R: Read>(
    study_root: &Path,
    raw_name: &str,
    sender: &str,
    reader: &mut R,
    expected_len: usize,
    max_bytes: usize,
) -> Result<StagedInboxItem, StageStreamError> {
    if expected_len > max_bytes {
        return Err(StageStreamError::TooLarge);
    }
    let clean_name = validate_inbox_filename(raw_name).map_err(StageStreamError::Storage)?;
    let staging_dir = ensure_private_staging_dir(study_root).map_err(StageStreamError::Storage)?;
    let (mut scratch_file, mut scratch_guard) =
        create_exclusive_private_scratch(&staging_dir).map_err(StageStreamError::Storage)?;

    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut remaining = expected_len;
    let mut written: usize = 0;
    while remaining > 0 {
        let to_read = remaining.min(buf.len());
        match reader.read(&mut buf[..to_read]) {
            Ok(0) => return Err(StageStreamError::Truncated),
            Ok(n) => {
                if written.saturating_add(n) > max_bytes {
                    return Err(StageStreamError::TooLarge);
                }
                scratch_file
                    .write_all(&buf[..n])
                    .map_err(|e| StageStreamError::Storage(format!("write staged item: {e}")))?;
                written += n;
                remaining -= n;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(StageStreamError::Truncated),
        }
    }

    scratch_file
        .flush()
        .map_err(|e| StageStreamError::Storage(format!("flush staged item: {e}")))?;
    scratch_file
        .sync_all()
        .map_err(|e| StageStreamError::Storage(format!("sync staged item: {e}")))?;
    drop(scratch_file);

    // Cookie filenames must never be renamed to a `(1)` suffix that would escape cookie detection.
    let allow_suffix = !is_youtube_cookie_filename(&clean_name);
    let published = match publish_no_clobber(
        scratch_guard.path(),
        &staging_dir,
        &clean_name,
        allow_suffix,
    ) {
        Ok(path) => {
            scratch_guard.disarm();
            path
        }
        Err(PublishError::Conflict(msg)) => return Err(StageStreamError::Conflict(msg)),
        Err(PublishError::Io(msg)) => return Err(StageStreamError::Storage(msg)),
    };

    let final_name = published
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&clean_name)
        .to_string();
    Ok(StagedInboxItem {
        route: classify_inbox_route(&final_name),
        file_name: final_name,
        staged_path: published,
        size_bytes: written as u64,
        sender: sender.to_string(),
    })
}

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
    let mut cursor = Cursor::new(data);
    stage_reader_exact_into_inbox(study_root, raw_name, sender, &mut cursor, data.len(), max_bytes)
        .map_err(|e| match e {
            StageStreamError::Truncated => "stage inbox item: unexpected EOF".into(),
            StageStreamError::TooLarge => {
                format!("Transfer exceeds maximum size ({max_bytes} bytes)")
            }
            StageStreamError::Conflict(msg) | StageStreamError::Storage(msg) => msg,
        })
}

pub fn accept_staged_item(study_root: &Path, item: &StagedInboxItem) -> Result<PathBuf, String> {
    if item.route == InboxRoute::YouTubeCookies
        || is_youtube_cookie_filename(&item.file_name)
        || is_youtube_cookie_path(&item.staged_path)
    {
        return Err(
            "Cookie files cannot be accepted into public Inbox; import privately from YouTube -> Account"
                .into(),
        );
    }
    let clean_name = validate_inbox_filename(&item.file_name)?;
    let sm = std::fs::symlink_metadata(&item.staged_path)
        .map_err(|e| format!("stat staged file: {e}"))?;
    if sm.file_type().is_symlink() || !sm.is_file() {
        return Err("Refusing non-regular or symlink staged item".into());
    }
    let dest_dir = study_root.join(item.route.destination_subdir());
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("mkdir dest: {e}"))?;
    let dm = std::fs::symlink_metadata(&dest_dir)
        .map_err(|e| format!("stat dest dir: {e}"))?;
    if dm.file_type().is_symlink() || !dm.is_dir() {
        return Err("Refusing non-directory or symlink destination".into());
    }
    if is_same_dir(item.staged_path.parent(), &dest_dir) {
        return Err(format!(
            "'{clean_name}' is already saved in {}",
            item.route.destination_subdir()
        ));
    }
    sync_file_durable(&item.staged_path)?;
    publish_no_clobber(&item.staged_path, &dest_dir, &clean_name, true)
        .map_err(PublishError::into_message)
}

pub fn generate_pairing_code(seed: u64) -> String {
    let mixed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    format!("{:06}", (mixed >> 16) % 1_000_000)
}

/// Real bound HTTP Receive listener (§11): accepts authenticated `POST /upload` with
/// `X-Gnosis-Pairing: <code>` and `X-Gnosis-Filename: <name>`, writes into `.inbox_staging`,
/// rejects wrong codes (`403`), locks after 5 failures (`429`), and auto-closes after TTL.
pub struct ReceiveSession {
    pub pairing_code: String,
    pub bind_addr: String,
    pub local_addr: SocketAddr,
    pub expires_at: Instant,
    stop_flag: Arc<AtomicBool>,
    failed_attempts: Arc<AtomicU32>,
    received_count: Arc<AtomicU32>,
    last_event: Arc<Mutex<String>>,
    worker: Option<JoinHandle<()>>,
}

impl ReceiveSession {
    pub fn start_bound(
        bind_ip: &str,
        port: u16,
        study_root: PathBuf,
        seed: u64,
        ttl: Duration,
        max_bytes: usize,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind((bind_ip, port))
            .map_err(|e| format!("bind Receive listener on {bind_ip}:{port}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("local_addr: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking: {e}"))?;

        let pairing_code = generate_pairing_code(seed);
        let expires_at = Instant::now() + ttl;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let failed_attempts = Arc::new(AtomicU32::new(0));
        let received_count = Arc::new(AtomicU32::new(0));
        let last_event = Arc::new(Mutex::new(format!("Listening on {local_addr}")));

        let code_bg = pairing_code.clone();
        let stop_bg = Arc::clone(&stop_flag);
        let fail_bg = Arc::clone(&failed_attempts);
        let recv_bg = Arc::clone(&received_count);
        let ev_bg = Arc::clone(&last_event);

        let worker = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) && Instant::now() < expires_at {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        handle_receive_conn(
                            stream,
                            peer,
                            &study_root,
                            &code_bg,
                            &fail_bg,
                            &recv_bg,
                            &ev_bg,
                            max_bytes,
                        );
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => break,
                }
            }
            drop(listener);
        });

        Ok(Self {
            pairing_code,
            bind_addr: local_addr.to_string(),
            local_addr,
            expires_at,
            stop_flag,
            failed_attempts,
            received_count,
            last_event,
            worker: Some(worker),
        })
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn received_count(&self) -> u32 {
        self.received_count.load(Ordering::Relaxed)
    }

    pub fn failed_attempts(&self) -> u32 {
        self.failed_attempts.load(Ordering::Relaxed)
    }

    pub fn last_event(&self) -> String {
        self.last_event.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ReceiveSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_receive_conn(
    mut stream: TcpStream,
    peer: SocketAddr,
    study_root: &Path,
    expected_code: &str,
    failed_attempts: &AtomicU32,
    received_count: &AtomicU32,
    last_event: &Mutex<String>,
    max_bytes: usize,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut head_buf = Vec::with_capacity(4096);
    let mut byte = [0u8; 1];
    let mut header_end = None;
    while head_buf.len() < 16384 {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                head_buf.push(byte[0]);
                if head_buf.len() >= 4 && &head_buf[head_buf.len() - 4..] == b"\r\n\r\n" {
                    header_end = Some(head_buf.len());
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let Some(_) = header_end else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nMalformed request\n");
        return;
    };
    let head_str = String::from_utf8_lossy(&head_buf);
    let mut lines = head_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut method_parts = req_line.split_whitespace();
    let method = method_parts.next().unwrap_or("");
    let path = method_parts.next().unwrap_or("");

    if method == "GET" && path == "/" {
        let body = "gnOSis Receive Ready. POST /upload with headers X-Gnosis-Pairing and X-Gnosis-Filename.\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    if method != "POST" || path != "/upload" {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\nNot Found\n");
        return;
    }

    let mut content_len: Option<usize> = None;
    let mut invalid_framing = false;
    let mut submitted_code = String::new();
    let mut filename = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            match kl.as_str() {
                "content-length" => match vt.parse::<usize>() {
                    Ok(v) if content_len.is_none() || content_len == Some(v) => {
                        content_len = Some(v);
                    }
                    _ => invalid_framing = true,
                },
                "transfer-encoding" => invalid_framing = true,
                "x-gnosis-pairing" => submitted_code = vt.to_string(),
                "x-gnosis-filename" => filename = vt.to_string(),
                _ => {}
            }
        }
    }

    if failed_attempts.load(Ordering::SeqCst) >= 5 {
        let _ = stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nConnection: close\r\n\r\nSession locked\n");
        return;
    }
    if submitted_code.trim() != expected_code {
        failed_attempts.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = last_event.lock() {
            *g = format!("Rejected invalid code from {peer}");
        }
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\nInvalid pairing code\n");
        return;
    }
    if invalid_framing {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nInvalid Content-Length or unsupported Transfer-Encoding\n");
        return;
    }
    let content_len = content_len.unwrap_or(0);
    if content_len == 0 || content_len > max_bytes {
        let _ = stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\nPayload empty or too large\n");
        return;
    }
    let clean_name = match validate_inbox_filename(&filename) {
        Ok(name) => name,
        Err(_) => {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nUnsafe filename\n");
            return;
        }
    };
    if is_youtube_cookie_filename(&clean_name) {
        if let Ok(mut g) = last_event.lock() {
            *g = "Rejected cookie upload over plaintext HTTP".to_string();
        }
        let _ = stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\nCookie files are not accepted over plaintext HTTP; use a trusted local transfer (USB/SD or SCP) and import from YouTube Account\n",
        );
        return;
    }

    match stage_reader_exact_into_inbox(
        study_root,
        &clean_name,
        &peer.ip().to_string(),
        &mut stream,
        content_len,
        max_bytes,
    ) {
        Ok(item) => {
            received_count.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut g) = last_event.lock() {
                *g = format!("Received {} ({} B)", item.file_name, item.size_bytes);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nStaged into Inbox\n");
        }
        Err(StageStreamError::Truncated) => {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nTruncated upload\n");
        }
        Err(StageStreamError::TooLarge) => {
            let _ = stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\nPayload empty or too large\n");
        }
        Err(StageStreamError::Conflict(e)) => {
            let resp = format!("HTTP/1.1 409 Conflict\r\nConnection: close\r\n\r\n{e}\n");
            let _ = stream.write_all(resp.as_bytes());
        }
        Err(StageStreamError::Storage(e)) => {
            let resp = format!("HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n{e}\n");
            let _ = stream.write_all(resp.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_post(addr: SocketAddr, code: &str, fname: &str, body: &[u8]) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        let req = format!(
            "POST /upload HTTP/1.1\r\nHost: localhost\r\nX-Gnosis-Pairing: {code}\r\nX-Gnosis-Filename: {fname}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut payload = req.into_bytes();
        payload.extend_from_slice(body);
        let _ = s.write_all(&payload);
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        resp
    }

    #[test]
    fn real_tcp_receive_authenticates_rejects_bad_code_traversal_and_closes_on_stop() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("real_tcp_rx").unwrap();
        let mut sess = ReceiveSession::start_bound(
            "127.0.0.1",
            0,
            dir.path().to_path_buf(),
            777,
            Duration::from_secs(30),
            64 * 1024,
        )
        .unwrap();
        let addr = sess.local_addr;
        let code = sess.pairing_code.clone();

        // Wrong pairing code -> 403
        let r_bad = http_post(addr, "000000", "note.pdf", b"%PDF-1.4");
        assert!(r_bad.starts_with("HTTP/1.1 403"), "got {r_bad}");
        assert_eq!(sess.failed_attempts(), 1);

        // Traversal filename -> 400
        let r_trav = http_post(addr, &code, "../escape.pdf", b"%PDF-1.4");
        assert!(r_trav.starts_with("HTTP/1.1 400"), "got {r_trav}");

        // Valid authenticated transfer -> 200 & staged privately
        let r_ok = http_post(addr, &code, "lecture4.pdf", b"%PDF-1.4-OK");
        assert!(r_ok.starts_with("HTTP/1.1 200"), "got {r_ok}");
        assert_eq!(sess.received_count(), 1);
        assert!(dir.path().join(".inbox_staging/lecture4.pdf").exists());

        // Stop closes listener cleanly so subsequent connections fail
        sess.stop();
        assert!(TcpStream::connect(addr).is_err(), "listener socket must be closed after stop()");

        // Verify TTL auto-expiry closes socket too
        let sess_short = ReceiveSession::start_bound(
            "127.0.0.1",
            0,
            dir.path().to_path_buf(),
            888,
            Duration::from_millis(120),
            64 * 1024,
        )
        .unwrap();
        let short_addr = sess_short.local_addr;
        std::thread::sleep(Duration::from_millis(250));
        assert!(sess_short.is_expired());
        assert!(TcpStream::connect(short_addr).is_err(), "expired listener must close");

        dir.cleanup().unwrap();
    }

    #[test]
    fn http_receive_rejects_cookie_filenames_before_writing_while_allowing_study_materials() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("http_rx_cookie_reject").unwrap();
        let mut sess = ReceiveSession::start_bound(
            "127.0.0.1",
            0,
            dir.path().to_path_buf(),
            901,
            Duration::from_secs(30),
            64 * 1024,
        )
        .unwrap();
        let addr = sess.local_addr;
        let code = sess.pairing_code.clone();
        let synthetic_cookie =
            b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_HTTP_CANARY\n";

        for name in [
            "cookies.txt",
            "COOKIES.TXT",
            "YouTube_Cookies.txt",
            "owner_COOKIES.TXT",
        ] {
            let resp = http_post(addr, &code, name, synthetic_cookie);
            assert!(resp.starts_with("HTTP/1.1 403"), "expected 403 for {name}, got {resp}");
            assert!(!dir.path().join(".inbox_staging").join(name).exists());
            assert!(!dir.path().join("Inbox").join(name).exists());
            assert!(!sess.last_event().contains("SYNTHETIC_HTTP_CANARY"));
        }
        assert_eq!(sess.received_count(), 0);
        assert_eq!(sess.failed_attempts(), 0);

        // Regular study materials must still upload and stage normally
        let r_ok = http_post(addr, &code, "lecture_notes.txt", b"Synthetic study notes\n");
        assert!(r_ok.starts_with("HTTP/1.1 200"), "got {r_ok}");
        assert_eq!(sess.received_count(), 1);
        let staged_path = dir.path().join(".inbox_staging/lecture_notes.txt");
        assert!(staged_path.exists());
        let item = StagedInboxItem {
            file_name: "lecture_notes.txt".into(),
            staged_path,
            size_bytes: 22,
            route: classify_inbox_route("lecture_notes.txt"),
            sender: "127.0.0.1".into(),
        };
        let published = accept_staged_item(dir.path(), &item).unwrap();
        assert_eq!(published, dir.path().join("Books/lecture_notes.txt"));
        assert!(published.exists());

        sess.stop();
        dir.cleanup().unwrap();
    }

    #[test]
    fn accept_staged_item_never_promotes_cookies_and_classifier_handles_case_variants() {
        for cookie_name in [
            "cookies.txt",
            "COOKIES.TXT",
            "Cookies.Txt",
            "youtube_cookies.txt",
            "YouTube_Cookies.TXT",
            "my_cookies.txt",
            "OWNER_COOKIES.TXT",
        ] {
            assert!(is_youtube_cookie_filename(cookie_name), "{cookie_name} must classify as cookie");
            assert_eq!(classify_inbox_route(cookie_name), InboxRoute::YouTubeCookies);
        }
        for regular_name in [
            "lecture_notes.txt",
            "cookies_recipe.txt",
            "handout.pdf",
            "schedule.csv",
        ] {
            assert!(!is_youtube_cookie_filename(regular_name), "{regular_name} must not classify as cookie");
            assert_ne!(classify_inbox_route(regular_name), InboxRoute::YouTubeCookies);
        }

        let dir = ultrax_storage::SafeDisposableDir::create_unique("accept_cookie_block").unwrap();
        let synthetic =
            b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_ACCEPT_CANARY\n";
        let staged = stage_into_inbox(dir.path(), "COOKIES.TXT", "local", synthetic, 64 * 1024).unwrap();
        assert_eq!(staged.route, InboxRoute::YouTubeCookies);
        assert!(accept_staged_item(dir.path(), &staged).is_err());
        assert!(!dir.path().join("Inbox/COOKIES.TXT").exists());
        assert!(!dir.path().join("Books/COOKIES.TXT").exists());

        // Even a forged route must be refused by filename/path classifier
        let mut forged = staged.clone();
        forged.route = InboxRoute::InboxOnly;
        assert!(accept_staged_item(dir.path(), &forged).is_err());
        assert!(!dir.path().join("Inbox/COOKIES.TXT").exists());

        // Dedicated local finder locates the owner-staged file
        assert_eq!(
            find_staged_youtube_cookie_file(dir.path()).as_deref(),
            Some(staged.staged_path.as_path())
        );

        dir.cleanup().unwrap();
    }

    #[test]
    fn staged_cookie_lookup_refuses_ambiguity_and_fingerprint_detects_modifications() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("staged_cookie_lookup").unwrap();
        let inbox_dir = dir.path().join("Inbox");
        let staging_dir = dir.path().join(".inbox_staging");
        std::fs::create_dir_all(&inbox_dir).unwrap();
        std::fs::create_dir_all(&staging_dir).unwrap();

        let v1 = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_AAA\n";
        let v2 = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTH_BBB\n";

        assert_eq!(resolve_staged_youtube_cookie_file(dir.path()), StagedCookieLookup::None);

        // Sole Inbox/cookies.txt resolves unambiguously
        let inbox_cookie = inbox_dir.join("cookies.txt");
        std::fs::write(&inbox_cookie, v1).unwrap();
        assert_eq!(
            resolve_staged_youtube_cookie_file(dir.path()),
            StagedCookieLookup::Unique(inbox_cookie.clone())
        );

        // Stale .inbox_staging/cookies.txt alongside Inbox/cookies.txt must NOT be silently preferred
        let stale_staging = staging_dir.join("cookies.txt");
        std::fs::write(&stale_staging, v2).unwrap();
        assert_eq!(
            resolve_staged_youtube_cookie_file(dir.path()),
            StagedCookieLookup::Ambiguous(vec![
                "Inbox/cookies.txt".into(),
                ".inbox_staging/cookies.txt".into(),
            ])
        );
        assert!(find_staged_youtube_cookie_file(dir.path()).is_none());

        // Multiple files in Inbox/ must also report Ambiguous rather than guessing
        std::fs::remove_file(&stale_staging).unwrap();
        let alt_inbox = inbox_dir.join("alt_cookies.txt");
        std::fs::write(&alt_inbox, v2).unwrap();
        assert_eq!(
            resolve_staged_youtube_cookie_file(dir.path()),
            StagedCookieLookup::Ambiguous(vec![
                "Inbox/alt_cookies.txt".into(),
                "Inbox/cookies.txt".into(),
            ])
        );

        // Removing ambiguity restores Unique(Inbox/cookies.txt)
        std::fs::remove_file(&alt_inbox).unwrap();
        let fp = StagedFileFingerprint::capture(dir.path(), &inbox_cookie, 64 * 1024).unwrap();
        assert_eq!(fp.display_name, "Inbox/cookies.txt");
        assert_eq!(fp.read_verified(64 * 1024).unwrap(), v1);

        // Same-length in-place overwrite must be detected by content hash
        std::fs::write(&inbox_cookie, v2).unwrap();
        assert!(fp.read_verified(64 * 1024).is_err());

        dir.cleanup().unwrap();
    }

    #[test]
    fn stage_into_inbox_never_clobbers_pending_uploads_or_races_and_protects_cookie_names() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("stage_no_clobber").unwrap();

        let first = stage_into_inbox(dir.path(), "lab.pdf", "peer1", b"FIRST_LAB", 64 * 1024)
            .unwrap();
        let second = stage_into_inbox(dir.path(), "lab.pdf", "peer2", b"SECOND_LAB", 64 * 1024)
            .unwrap();

        assert_eq!(first.file_name, "lab.pdf");
        assert_eq!(second.file_name, "lab (1).pdf");
        assert_ne!(first.staged_path, second.staged_path);
        assert_eq!(std::fs::read(&first.staged_path).unwrap(), b"FIRST_LAB");
        assert_eq!(std::fs::read(&second.staged_path).unwrap(), b"SECOND_LAB");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(dir.path().join(".inbox_staging"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(&first.staged_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Concurrent staging with identical filename must preserve every distinct payload.
        let root = Arc::new(dir.path().to_path_buf());
        let mut handles = Vec::new();
        for idx in 0..8usize {
            let root_c = Arc::clone(&root);
            handles.push(std::thread::spawn(move || {
                let payload = format!("CONCURRENT_PAYLOAD_{idx:02}").into_bytes();
                stage_into_inbox(&root_c, "race.pdf", "thread", &payload, 64 * 1024).unwrap()
            }));
        }
        let mut paths = std::collections::HashSet::new();
        let mut seen_payloads = std::collections::HashSet::new();
        for h in handles {
            let item = h.join().unwrap();
            assert!(paths.insert(item.staged_path.clone()));
            seen_payloads.insert(std::fs::read(&item.staged_path).unwrap());
        }
        assert_eq!(paths.len(), 8);
        assert_eq!(seen_payloads.len(), 8);

        // Second cookie stage must refuse rather than overwrite or rename out of cookie pattern.
        let c1 = stage_into_inbox(dir.path(), "cookies.txt", "local", b"COOKIE_1", 64 * 1024)
            .unwrap();
        assert!(stage_into_inbox(dir.path(), "cookies.txt", "local", b"COOKIE_2", 64 * 1024).is_err());
        assert_eq!(std::fs::read(&c1.staged_path).unwrap(), b"COOKIE_1");
        assert!(!dir.path().join(".inbox_staging/cookies (1).txt").exists());

        // No temporary hidden scratch files may remain.
        for ent in std::fs::read_dir(dir.path().join(".inbox_staging"))
            .unwrap()
            .flatten()
        {
            let name = ent.file_name().to_string_lossy().to_string();
            assert!(!name.starts_with('.'), "leaked scratch file: {name}");
        }

        dir.cleanup().unwrap();
    }

    #[test]
    fn accept_staged_item_refuses_when_numbered_slots_exhausted_and_publish_fails_closed() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("accept_exhausted").unwrap();
        let slides = dir.path().join("Slides");
        std::fs::create_dir_all(&slides).unwrap();

        std::fs::write(slides.join("lab.pdf"), b"ORIGINAL_LAB").unwrap();
        for n in 1..=MAX_CLOBBER_SUFFIX {
            std::fs::write(slides.join(format!("lab ({n}).pdf")), b"OCCUPIED").unwrap();
        }

        let staged = stage_into_inbox(dir.path(), "lab.pdf", "local", b"NEW_STAGED_LAB", 64 * 1024)
            .unwrap();
        let err = accept_staged_item(dir.path(), &staged).unwrap_err();
        assert!(
            err.to_ascii_lowercase().contains("refused"),
            "expected explicit refusal, got: {err}"
        );
        // Both original destination and staged source must remain intact.
        assert_eq!(std::fs::read(slides.join("lab.pdf")).unwrap(), b"ORIGINAL_LAB");
        assert_eq!(std::fs::read(&staged.staged_path).unwrap(), b"NEW_STAGED_LAB");

        // Unsupported renameat2 + unsupported hard_link must fail closed, preserving both files.
        let src_fail = dir.path().join(".inbox_staging/fail_closed.pdf");
        std::fs::write(&src_fail, b"SRC_FAIL").unwrap();
        let res = publish_no_clobber_with(
            &src_fail,
            &slides,
            "lab.pdf",
            false,
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no renameat2")),
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no hard_link")),
        );
        assert!(res.is_err());
        assert_eq!(std::fs::read(&src_fail).unwrap(), b"SRC_FAIL");
        assert_eq!(std::fs::read(slides.join("lab.pdf")).unwrap(), b"ORIGINAL_LAB");

        // Unsupported renameat2 falls back to atomic hard_link + unlink without clobbering.
        let src_hl = dir.path().join(".inbox_staging/fallback.pdf");
        std::fs::write(&src_hl, b"HARDLINK_OK").unwrap();
        let published = publish_no_clobber_with(
            &src_hl,
            &slides,
            "fallback.pdf",
            true,
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no renameat2")),
            |s, d| std::fs::hard_link(s, d),
        )
        .unwrap();
        assert_eq!(published, slides.join("fallback.pdf"));
        assert_eq!(std::fs::read(&published).unwrap(), b"HARDLINK_OK");
        assert!(!src_hl.exists());

        dir.cleanup().unwrap();
    }

    #[test]
    fn http_receive_streams_chunks_prevents_clobber_and_cleans_truncated_scratch() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("http_stream_rx").unwrap();
        let mut sess = ReceiveSession::start_bound(
            "127.0.0.1",
            0,
            dir.path().to_path_buf(),
            955,
            Duration::from_secs(30),
            256 * 1024,
        )
        .unwrap();
        let addr = sess.local_addr;
        let code = sess.pairing_code.clone();

        // Multi-chunk body (> STREAM_CHUNK_BYTES) streams cleanly.
        let payload1: Vec<u8> = (0..(STREAM_CHUNK_BYTES * 4 + 123))
            .map(|i| (i % 251) as u8)
            .collect();
        let r1 = http_post(addr, &code, "lab.pdf", &payload1);
        assert!(r1.starts_with("HTTP/1.1 200"), "got {r1}");

        // Second upload with the same filename must not overwrite first pending upload.
        let payload2 = b"SECOND_HTTP_LAB_BODY";
        let r2 = http_post(addr, &code, "lab.pdf", payload2);
        assert!(r2.starts_with("HTTP/1.1 200"), "got {r2}");
        assert_eq!(
            std::fs::read(dir.path().join(".inbox_staging/lab.pdf")).unwrap(),
            payload1
        );
        assert_eq!(
            std::fs::read(dir.path().join(".inbox_staging/lab (1).pdf")).unwrap(),
            payload2
        );

        // Truncated upload must fail with 400 and leave zero hidden scratch files behind.
        {
            let mut s = TcpStream::connect(addr).unwrap();
            let req = format!(
                "POST /upload HTTP/1.1\r\nHost: localhost\r\nX-Gnosis-Pairing: {code}\r\nX-Gnosis-Filename: partial.pdf\r\nContent-Length: 65536\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(req.as_bytes());
            let _ = s.write_all(b"only-a-few-bytes");
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            assert!(resp.starts_with("HTTP/1.1 400"), "expected 400 for truncated, got {resp}");
        }
        assert!(!dir.path().join(".inbox_staging/partial.pdf").exists());
        for ent in std::fs::read_dir(dir.path().join(".inbox_staging"))
            .unwrap()
            .flatten()
        {
            let name = ent.file_name().to_string_lossy().to_string();
            assert!(!name.starts_with('.'), "leaked scratch file after truncation: {name}");
        }

        sess.stop();
        dir.cleanup().unwrap();
    }

    #[test]
    fn apkg_epub_and_colpkg_routes_avoid_misleading_labels_and_refuse_self_rename() {
        assert_eq!(classify_inbox_route("deck.apkg"), InboxRoute::AnkiImport);
        assert_eq!(InboxRoute::AnkiImport.destination_subdir(), "Inbox");
        assert!(
            !InboxRoute::AnkiImport
                .label()
                .to_ascii_lowercase()
                .contains("import"),
            "apkg label must not claim actual deck import: {}",
            InboxRoute::AnkiImport.label()
        );

        assert_eq!(classify_inbox_route("book.epub"), InboxRoute::InboxOnly);
        assert_eq!(classify_inbox_route("backup.colpkg"), InboxRoute::InboxOnly);
        assert_eq!(classify_inbox_route("notes.md"), InboxRoute::Reader);
        assert_eq!(classify_inbox_route("notes.txt"), InboxRoute::Reader);
        assert!(
            !InboxRoute::Reader
                .label()
                .to_ascii_lowercase()
                .contains("epub"),
            "Reader label must not claim EPUB support: {}",
            InboxRoute::Reader.label()
        );
        assert_eq!(InboxRoute::InboxOnly.destination_subdir(), "Inbox");

        let dir = ultrax_storage::SafeDisposableDir::create_unique("apkg_epub_colpkg").unwrap();
        let staged_apkg =
            stage_into_inbox(dir.path(), "deck.apkg", "local", b"PK\x03\x04deck", 64 * 1024)
                .unwrap();
        let accepted_apkg = accept_staged_item(dir.path(), &staged_apkg).unwrap();
        assert_eq!(accepted_apkg, dir.path().join("Inbox/deck.apkg"));
        assert!(!staged_apkg.staged_path.exists());

        // Re-accepting an already-accepted Inbox/deck.apkg must fail and never rename itself.
        let already_in_inbox = StagedInboxItem {
            file_name: "deck.apkg".into(),
            staged_path: accepted_apkg.clone(),
            size_bytes: 8,
            route: InboxRoute::AnkiImport,
            sender: "Inbox".into(),
        };
        assert!(accept_staged_item(dir.path(), &already_in_inbox).is_err());
        assert_eq!(std::fs::read(&accepted_apkg).unwrap(), b"PK\x03\x04deck");
        assert!(!dir.path().join("Inbox/deck (1).apkg").exists());

        // EPUB and .colpkg are preserved as files in Inbox/ without misleading Reader/Anki routes.
        let staged_epub =
            stage_into_inbox(dir.path(), "book.epub", "local", b"EPUB_BYTES", 64 * 1024).unwrap();
        let accepted_epub = accept_staged_item(dir.path(), &staged_epub).unwrap();
        assert_eq!(accepted_epub, dir.path().join("Inbox/book.epub"));
        assert!(!dir.path().join("Books/book.epub").exists());

        let staged_colpkg =
            stage_into_inbox(dir.path(), "backup.colpkg", "local", b"COLPKG_BYTES", 64 * 1024)
                .unwrap();
        let accepted_colpkg = accept_staged_item(dir.path(), &staged_colpkg).unwrap();
        assert_eq!(accepted_colpkg, dir.path().join("Inbox/backup.colpkg"));

        dir.cleanup().unwrap();
    }
}
