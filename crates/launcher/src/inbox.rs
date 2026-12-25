#![allow(dead_code)]
//! Single Inbox staging & import routing (§09) and REAL 2-minute authenticated local HTTP Receive listener (§11).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
            InboxRoute::AnkiImport => "Anki Deck Preview (.apkg)",
            InboxRoute::Media => "Media (Audio / Video / Transcript)",
            InboxRoute::Notebooks => "Notebooks (CSV / Quiz)",
            InboxRoute::Reader => "Reader (EPUB / Markdown / TXT)",
            InboxRoute::YouTubeCookies => "YouTube Login (Private 0600)",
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

pub fn classify_inbox_route(file_name: &str) -> InboxRoute {
    let lower = file_name.trim().to_ascii_lowercase();
    if lower == "cookies.txt" || lower == "youtube_cookies.txt" || lower.ends_with("_cookies.txt") {
        return InboxRoute::YouTubeCookies;
    }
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

    let mut content_len: usize = 0;
    let mut submitted_code = String::new();
    let mut filename = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            match kl.as_str() {
                "content-length" => content_len = vt.parse::<usize>().unwrap_or(0),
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
    if content_len == 0 || content_len > max_bytes {
        let _ = stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\nPayload empty or too large\n");
        return;
    }
    if validate_inbox_filename(&filename).is_err() {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nUnsafe filename\n");
        return;
    }

    let mut body = vec![0u8; content_len];
    if stream.read_exact(&mut body).is_err() {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nTruncated upload\n");
        return;
    }

    match stage_into_inbox(study_root, &filename, &peer.ip().to_string(), &body, max_bytes) {
        Ok(item) => {
            received_count.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut g) = last_event.lock() {
                *g = format!("Received {} ({} B)", item.file_name, item.size_bytes);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nStaged into Inbox\n");
        }
        Err(e) => {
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
        s.write_all(req.as_bytes()).unwrap();
        s.write_all(body).unwrap();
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
}
