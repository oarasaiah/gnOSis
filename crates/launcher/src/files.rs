//! User-oriented StudyOS Files manager strictly confined to `/data/study/`.
//! Exposes only user study folders (`Decks`, `Slides`, `Lectures`, `Videos`, `Notebooks`, `Inbox`)
//! and user-created subfolders — never Linux OS paths.

use std::path::{Component, Path, PathBuf};

const DEFAULT_STUDY_DIRS: &[&str] = &[
    "Decks",
    "Slides",
    "Lectures",
    "Videos",
    "Notebooks",
    "Inbox",
];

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

    pub fn validate_name(name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return Err("Invalid file or folder name".into());
        }
        if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
            return Err("Name cannot contain path separators".into());
        }
        for c in Path::new(trimmed).components() {
            if !matches!(c, Component::Normal(_)) {
                return Err("Invalid path component".into());
            }
        }
        Ok(trimmed.to_string())
    }

    pub fn refresh(&mut self) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.current_dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                // Hide internal DB/telemetry files at root of /data/study
                if self.current_dir == self.root_dir
                    && (name.starts_with("collection.")
                        || name.ends_with(".log")
                        || name.ends_with(".jsonl")
                        || name.ends_with(".ckpt")
                        || name.ends_with(".json")
                        || name.ends_with(".conf")
                        || name == "secrets")
                {
                    continue;
                }
                if !self.is_within_root(&path) {
                    continue;
                }
                let sym_meta = std::fs::symlink_metadata(&path).ok();
                if sym_meta.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
                    continue;
                }
                let meta = ent.metadata().ok();
                let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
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
        if !ent.is_dir {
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
        self.clipboard = Some(ClipboardItem {
            op,
            path: ent.path,
            name: ent.name.clone(),
        });
        let verb = if op == ClipboardOp::Copy { "Copied" } else { "Cut" };
        Ok(format!("{verb} '{}'", ent.name))
    }

    pub fn paste_here(&mut self) -> Result<String, String> {
        let Some(clip) = self.clipboard.clone() else {
            return Err("Clipboard is empty".into());
        };
        if !self.is_within_root(&clip.path) || !self.is_within_root(&self.current_dir) {
            return Err("Path outside study root rejected".into());
        }
        let dst = self.current_dir.join(&clip.name);
        if dst == clip.path {
            return Err("Source and destination are identical".into());
        }
        if dst.exists() {
            return Err(format!("'{}' already exists here", clip.name));
        }
        if clip.path.is_dir() && self.current_dir.starts_with(&clip.path) {
            return Err("Cannot paste a folder into itself".into());
        }
        copy_recursive(&clip.path, &dst)?;
        if clip.op == ClipboardOp::Cut {
            if clip.path.is_dir() {
                std::fs::remove_dir_all(&clip.path)
                    .map_err(|e| format!("remove source after move failed: {e}"))?;
            } else {
                std::fs::remove_file(&clip.path)
                    .map_err(|e| format!("remove source after move failed: {e}"))?;
            }
            self.clipboard = None;
        }
        self.refresh();
        Ok(format!("Pasted '{}'", clip.name))
    }

    pub fn rename_path(&mut self, src: &Path, new_name: &str) -> Result<String, String> {
        let clean = Self::validate_name(new_name)?;
        if !self.is_within_root(src) {
            return Err("Path outside study root rejected".into());
        }
        let Some(parent) = src.parent() else {
            return Err("Cannot rename root".into());
        };
        let dst = parent.join(&clean);
        if dst.exists() {
            return Err(format!("'{clean}' already exists"));
        }
        std::fs::rename(src, &dst).map_err(|e| format!("rename failed: {e}"))?;
        self.refresh();
        Ok(format!("Renamed to '{clean}'"))
    }

    pub fn create_folder(&mut self, parent: &Path, name: &str) -> Result<String, String> {
        let clean = Self::validate_name(name)?;
        if !self.is_within_root(parent) {
            return Err("Path outside study root rejected".into());
        }
        let dst = parent.join(&clean);
        if dst.exists() {
            return Err(format!("'{clean}' already exists"));
        }
        std::fs::create_dir(&dst).map_err(|e| format!("create folder failed: {e}"))?;
        self.refresh();
        Ok(format!("Created folder '{clean}'"))
    }

    pub fn delete_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.selected().cloned() else {
            return Err("Nothing selected".into());
        };
        if !self.is_within_root(&ent.path) {
            return Err("Path outside study root rejected".into());
        }
        if self.current_dir == self.root_dir && DEFAULT_STUDY_DIRS.contains(&ent.name.as_str()) {
            return Err("Default study folders cannot be deleted".into());
        }
        if ent.is_dir {
            std::fs::remove_dir_all(&ent.path).map_err(|e| format!("delete failed: {e}"))?;
        } else {
            std::fs::remove_file(&ent.path).map_err(|e| format!("delete failed: {e}"))?;
        }
        self.refresh();
        Ok(format!("Deleted '{}'", ent.name))
    }
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let sm = std::fs::symlink_metadata(src).map_err(|e| format!("stat {}: {e}", src.display()))?;
    if sm.file_type().is_symlink() {
        return Err(format!("Refusing symlink during copy: {}", src.display()));
    }
    if sm.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
        for ent in std::fs::read_dir(src).map_err(|e| format!("readdir: {e}"))? {
            let ent = ent.map_err(|e| format!("entry: {e}"))?;
            copy_recursive(&ent.path(), &dst.join(ent.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst).map_err(|e| format!("copy {}: {e}", src.display()))?;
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
}
