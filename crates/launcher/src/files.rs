//! User-oriented StudyOS Files manager strictly confined to `/data/study/`.
//! Exposes only user study folders (`Decks`, `Slides`, `Lectures`, `Videos`, `Notebooks`, `Inbox`)
//! and user-created subfolders — never Linux OS paths.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const DEFAULT_STUDY_DIRS: &[&str] = &[
    "Decks",
    "Slides",
    "Lectures",
    "Videos",
    "Notebooks",
    "Inbox",
];

const PROTECTED_ROOT_DIRS: &[&str] = &[
    "Decks",
    "Slides",
    "Lectures",
    "Videos",
    "Notebooks",
    "Inbox",
    "Books",
    "Media",
    "Music",
    "Audio",
    "Exports",
];

static FILES_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardOp {
    Copy,
    Cut,
}

#[derive(Debug, Clone)]
pub struct ClipboardItem {
    pub op: ClipboardOp,
    pub path: PathBuf,
    pub name: String,
}

pub struct FilesState {
    pub root_dir: PathBuf,
    pub current_dir: PathBuf,
    pub entries: Vec<FileEntry>,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub dir_cursor_stack: Vec<(usize, usize)>,
    pub clipboard: Option<ClipboardItem>,
}

impl FilesState {
    pub fn new(root_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root_dir);
        for d in DEFAULT_STUDY_DIRS {
            let _ = std::fs::create_dir_all(root_dir.join(d));
        }
        let canon = std::fs::canonicalize(&root_dir).unwrap_or(root_dir);
        let mut st = Self {
            current_dir: canon.clone(),
            root_dir: canon,
            entries: Vec::new(),
            selected_idx: 0,
            scroll_offset: 0,
            dir_cursor_stack: Vec::new(),
            clipboard: None,
        };
        st.refresh();
        st
    }

    pub fn breadcrumb(&self) -> String {
        if self.current_dir == self.root_dir {
            "Files".into()
        } else if let Ok(rel) = self.current_dir.strip_prefix(&self.root_dir) {
            format!("Files / {}", rel.to_string_lossy().replace('/', " / "))
        } else {
            "Files".into()
        }
    }

    fn is_within_root(&self, p: &Path) -> bool {
        if let Ok(sm) = std::fs::symlink_metadata(p) {
            if sm.file_type().is_symlink() {
                return false;
            }
        }
        if let Ok(c) = std::fs::canonicalize(p) {
            return c.starts_with(&self.root_dir);
        }
        // For non-existent destination paths, validate parent + single normal filename
        if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
            let Ok(cp) = std::fs::canonicalize(parent) else { return false };
            if !cp.starts_with(&self.root_dir) {
                return false;
            }
            let ns = name.to_string_lossy();
            return !ns.is_empty() && ns != "." && ns != ".." && !ns.contains('/');
        }
        false
    }

    fn is_root_parent(&self, parent: &Path) -> bool {
        if parent == self.root_dir {
            return true;
        }
        std::fs::canonicalize(parent)
            .map(|cp| cp == self.root_dir)
            .unwrap_or(false)
    }

    fn is_protected_root_dir(&self, path: &Path) -> bool {
        let check = |p: &Path| -> bool {
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                return false;
            };
            let Some(parent) = p.parent() else {
                return false;
            };
            PROTECTED_ROOT_DIRS.contains(&name) && self.is_root_parent(parent)
        };
        if check(path) {
            return true;
        }
        std::fs::canonicalize(path)
            .map(|cp| check(&cp))
            .unwrap_or(false)
    }

    pub fn validate_name(name: &str) -> Result<String, String> {
        if name.chars().any(|c| c.is_control()) {
            return Err("Name cannot contain control characters".into());
        }
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return Err("Invalid file or folder name".into());
        }
        if trimmed.starts_with('.') {
            return Err("Hidden names starting with '.' are not allowed".into());
        }
        if trimmed.contains('/') || trimmed.contains('\\') {
            return Err("Name cannot contain path separators".into());
        }
        if crate::inbox::is_youtube_cookie_filename(trimmed) {
            return Err("Cookie filenames are not allowed in Files".into());
        }
        let mut comps = Path::new(trimmed).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => return Err("Invalid path component".into()),
        }
        Ok(trimmed.to_string())
    }

    fn validate_name_for_parent(&self, parent: &Path, name: &str) -> Result<String, String> {
        let clean = Self::validate_name(name)?;
        if self.is_root_parent(parent) && is_reserved_root_internal_name(&clean) {
            return Err(format!("'{clean}' is reserved at study root"));
        }
        Ok(clean)
    }

    pub fn refresh(&mut self) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.current_dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || crate::inbox::is_youtube_cookie_filename(&name) {
                    continue;
                }
                // Hide internal DB/telemetry files at root of /data/study
                if self.current_dir == self.root_dir && is_reserved_root_internal_name(&name) {
                    continue;
                }
                let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                let ft = sym_meta.file_type();
                if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
                    continue;
                }
                if !self.is_within_root(&path) {
                    continue;
                }
                let is_dir = ft.is_dir();
                let size_bytes = sym_meta.len();
                let item = FileEntry {
                    name,
                    path,
                    is_dir,
                    size_bytes,
                };
                if is_dir {
                    dirs.push(item);
                } else {
                    files.push(item);
                }
            }
        }
        dirs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        files.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        dirs.extend(files);
        self.entries = dirs;
        if self.entries.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
            self.clamp_scroll(7);
        }
    }

    pub fn clamp_scroll(&mut self, visible: usize) {
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + visible {
            self.scroll_offset = self.selected_idx + 1 - visible;
        }
    }

    pub fn selected(&self) -> Option<&FileEntry> {
        self.entries.get(self.selected_idx)
    }

    pub fn enter_selected_dir(&mut self) -> Result<String, String> {
        let Some(ent) = self.selected().cloned() else {
            return Err("Folder is empty".into());
        };
        if crate::inbox::is_youtube_cookie_filename(&ent.name)
            || crate::inbox::is_youtube_cookie_path(&ent.path)
        {
            return Err("Cookie files cannot be opened in Files".into());
        }
        let sm = inspect_safe_entry(&ent.path)?;
        if !sm.is_dir() {
            return Err("Not a folder".into());
        }
        if !self.is_within_root(&ent.path) {
            return Err("Path outside study root rejected".into());
        }
        self.dir_cursor_stack.push((self.selected_idx, self.scroll_offset));
        self.current_dir = ent.path;
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.refresh();
        Ok(format!("Opened {}", ent.name))
    }

    pub fn go_up(&mut self) -> bool {
        if self.current_dir != self.root_dir {
            if let Some(parent) = self.current_dir.parent() {
                if parent.starts_with(&self.root_dir) {
                    self.current_dir = parent.to_path_buf();
                    let (si, so) = self.dir_cursor_stack.pop().unwrap_or((0, 0));
                    self.selected_idx = si;
                    self.scroll_offset = so;
                    self.refresh();
                    return true;
                }
            }
        }
        false
    }

    pub fn set_clipboard(&mut self, op: ClipboardOp) -> Result<String, String> {
        let Some(ent) = self.selected().cloned() else {
            return Err("Nothing selected".into());
        };
        if crate::inbox::is_youtube_cookie_filename(&ent.name)
            || crate::inbox::is_youtube_cookie_path(&ent.path)
            || contains_youtube_cookie_file(&ent.path)
        {
            return Err("Cookie files cannot be copied or moved in Files".into());
        }
        if op == ClipboardOp::Cut && self.is_protected_root_dir(&ent.path) {
            return Err("Default study folders cannot be moved".into());
        }
        inspect_safe_entry(&ent.path)?;
        if !self.is_within_root(&ent.path) {
            return Err("Path outside study root rejected".into());
        }
        let canon = std::fs::canonicalize(&ent.path)
            .map_err(|e| format!("resolve source failed: {e}"))?;
        if canon == self.root_dir {
            return Err("Study root cannot be copied or moved".into());
        }
        validate_tree_safe(&ent.path)?;
        self.clipboard = Some(ClipboardItem {
            op,
            path: ent.path,
            name: ent.name.clone(),
        });
        let verb = if op == ClipboardOp::Copy { "Copied" } else { "Cut" };
        Ok(format!("{verb} '{}'", ent.name))
    }

    pub fn paste_here(&mut self) -> Result<String, String> {
        self.paste_here_with(
            crate::youtube::atomic_noreplace_rename,
            |src, dst| std::fs::hard_link(src, dst),
        )
    }

    fn paste_here_with<FR, FL>(
        &mut self,
        rename_noreplace: FR,
        hard_link_fn: FL,
    ) -> Result<String, String>
    where
        FR: FnMut(&Path, &Path) -> std::io::Result<()>,
        FL: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let Some(clip) = self.clipboard.clone() else {
            return Err("Clipboard is empty".into());
        };
        if crate::inbox::is_youtube_cookie_filename(&clip.name)
            || crate::inbox::is_youtube_cookie_path(&clip.path)
            || contains_youtube_cookie_file(&clip.path)
        {
            return Err("Cookie files cannot be copied or moved in Files".into());
        }
        if clip.op == ClipboardOp::Cut && self.is_protected_root_dir(&clip.path) {
            return Err("Default study folders cannot be moved".into());
        }
        let src_meta = inspect_safe_entry(&clip.path)?;
        let cur_meta = inspect_safe_entry(&self.current_dir)?;
        if !cur_meta.is_dir() {
            return Err("Destination is not a folder".into());
        }
        if !self.is_within_root(&clip.path) || !self.is_within_root(&self.current_dir) {
            return Err("Path outside study root rejected".into());
        }
        let canon_src = std::fs::canonicalize(&clip.path)
            .map_err(|e| format!("resolve source failed: {e}"))?;
        let canon_cur = std::fs::canonicalize(&self.current_dir)
            .map_err(|e| format!("resolve destination failed: {e}"))?;
        if !canon_src.starts_with(&self.root_dir) || !canon_cur.starts_with(&self.root_dir) {
            return Err("Path outside study root rejected".into());
        }
        if canon_src == self.root_dir {
            return Err("Study root cannot be copied or moved".into());
        }
        if clip.op == ClipboardOp::Cut && self.is_protected_root_dir(&canon_src) {
            return Err("Default study folders cannot be moved".into());
        }
        let clean_name = self.validate_name_for_parent(&canon_cur, &clip.name)?;
        let dst = canon_cur.join(&clean_name);
        if dst == canon_src {
            return Err("Source and destination are identical".into());
        }
        if src_meta.is_dir() && canon_cur.starts_with(&canon_src) {
            return Err("Cannot paste a folder into itself".into());
        }
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(format!("'{clean_name}' already exists here"));
        }
        validate_tree_safe(&canon_src)?;

        match clip.op {
            ClipboardOp::Cut => {
                move_no_replace_with(
                    &canon_src,
                    &dst,
                    src_meta.is_dir(),
                    rename_noreplace,
                    hard_link_fn,
                )?;
                self.clipboard = None;
            }
            ClipboardOp::Copy => {
                if src_meta.is_dir() {
                    let mut guard = create_staged_dir(&canon_cur)?;
                    copy_dir_contents_safe(&canon_src, &guard.path)?;
                    move_no_replace_with(
                        &guard.path,
                        &dst,
                        true,
                        rename_noreplace,
                        hard_link_fn,
                    )?;
                    guard.disarm();
                } else {
                    let (mut out_f, mut guard) = create_staged_file(&canon_cur)?;
                    copy_regular_file_into(&canon_src, &mut out_f)?;
                    let _ = out_f.sync_all();
                    drop(out_f);
                    move_no_replace_with(
                        &guard.path,
                        &dst,
                        false,
                        rename_noreplace,
                        hard_link_fn,
                    )?;
                    guard.disarm();
                }
            }
        }
        self.refresh();
        Ok(format!("Pasted '{clean_name}'"))
    }

    pub fn rename_path(&mut self, src: &Path, new_name: &str) -> Result<String, String> {
        self.rename_path_with(
            src,
            new_name,
            crate::youtube::atomic_noreplace_rename,
            |s, d| std::fs::hard_link(s, d),
        )
    }

    fn rename_path_with<FR, FL>(
        &mut self,
        src: &Path,
        new_name: &str,
        rename_noreplace: FR,
        hard_link_fn: FL,
    ) -> Result<String, String>
    where
        FR: FnMut(&Path, &Path) -> std::io::Result<()>,
        FL: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        if crate::inbox::is_youtube_cookie_path(src) || contains_youtube_cookie_file(src) {
            return Err("Cookie files cannot be renamed in Files".into());
        }
        let src_meta = inspect_safe_entry(src)?;
        if !self.is_within_root(src) {
            return Err("Path outside study root rejected".into());
        }
        let canon_src = std::fs::canonicalize(src)
            .map_err(|e| format!("resolve source failed: {e}"))?;
        if canon_src == self.root_dir {
            return Err("Cannot rename root".into());
        }
        let Some(parent) = canon_src.parent() else {
            return Err("Cannot rename root".into());
        };
        if !parent.starts_with(&self.root_dir) {
            return Err("Path outside study root rejected".into());
        }
        if self.is_protected_root_dir(&canon_src) {
            return Err("Default study folders cannot be renamed".into());
        }
        if let Some(src_name) = canon_src.file_name().and_then(|n| n.to_str()) {
            if src_name.starts_with('.')
                || (parent == self.root_dir && is_reserved_root_internal_name(src_name))
            {
                return Err("Hidden or internal items cannot be renamed in Files".into());
            }
        }
        let clean = self.validate_name_for_parent(parent, new_name)?;
        let dst = parent.join(&clean);
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(format!("'{clean}' already exists"));
        }
        move_no_replace_with(
            &canon_src,
            &dst,
            src_meta.is_dir(),
            rename_noreplace,
            hard_link_fn,
        )?;
        self.refresh();
        Ok(format!("Renamed to '{clean}'"))
    }

    pub fn create_folder(&mut self, parent: &Path, name: &str) -> Result<String, String> {
        let parent_meta = inspect_safe_entry(parent)?;
        if !parent_meta.is_dir() {
            return Err("Parent path is not a folder".into());
        }
        if !self.is_within_root(parent) {
            return Err("Path outside study root rejected".into());
        }
        let canon_parent = std::fs::canonicalize(parent)
            .map_err(|e| format!("resolve parent failed: {e}"))?;
        if !canon_parent.starts_with(&self.root_dir) {
            return Err("Path outside study root rejected".into());
        }
        let clean = self.validate_name_for_parent(&canon_parent, name)?;
        let dst = canon_parent.join(&clean);
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(format!("'{clean}' already exists"));
        }
        std::fs::create_dir(&dst).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("'{clean}' already exists")
            } else {
                format!("create folder failed: {e}")
            }
        })?;
        self.refresh();
        Ok(format!("Created folder '{clean}'"))
    }

    pub fn delete_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.selected().cloned() else {
            return Err("Nothing selected".into());
        };
        let sm = inspect_safe_entry(&ent.path)?;
        if !self.is_within_root(&ent.path) {
            return Err("Path outside study root rejected".into());
        }
        let canon = std::fs::canonicalize(&ent.path)
            .map_err(|e| format!("resolve target failed: {e}"))?;
        if canon == self.root_dir || self.is_protected_root_dir(&canon) {
            return Err("Default study folders cannot be deleted".into());
        }
        if sm.is_dir() {
            std::fs::remove_dir_all(&canon).map_err(|e| format!("delete failed: {e}"))?;
        } else {
            std::fs::remove_file(&canon).map_err(|e| format!("delete failed: {e}"))?;
        }
        self.refresh();
        Ok(format!("Deleted '{}'", ent.name))
    }
}

