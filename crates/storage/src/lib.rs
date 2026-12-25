//! Power-loss durable atomic storage primitives (R23).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Atomically writes `data` to `target` using write -> fsync(file) -> rename -> fsync(parent_dir).
/// Guarantees either the previous intact file or the new intact file survives sudden power loss.
pub fn write_atomic_durable(target: &Path, data: &[u8]) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        )
    })?;
    fs::create_dir_all(parent)?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid target filename"))?;
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
    }

    fs::rename(&tmp_path, target)?;

    // Fsync parent directory to make rename durable across abrupt power loss.
    let dir = File::open(parent)?;
    dir.sync_all()?;
    Ok(())
}

/// Atomically writes `data` to `target` with private owner-only permissions (`0600`) from the very
/// first byte (creating parent directories with `0700` if needed), then fsync -> rename -> dir fsync.
/// Used for credentials, Wi-Fi configs, and private session state (P0 05).
pub fn write_atomic_durable_private(target: &Path, data: &[u8]) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        )
    })?;
    if !parent.exists() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid target filename"))?;
    let tmp_path = parent.join(format!(".{file_name}.priv.tmp.{}", std::process::id()));

    {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(data)?;
        f.sync_all()?;
    }

    fs::rename(&tmp_path, target)?;
    let dir = File::open(parent)?;
    dir.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_durable_write_roundtrips_cleanly() {
        let dir = std::env::temp_dir().join(format!("ultrax_storage_test_{}", std::process::id()));
        let target = dir.join("state.json");
        write_atomic_durable(&target, br#"{"v":1}"#).unwrap();
        assert_eq!(fs::read(&target).unwrap(), br#"{"v":1}"#);
        write_atomic_durable(&target, br#"{"v":2}"#).unwrap();
        assert_eq!(fs::read(&target).unwrap(), br#"{"v":2}"#);
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Ownership marker written inside every disposable test/benchmark directory.
pub const DISPOSABLE_MARKER: &str = ".ultrax-disposable-workspace";

static DISPOSABLE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Safe, ownership-verified disposable workspace directory.
/// Refuses symlinks, root/system paths, and any existing non-empty directory lacking `DISPOSABLE_MARKER`.
#[derive(Debug)]
pub struct SafeDisposableDir {
    path: PathBuf,
}

impl SafeDisposableDir {
    /// Creates a uniquely named disposable directory under `std::env::temp_dir()`.
    pub fn create_unique(prefix: &str) -> Result<Self, String> {
        let safe_prefix: String = prefix
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let pid = std::process::id();
        let seq = DISPOSABLE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ultrax_{safe_prefix}_{pid}_{seq}"));
        Self::open_or_create_marked(&dir)
    }

    /// Opens or creates a marked disposable directory, refusing symlinks or unrelated non-empty dirs.
    pub fn open_or_create_marked(path: &Path) -> Result<Self, String> {
        if path.as_os_str().is_empty() || path == Path::new("/") {
            return Err("refusing unsafe empty or root path".into());
        }
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(format!("refusing symlink disposable path: {}", path.display()));
            }
            if !meta.is_dir() {
                return Err(format!("path exists and is not a directory: {}", path.display()));
            }
            let marker = path.join(DISPOSABLE_MARKER);
            if !marker.exists() {
                let mut entries = fs::read_dir(path).map_err(|e| e.to_string())?;
                if entries.next().is_some() {
                    return Err(format!(
                        "refusing non-empty directory without {DISPOSABLE_MARKER}: {}",
                        path.display()
                    ));
                }
            }
        } else {
            fs::create_dir_all(path).map_err(|e| format!("create disposable dir: {e}"))?;
        }
        let canon = fs::canonicalize(path).map_err(|e| format!("canonicalize: {e}"))?;
        if canon == Path::new("/") || canon.parent().is_none() {
            return Err("refusing canonical root path".into());
        }
        let marker = canon.join(DISPOSABLE_MARKER);
        if !marker.exists() {
            fs::write(&marker, b"ultrax-disposable-v1\n")
                .map_err(|e| format!("write disposable marker: {e}"))?;
        }
        Ok(Self { path: canon })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Explicitly removes the disposable directory after re-verifying its marker and non-symlink status.
    pub fn cleanup(self) -> Result<(), String> {
        let meta = fs::symlink_metadata(&self.path)
            .map_err(|e| format!("cleanup stat failed: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err("refusing to cleanup symlink".into());
        }
        if !self.path.join(DISPOSABLE_MARKER).exists() {
            return Err("refusing cleanup: ownership marker missing".into());
        }
        fs::remove_dir_all(&self.path).map_err(|e| format!("cleanup remove_dir_all failed: {e}"))
    }
}

#[cfg(test)]
mod disposable_safety_tests {
    use super::*;

    #[test]
    fn refuses_unrelated_nonempty_dir_and_preserves_files() {
        let base = std::env::temp_dir().join(format!("ultrax_unrelated_guard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let keep = base.join("keep.txt");
        fs::write(&keep, b"important user data").unwrap();

        let err = SafeDisposableDir::open_or_create_marked(&base).unwrap_err();
        assert!(err.contains("refusing non-empty directory"), "unexpected err: {err}");
        assert_eq!(fs::read(&keep).unwrap(), b"important user data");

        fs::remove_file(&keep).unwrap();
        fs::remove_dir(&base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_traversal() {
        use std::os::unix::fs::symlink;
        let pid = std::process::id();
        let target = std::env::temp_dir().join(format!("ultrax_sym_target_{pid}"));
        let link = std::env::temp_dir().join(format!("ultrax_sym_link_{pid}"));
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&target);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"do not touch").unwrap();
        symlink(&target, &link).unwrap();

        let err = SafeDisposableDir::open_or_create_marked(&link).unwrap_err();
        assert!(err.contains("symlink"), "unexpected err: {err}");
        assert!(target.join("keep.txt").exists());

        fs::remove_file(&link).unwrap();
        fs::remove_file(target.join("keep.txt")).unwrap();
        fs::remove_dir(&target).unwrap();
    }

    #[test]
    fn unique_disposable_dir_creates_and_cleans_up_cleanly() {
        let d = SafeDisposableDir::create_unique("unit").unwrap();
        let p = d.path().to_path_buf();
        assert!(p.join(DISPOSABLE_MARKER).exists());
        d.cleanup().unwrap();
        assert!(!p.exists());
    }
}