fn is_reserved_root_internal_name(name: &str) -> bool {
    name.starts_with("collection.")
        || name.ends_with(".log")
        || name.ends_with(".jsonl")
        || name.ends_with(".ckpt")
        || name.ends_with(".json")
        || name.ends_with(".conf")
        || name == "secrets"
}

fn is_renameat2_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) || matches!(e.raw_os_error(), Some(22 | 38 | 95))
}

fn inspect_safe_entry(path: &Path) -> Result<std::fs::Metadata, String> {
    let sm = std::fs::symlink_metadata(path)
        .map_err(|e| format!("stat {}: {e}", path.display()))?;
    let ft = sm.file_type();
    if ft.is_symlink() {
        return Err(format!("Refusing symbolic link in Files: {}", path.display()));
    }
    if !ft.is_file() && !ft.is_dir() {
        return Err(format!(
            "Refusing unsupported special file in Files: {}",
            path.display()
        ));
    }
    Ok(sm)
}

fn contains_youtube_cookie_file(path: &Path) -> bool {
    if crate::inbox::is_youtube_cookie_path(path) {
        return true;
    }
    let Ok(sm) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if sm.file_type().is_symlink() || !sm.is_dir() {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(path) else {
        return false;
    };
    for ent in rd.flatten() {
        if contains_youtube_cookie_file(&ent.path()) {
            return true;
        }
    }
    false
}

fn validate_tree_safe(path: &Path) -> Result<(), String> {
    if crate::inbox::is_youtube_cookie_path(path) {
        return Err("Cookie files cannot be copied or moved in Files".into());
    }
    let sm = inspect_safe_entry(path)?;
    if sm.is_dir() {
        for ent in std::fs::read_dir(path)
            .map_err(|e| format!("readdir {}: {e}", path.display()))?
        {
            let ent = ent.map_err(|e| format!("entry: {e}"))?;
            validate_tree_safe(&ent.path())?;
        }
    }
    Ok(())
}

struct StagedPathGuard {
    path: PathBuf,
    is_dir: bool,
    armed: bool,
}

impl StagedPathGuard {
    fn new(path: PathBuf, is_dir: bool) -> Self {
        Self {
            path,
            is_dir,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagedPathGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.is_dir {
            let _ = std::fs::remove_dir_all(&self.path);
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn create_staged_dir(parent_dir: &Path) -> Result<StagedPathGuard, String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = FILES_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let cand = parent_dir.join(format!(".gnosis_files_tmp_{pid}_{seq}"));
        match std::fs::create_dir(&cand) {
            Ok(()) => return Ok(StagedPathGuard::new(cand, true)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create staging folder failed: {e}")),
        }
    }
    Err("create staging folder failed: exhausted unique names".into())
}

fn create_staged_file(parent_dir: &Path) -> Result<(std::fs::File, StagedPathGuard), String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = FILES_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let cand = parent_dir.join(format!(".gnosis_files_tmp_{pid}_{seq}.part"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(f) => return Ok((f, StagedPathGuard::new(cand, false))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create staging file failed: {e}")),
        }
    }
    Err("create staging file failed: exhausted unique names".into())
}

fn move_no_replace_with<FR, FL>(
    src: &Path,
    dst: &Path,
    is_dir: bool,
    mut rename_noreplace: FR,
    mut hard_link_fn: FL,
) -> Result<(), String>
where
    FR: FnMut(&Path, &Path) -> std::io::Result<()>,
    FL: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    match rename_noreplace(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err("Destination already exists".into())
        }
        Err(e) if matches!(e.raw_os_error(), Some(18)) => {
            Err(format!("Cross-filesystem move is not supported safely: {e}"))
        }
        Err(e) if is_renameat2_unsupported(&e) => {
            if is_dir {
                return Err(format!(
                    "Atomic no-replace directory move unavailable on this filesystem: {e}"
                ));
            }
            hard_link_fn(src, dst).map_err(|le| {
                if le.kind() == std::io::ErrorKind::AlreadyExists {
                    "Destination already exists".to_string()
                } else {
                    format!(
                        "Atomic no-replace file move unavailable (renameat2 unsupported; hard link failed: {le})"
                    )
                }
            })?;
            if let Err(rm_err) = std::fs::remove_file(src) {
                let _ = std::fs::remove_file(dst);
                return Err(format!("unlink source after atomic move failed: {rm_err}"));
            }
            Ok(())
        }
        Err(e) => Err(format!("atomic move failed: {e}")),
    }
}

fn copy_regular_file_into(src: &Path, out_f: &mut std::fs::File) -> Result<(), String> {
    if crate::inbox::is_youtube_cookie_path(src) {
        return Err("Refusing to copy cookie file via Files".into());
    }
    let sm = inspect_safe_entry(src)?;
    if !sm.is_file() {
        return Err(format!("Refusing non-regular file during copy: {}", src.display()));
    }
    let mut in_f = std::fs::File::open(src)
        .map_err(|e| format!("open {}: {e}", src.display()))?;
    let opened_meta = in_f
        .metadata()
        .map_err(|e| format!("fstat {}: {e}", src.display()))?;
    if !opened_meta.is_file() {
        return Err(format!("Refusing non-regular file during copy: {}", src.display()));
    }
    std::io::copy(&mut in_f, out_f)
        .map_err(|e| format!("copy {}: {e}", src.display()))?;
    let _ = out_f.set_permissions(sm.permissions());
    Ok(())
}

fn copy_dir_contents_safe(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    for ent in std::fs::read_dir(src_dir)
        .map_err(|e| format!("readdir {}: {e}", src_dir.display()))?
    {
        let ent = ent.map_err(|e| format!("entry: {e}"))?;
        let child_src = ent.path();
        if crate::inbox::is_youtube_cookie_path(&child_src) {
            return Err("Refusing to copy cookie file via Files".into());
        }
        let sm = inspect_safe_entry(&child_src)?;
        let child_dst = dst_dir.join(ent.file_name());
        if sm.is_dir() {
            std::fs::create_dir(&child_dst)
                .map_err(|e| format!("mkdir {}: {e}", child_dst.display()))?;
            copy_dir_contents_safe(&child_src, &child_dst)?;
        } else {
            let mut out_f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&child_dst)
                .map_err(|e| format!("create {}: {e}", child_dst.display()))?;
            copy_regular_file_into(&child_src, &mut out_f)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_confinement_copy_cut_paste_rename_newfolder_and_delete() {
        let dir = std::env::temp_dir().join(format!("ultrax_files_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        assert_eq!(st.entries.len(), 6);
        assert!(FilesState::validate_name("../etc").is_err());
        assert!(FilesState::validate_name("a/b").is_err());

        // Enter Inbox, create folder + file, copy, rename, cut/paste, delete
        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        let cur = st.current_dir.clone();
        st.create_folder(&cur, "Sub").unwrap();
        std::fs::write(cur.join("note.txt"), b"hello").unwrap();
        st.refresh();
        let note_idx = st.entries.iter().position(|e| e.name == "note.txt").unwrap();
        st.selected_idx = note_idx;
        st.set_clipboard(ClipboardOp::Cut).unwrap();

        let sub_idx = st.entries.iter().position(|e| e.name == "Sub").unwrap();
        st.selected_idx = sub_idx;
        st.enter_selected_dir().unwrap();
        st.paste_here().unwrap();
        assert!(!cur.join("note.txt").exists());
        assert!(cur.join("Sub/note.txt").exists());

        let moved = st.current_dir.join("note.txt");
        st.rename_path(&moved, "renamed.txt").unwrap();
        assert!(st.current_dir.join("renamed.txt").exists());
        st.selected_idx = 0;
        st.delete_selected().unwrap();
        assert!(!st.current_dir.join("renamed.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_hides_cookie_case_variants_and_blocks_copy_cut_paste_and_rename() {
        let dir = std::env::temp_dir().join(format!("ultrax_files_cookie_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        let inbox = st.root_dir.join("Inbox");
        let sub_cookie = inbox.join("SubWithCookie");
        let clean_sub = inbox.join("CleanSub");
        std::fs::create_dir_all(&sub_cookie).unwrap();
        std::fs::create_dir_all(&clean_sub).unwrap();

        let synthetic = b"# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\tSYNTHETIC_FILES_CANARY\n";
        for name in [
            "cookies.txt",
            "COOKIES.TXT",
            "YouTube_Cookies.txt",
            "my_COOKIES.TXT",
        ] {
            std::fs::write(inbox.join(name), synthetic).unwrap();
        }
        std::fs::write(sub_cookie.join("YT_COOKIES.txt"), synthetic).unwrap();
        std::fs::write(sub_cookie.join("normal.txt"), b"study note").unwrap();
        std::fs::write(inbox.join("study_note.txt"), b"hello").unwrap();

        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();

        let names: Vec<&str> = st.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"study_note.txt"));
        for hidden in [
            "cookies.txt",
            "COOKIES.TXT",
            "YouTube_Cookies.txt",
            "my_COOKIES.TXT",
        ] {
            assert!(!names.contains(&hidden), "{hidden} must be hidden in Files");
        }

        // Copying a folder containing a hidden cookie file must be blocked
        let sub_idx = st.entries.iter().position(|e| e.name == "SubWithCookie").unwrap();
        st.selected_idx = sub_idx;
        assert!(st.set_clipboard(ClipboardOp::Copy).is_err());
        assert!(st.set_clipboard(ClipboardOp::Cut).is_err());

        // Direct paste of a cookie file or folder containing one must be blocked
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: inbox.join("COOKIES.TXT"),
            name: "COOKIES.TXT".into(),
        });
        let clean_idx = st.entries.iter().position(|e| e.name == "CleanSub").unwrap();
        st.selected_idx = clean_idx;
        st.enter_selected_dir().unwrap();
        assert!(st.paste_here().is_err());
        assert!(!clean_sub.join("COOKIES.TXT").exists());

        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: sub_cookie.clone(),
            name: "SubWithCookie".into(),
        });
        assert!(st.paste_here().is_err());
        assert!(!clean_sub.join("SubWithCookie").exists());

        // Renaming to/from cookie filenames must be blocked
        assert!(st.rename_path(&inbox.join("COOKIES.TXT"), "leaked.txt").is_err());
        assert!(st.rename_path(&inbox.join("study_note.txt"), "cookies.txt").is_err());

        // Regular study material copy/paste still works
        assert!(st.go_up());
        let note_idx = st.entries.iter().position(|e| e.name == "study_note.txt").unwrap();
        st.selected_idx = note_idx;
        st.set_clipboard(ClipboardOp::Copy).unwrap();
        let clean_idx = st.entries.iter().position(|e| e.name == "CleanSub").unwrap();
        st.selected_idx = clean_idx;
        st.enter_selected_dir().unwrap();
        st.paste_here().unwrap();
        assert!(clean_sub.join("study_note.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn has_staging_leftovers(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".gnosis_files_tmp_")
            })
    }

    #[test]
    fn files_protects_default_and_optional_app_root_dirs_from_cut_rename_delete() {
        let dir = std::env::temp_dir().join(format!(
            "ultrax_files_protected_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());

        assert_eq!(st.entries.len(), 6);
        for opt in ["Books", "Media", "Music", "Audio", "Exports"] {
            assert!(
                !st.root_dir.join(opt).exists(),
                "{opt} must not be auto-created by default"
            );
            std::fs::create_dir_all(st.root_dir.join(opt)).unwrap();
        }
        st.refresh();

        for &name in PROTECTED_ROOT_DIRS {
            let idx = st.entries.iter().position(|e| e.name == name).unwrap();
            st.selected_idx = idx;
            assert!(
                st.set_clipboard(ClipboardOp::Cut).is_err(),
                "Cut must reject protected root folder {name}"
            );
            assert!(
                st.delete_selected().is_err(),
                "Delete must reject protected root folder {name}"
            );
            assert!(
                st.rename_path(&st.root_dir.join(name), &format!("{name}_moved"))
                    .is_err(),
                "Rename must reject protected root folder {name}"
            );
            assert!(st.root_dir.join(name).is_dir());
        }

        // Direct paste_here Cut of protected root folders must also fail safely
        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        for protected in ["Slides", "Books", "Exports"] {
            st.clipboard = Some(ClipboardItem {
                op: ClipboardOp::Cut,
                path: st.root_dir.join(protected),
                name: protected.into(),
            });
            assert!(
                st.paste_here().is_err(),
                "paste_here Cut must reject protected root folder {protected}"
            );
            assert!(st.root_dir.join(protected).is_dir());
            assert!(!st.current_dir.join(protected).exists());
        }

        // A user subfolder with the same name inside Inbox is NOT protected
        let inbox = st.current_dir.clone();
        st.create_folder(&inbox, "Slides").unwrap();
        st.rename_path(&inbox.join("Slides"), "MySlides").unwrap();
        assert!(inbox.join("MySlides").is_dir());
        let my_idx = st.entries.iter().position(|e| e.name == "MySlides").unwrap();
        st.selected_idx = my_idx;
        st.set_clipboard(ClipboardOp::Cut).unwrap();
        st.delete_selected().unwrap();
        assert!(!inbox.join("MySlides").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_rejects_vanishing_hidden_control_cookie_and_root_reserved_names() {
        let dir = std::env::temp_dir().join(format!(
            "ultrax_files_names_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        let root = st.root_dir.clone();
        let inbox = root.join("Inbox");

        st.create_folder(&root, "UserFolder").unwrap();
        std::fs::write(inbox.join("UserItem.txt"), b"ok").unwrap();

        for bad in [
            ".oops",
            "..hidden",
            "  .oops  ",
            "bad\nname",
            "bad\rname",
            "bad\tname",
            "bad\0name",
            "bad\x1fname",
            "bad\x7fname",
            "cookies.txt",
            "COOKIES.TXT",
            "my_cookies.txt",
        ] {
            assert!(
                st.create_folder(&root, bad).is_err(),
                "root create_folder must reject {bad:?}"
            );
            assert!(
                st.create_folder(&inbox, bad).is_err(),
                "subfolder create_folder must reject {bad:?}"
            );
            assert!(
                st.rename_path(&root.join("UserFolder"), bad).is_err(),
                "root rename_path must reject {bad:?}"
            );
            assert!(
                st.rename_path(&inbox.join("UserItem.txt"), bad).is_err(),
                "subfolder rename_path must reject {bad:?}"
            );
        }
        assert!(!root.join(".oops").exists());
        assert!(!inbox.join(".oops").exists());

        for reserved in [
            "collection.anki2",
            "app.log",
            "events.jsonl",
            "state.ckpt",
            "meta.json",
            "app.conf",
            "secrets",
        ] {
            assert!(
                st.create_folder(&root, reserved).is_err(),
                "root create_folder must reject reserved name {reserved}"
            );
            assert!(
                st.rename_path(&root.join("UserFolder"), reserved).is_err(),
                "root rename_path must reject reserved name {reserved}"
            );
        }

        // Non-root subfolders allow ordinary names that are only reserved at root
        st.create_folder(&inbox, "secrets").unwrap();
        assert!(inbox.join("secrets").is_dir());
        std::fs::write(inbox.join("notes.json"), b"{}").unwrap();

        // Pasting a root-reserved name into study root must be rejected
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: inbox.join("notes.json"),
            name: "notes.json".into(),
        });
        assert!(st.paste_here().is_err());
        assert!(!root.join("notes.json").exists());

        // Ordinary safe names remain allowed
        st.create_folder(&root, "Biology Ch. 1 (Notes)").unwrap();
        st.rename_path(&inbox.join("UserItem.txt"), "Lecture_02-final.txt")
            .unwrap();
        assert!(root.join("Biology Ch. 1 (Notes)").is_dir());
        assert!(inbox.join("Lecture_02-final.txt").is_file());

        // Existing hidden or root-reserved internal files cannot be renamed
        std::fs::write(root.join("secrets"), b"internal").unwrap();
        std::fs::write(root.join(".hidden_internal"), b"internal").unwrap();
        assert!(st.rename_path(&root.join("secrets"), "visible_secrets").is_err());
        assert!(st
            .rename_path(&root.join(".hidden_internal"), "visible_hidden")
            .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_directory_cut_uses_atomic_noreplace_and_fails_safely_when_unsupported() {
        let dir = std::env::temp_dir().join(format!(
            "ultrax_files_dircut_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        let inbox = st.root_dir.join("Inbox");
        let notebooks = st.root_dir.join("Notebooks");
        let unit = inbox.join("Unit1");
        std::fs::create_dir_all(&unit).unwrap();
        std::fs::write(unit.join("slides.pdf"), b"pdf-bytes").unwrap();
        std::fs::write(unit.join(".quiz_progress.json"), b"{\"done\":3}").unwrap();
        #[cfg(unix)]
        let orig_ino = {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(&unit).unwrap().ino()
        };

        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        let unit_idx = st.entries.iter().position(|e| e.name == "Unit1").unwrap();
        st.selected_idx = unit_idx;
        st.set_clipboard(ClipboardOp::Cut).unwrap();

        assert!(st.go_up());
        let nb_idx = st.entries.iter().position(|e| e.name == "Notebooks").unwrap();
        st.selected_idx = nb_idx;
        st.enter_selected_dir().unwrap();

        // Unsupported renameat2 must fail safely without copy+remove
        let unsup = st.paste_here_with(
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no renameat2")),
            |_, _| panic!("hard_link must not be called for directory Cut"),
        );
        assert!(unsup.is_err());
        assert!(unit.is_dir());
        assert_eq!(
            std::fs::read(unit.join(".quiz_progress.json")).unwrap(),
            b"{\"done\":3}"
        );
        assert!(!notebooks.join("Unit1").exists());

        // Cross-filesystem EXDEV must fail safely without copy+remove
        let exdev = st.paste_here_with(
            |_, _| Err(std::io::Error::from_raw_os_error(18)),
            |_, _| panic!("hard_link must not be called for directory Cut"),
        );
        assert!(exdev.is_err());
        assert!(unit.is_dir());
        assert!(!notebooks.join("Unit1").exists());

        // Real atomic no-replace move succeeds and preserves inode + hidden progress file
        st.paste_here().unwrap();
        assert!(!unit.exists());
        let moved = notebooks.join("Unit1");
        assert_eq!(std::fs::read(moved.join("slides.pdf")).unwrap(), b"pdf-bytes");
        assert_eq!(
            std::fs::read(moved.join(".quiz_progress.json")).unwrap(),
            b"{\"done\":3}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(std::fs::symlink_metadata(&moved).unwrap().ino(), orig_ino);
        }

        // Unsupported renameat2 on directory rename must also fail safely
        let rerr = st.rename_path_with(
            &moved,
            "Unit1_Renamed",
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no renameat2")),
            |_, _| panic!("hard_link must not be called for directory rename"),
        );
        assert!(rerr.is_err());
        assert!(moved.is_dir());
        assert!(!notebooks.join("Unit1_Renamed").exists());

        // Cutting into a destination with an existing folder must not damage target or source
        std::fs::create_dir_all(inbox.join("Unit1")).unwrap();
        std::fs::write(inbox.join("Unit1/existing.txt"), b"keep-me").unwrap();
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Cut,
            path: moved.clone(),
            name: "Unit1".into(),
        });
        assert!(st.go_up());
        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        assert!(st.paste_here().is_err());
        assert!(moved.is_dir());
        assert_eq!(
            std::fs::read(inbox.join("Unit1/existing.txt")).unwrap(),
            b"keep-me"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_copy_stages_privately_preserves_hidden_progress_and_never_clobbers_target() {
        let dir = std::env::temp_dir().join(format!(
            "ultrax_files_copy_stage_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        let notebooks = st.root_dir.join("Notebooks");
        let inbox = st.root_dir.join("Inbox");
        let slides = st.root_dir.join("Slides");
        let lectures = st.root_dir.join("Lectures");

        let bio = notebooks.join("Bio");
        std::fs::create_dir_all(&bio).unwrap();
        std::fs::write(bio.join("notes.md"), b"# Cell Bio").unwrap();
        std::fs::write(bio.join(".quiz_progress.json"), b"{\"score\":95}").unwrap();
        std::fs::write(notebooks.join("card.txt"), b"new-card").unwrap();

        // Normal directory Copy preserves internal hidden progress file with no staging leftovers
        let nb_idx = st.entries.iter().position(|e| e.name == "Notebooks").unwrap();
        st.selected_idx = nb_idx;
        st.enter_selected_dir().unwrap();
        let bio_idx = st.entries.iter().position(|e| e.name == "Bio").unwrap();
        st.selected_idx = bio_idx;
        st.set_clipboard(ClipboardOp::Copy).unwrap();
        assert!(st.go_up());
        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        st.paste_here().unwrap();

        assert_eq!(std::fs::read(inbox.join("Bio/notes.md")).unwrap(), b"# Cell Bio");
        assert_eq!(
            std::fs::read(inbox.join("Bio/.quiz_progress.json")).unwrap(),
            b"{\"score\":95}"
        );
        assert_eq!(
            std::fs::read(bio.join(".quiz_progress.json")).unwrap(),
            b"{\"score\":95}"
        );
        assert!(!has_staging_leftovers(&inbox));

        // Simulated race creating target directory before publish must leave target untouched and clean staging
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: bio.clone(),
            name: "Bio".into(),
        });
        st.current_dir = slides.clone();
        let race_dir = st.paste_here_with(
            |s, d| {
                std::fs::create_dir_all(d).unwrap();
                std::fs::write(d.join("existing.txt"), b"original-dir").unwrap();
                crate::youtube::atomic_noreplace_rename(s, d)
            },
            |_, _| panic!("hard_link must not be used for directory publish"),
        );
        assert!(race_dir.is_err());
        assert_eq!(
            std::fs::read(slides.join("Bio/existing.txt")).unwrap(),
            b"original-dir"
        );
        assert!(!slides.join("Bio/notes.md").exists());
        assert!(!has_staging_leftovers(&slides));

        // Simulated race creating target file before publish must leave target untouched and clean staging
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: notebooks.join("card.txt"),
            name: "card.txt".into(),
        });
        let race_file = st.paste_here_with(
            |s, d| {
                std::fs::write(d, b"original-file").unwrap();
                crate::youtube::atomic_noreplace_rename(s, d)
            },
            |s, d| std::fs::hard_link(s, d),
        );
        assert!(race_file.is_err());
        assert_eq!(
            std::fs::read(slides.join("card.txt")).unwrap(),
            b"original-file"
        );
        assert!(!has_staging_leftovers(&slides));

        // Unsupported renameat2 on directory Copy publish must fail safely and clean staging
        st.clipboard = Some(ClipboardItem {
            op: ClipboardOp::Copy,
            path: bio,
            name: "Bio".into(),
        });
        st.current_dir = lectures.clone();
        let unsup = st.paste_here_with(
            |_, _| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no renameat2")),
            |_, _| panic!("hard_link must not be used for directory publish"),
        );
        assert!(unsup.is_err());
        assert!(!lectures.join("Bio").exists());
        assert!(!has_staging_leftovers(&lectures));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn files_rejects_symlinks_and_special_entries_without_partial_copy() {
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("uf_sp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = FilesState::new(dir.clone());
        let inbox = st.root_dir.join("Inbox");
        let notebooks = st.root_dir.join("Notebooks");

        let real = inbox.join("real.txt");
        std::fs::write(&real, b"study").unwrap();
        let sym_file = inbox.join("sym_file.txt");
        let sym_dir = inbox.join("sym_dir");
        let dangling = inbox.join("dangling");
        symlink(&real, &sym_file).unwrap();
        symlink(&notebooks, &sym_dir).unwrap();
        symlink(dir.join("does_not_exist"), &dangling).unwrap();

        let sock_path = inbox.join("s.sock");
        let _sock1 = UnixListener::bind(&sock_path).unwrap();

        let with_link = inbox.join("WithLink");
        std::fs::create_dir_all(&with_link).unwrap();
        std::fs::write(with_link.join("ok.txt"), b"partial").unwrap();
        symlink(&real, with_link.join("bad_link")).unwrap();

        let with_sock = inbox.join("WS");
        std::fs::create_dir_all(&with_sock).unwrap();
        std::fs::write(with_sock.join("ok.txt"), b"partial").unwrap();
        let inner_sock = with_sock.join("i");
        let _sock2 = UnixListener::bind(&inner_sock).unwrap();

        // refresh() hides symlinks and special entries
        let inbox_idx = st.entries.iter().position(|e| e.name == "Inbox").unwrap();
        st.selected_idx = inbox_idx;
        st.enter_selected_dir().unwrap();
        let names: Vec<&str> = st.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"real.txt"));
        for hidden in ["sym_file.txt", "sym_dir", "dangling", "s.sock"] {
            assert!(!names.contains(&hidden), "{hidden} must not be listed in Files");
        }

        // Rename rejects symlinks and special entries
        assert!(st.rename_path(&sym_file, "renamed_sym.txt").is_err());
        assert!(st.rename_path(&sym_dir, "renamed_dir").is_err());
        assert!(st.rename_path(&dangling, "renamed_dangling").is_err());
        assert!(st.rename_path(&sock_path, "renamed_sock").is_err());

        // set_clipboard rejects directories containing symlinks or special entries
        for bad_dir in ["WithLink", "WS"] {
            let idx = st.entries.iter().position(|e| e.name == bad_dir).unwrap();
            st.selected_idx = idx;
            assert!(st.set_clipboard(ClipboardOp::Copy).is_err());
            assert!(st.set_clipboard(ClipboardOp::Cut).is_err());
        }

        // Direct paste_here rejects all unsafe sources with zero partial copies or staging leftovers
        st.current_dir = notebooks.clone();
        for (op, src, name) in [
            (ClipboardOp::Copy, sym_file.clone(), "sym_file.txt"),
            (ClipboardOp::Cut, sym_file, "sym_file.txt"),
            (ClipboardOp::Copy, sym_dir, "sym_dir"),
            (ClipboardOp::Copy, dangling, "dangling"),
            (ClipboardOp::Copy, sock_path, "s.sock"),
            (ClipboardOp::Copy, with_link.clone(), "WithLink"),
            (ClipboardOp::Cut, with_link, "WithLink"),
            (ClipboardOp::Copy, with_sock.clone(), "WS"),
            (ClipboardOp::Cut, with_sock, "WS"),
        ] {
            st.clipboard = Some(ClipboardItem {
                op,
                path: src,
                name: name.into(),
            });
            assert!(st.paste_here().is_err(), "paste_here must reject {name}");
            assert!(std::fs::symlink_metadata(notebooks.join(name)).is_err());
        }
        assert!(!has_staging_leftovers(&notebooks));

        drop(_sock1);
        drop(_sock2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
