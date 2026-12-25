//! Native PDF Lecture Slides module (bounded 16 MiB LRU page cache, aspect-preserving
//! `pdftoppm`/`pdfinfo` rendering, crisp vector zoom + pan, night invert, persistent last page).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ultrax_shared_study::BoundedByteCache;

const MAX_PPM_BYTES: usize = 32 * 1024 * 1024;
const MAX_PDF_DIM: u32 = 4096;

#[derive(Debug, Clone)]
pub struct SlideEntry {
    pub name: String,
    pub path: PathBuf,
    pub rel_key: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    #[allow(dead_code)]
    pub last_page: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct OpenPdfDoc {
    pub path: PathBuf,
    pub rel_key: String,
    pub title: String,
    pub page_count: u32,
    pub current_page: u32,
    pub aspect: f32,
    pub zoom: f32,
    pub pan_x: i32,
    pub pan_y: i32,
    pub night_invert: bool,
    pub show_hud: bool,
    pub hud_deadline: Option<Instant>,
}

#[derive(Clone)]
struct PrefetchReq {
    path: PathBuf,
    rel_key: String,
    pages: Vec<u32>,
    box_w: u32,
    box_h: u32,
    aspect: f32,
}

pub struct SlidesState {
    pub root_dir: PathBuf,
    pub current_dir: PathBuf,
    pub state_path: PathBuf,
    pub entries: Vec<SlideEntry>,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub dir_cursor_stack: Vec<(usize, usize)>,
    pub open_doc: Option<OpenPdfDoc>,
    pub last_pages: HashMap<String, u32>,
    pub page_cache: Arc<Mutex<BoundedByteCache<Arc<(u32, u32, Vec<u8>)>>>>,
    prefetch_slot: Arc<(Mutex<Option<PrefetchReq>>, Condvar)>,
    pub last_error: Option<String>,
}

impl SlidesState {
    pub fn new(root_dir: PathBuf, state_path: PathBuf) -> Self {
        let last_pages = load_last_pages(&state_path);
        let page_cache: Arc<Mutex<BoundedByteCache<Arc<(u32, u32, Vec<u8>)>>>> = Arc::new(Mutex::new(BoundedByteCache::new(16 * 1024 * 1024)));
        let prefetch_slot: Arc<(Mutex<Option<PrefetchReq>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        {
            let cache_bg = Arc::clone(&page_cache);
            let slot_bg = Arc::clone(&prefetch_slot);
            let _ = std::thread::Builder::new()
                .name("ultrax-pdf-prefetch".into())
                .spawn(move || loop {
                    let req = {
                        let (lock, cvar) = &*slot_bg;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while guard.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.take()
                    };
                    let Some(req) = req else { continue };
                    for page in req.pages {
                        if let Ok(g) = slot_bg.0.lock() {
                            if g.is_some() {
                                break;
                            }
                        }
                        let key = format!("{}#p{}@{}x{}", req.rel_key, page, req.box_w, req.box_h);
                        let already = cache_bg
                            .lock()
                            .ok()
                            .map(|c| c.get(&key).is_some())
                            .unwrap_or(false);
                        if already {
                            continue;
                        }
                        if let Ok((iw, ih, rgba)) = render_pdf_page_rgba(&req.path, page, req.box_w, req.box_h, req.aspect) {
                            let bytes = rgba.len();
                            if let Ok(mut c) = cache_bg.lock() {
                                c.insert(key, bytes, Arc::new((iw, ih, rgba)));
                            }
                        }
                    }
                });
        }
        let mut st = Self {
            current_dir: root_dir.clone(),
            root_dir,
            state_path,
            entries: Vec::new(),
            selected_idx: 0,
            scroll_offset: 0,
            dir_cursor_stack: Vec::new(),
            open_doc: None,
            last_pages,
            page_cache,
            prefetch_slot,
            last_error: None,
        };
        st.refresh_entries();
        st
    }

    pub fn breadcrumb(&self) -> String {
        if self.current_dir == self.root_dir {
            "Slides".into()
        } else if let Ok(rel) = self.current_dir.strip_prefix(&self.root_dir) {
            format!("Slides / {}", rel.to_string_lossy().replace('/', " / "))
        } else {
            "Slides".into()
        }
    }

    pub fn refresh_entries(&mut self) {
        let mut dirs = Vec::new();
        let mut pdfs = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.current_dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let is_dir = path.is_dir();
                if !is_dir && !name.to_ascii_lowercase().ends_with(".pdf") {
                    continue;
                }
                let rel_key = path
                    .strip_prefix(&self.root_dir)
                    .map(|r| r.to_string_lossy().to_string())
                    .unwrap_or_else(|_| name.clone());
                let size_bytes = if is_dir { 0 } else { ent.metadata().map(|m| m.len()).unwrap_or(0) };
                let last_page = self.last_pages.get(&rel_key).copied();
                let item = SlideEntry {
                    name,
                    path,
                    rel_key,
                    is_dir,
                    size_bytes,
                    last_page,
                };
                if is_dir {
                    dirs.push(item);
                } else {
                    pdfs.push(item);
                }
            }
        }
        dirs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        pdfs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        dirs.extend(pdfs);
        self.entries = dirs;
        if self.entries.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else {
            self.selected_idx = self.selected_idx.min(self.entries.len() - 1);
            self.clamp_scroll(8);
        }
    }

    pub fn clamp_scroll(&mut self, visible_rows: usize) {
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + visible_rows {
            self.scroll_offset = self.selected_idx + 1 - visible_rows;
        }
    }

        /// Opens a specific PDF path directly (used by linked card-to-source jumps — §07, UX2).
    pub fn open_path(&mut self, path: &Path) -> Result<String, String> {
        if !path.is_file() {
            return Err(format!("Linked PDF not found: {}", path.display()));
        }
        let rel_key = path
            .strip_prefix(&self.root_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        let (page_count, aspect) = probe_pdf_info(path).unwrap_or((1, 16.0 / 9.0));
        let last_pg = self
            .last_pages
            .get(&rel_key)
            .copied()
            .unwrap_or(1)
            .clamp(1, page_count.max(1));
        let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("PDF").to_string();
        self.open_doc = Some(OpenPdfDoc {
            title,
            show_hud: true,
            hud_deadline: Some(Instant::now() + Duration::from_millis(2600)),
            path: path.to_path_buf(),
            rel_key,
            page_count: page_count.max(1),
            current_page: last_pg,
            aspect,
            zoom: 1.0,
            pan_x: 0,
            pan_y: 0,
            night_invert: false,
        });
        Ok(format!("Opened {}", path.file_name().and_then(|s| s.to_str()).unwrap_or("PDF")))
    }

pub fn open_selected(&mut self) -> Result<String, String> {
        let Some(ent) = self.entries.get(self.selected_idx).cloned() else {
            return Err("No PDFs in /data/study/Slides".into());
        };
        if ent.is_dir {
            self.dir_cursor_stack.push((self.selected_idx, self.scroll_offset));
            self.current_dir = ent.path;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.refresh_entries();
            return Ok(format!("Opened folder {}", ent.name));
        }
        let (page_count, aspect) = probe_pdf_info(&ent.path)?;
        let saved = self
            .last_pages
            .get(&ent.rel_key)
            .copied()
            .unwrap_or(1)
            .clamp(1, page_count.max(1));
        let title = ent
            .name
            .strip_suffix(".pdf")
            .or_else(|| ent.name.strip_suffix(".PDF"))
            .unwrap_or(&ent.name)
            .to_string();
        self.open_doc = Some(OpenPdfDoc {
            path: ent.path,
            rel_key: ent.rel_key,
            title: title.clone(),
            page_count: page_count.max(1),
            current_page: saved,
            aspect,
            zoom: 1.0,
            pan_x: 0,
            pan_y: 0,
            night_invert: false,
            show_hud: true,
            hud_deadline: Some(Instant::now() + Duration::from_millis(2600)),
        });
        self.last_error = None;
        Ok(format!("Opened {title} (p. {saved}/{page_count})"))
    }

    pub fn go_back_browser(&mut self) -> bool {
        if let Some(doc) = self.open_doc.take() {
            self.last_pages.insert(doc.rel_key, doc.current_page);
            save_last_pages_atomic(&self.state_path, &self.last_pages);
            self.refresh_entries();
            return true;
        }
        if self.current_dir != self.root_dir {
            if let Some(parent) = self.current_dir.parent() {
                self.current_dir = parent.to_path_buf();
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.refresh_entries();
                return true;
            }
        }
        false
    }

    pub fn step_page(&mut self, delta: i32) -> Result<String, String> {
        let Some(doc) = self.open_doc.as_mut() else {
            return Err("No slide open".into());
        };
        let next = (doc.current_page as i32 + delta).clamp(1, doc.page_count as i32) as u32;
        doc.current_page = next;
        doc.pan_x = 0;
        doc.pan_y = 0;
        let key = doc.rel_key.clone();
        let total = doc.page_count;
        self.last_pages.insert(key, next);
        save_last_pages_atomic(&self.state_path, &self.last_pages);
        Ok(format!("Slide {next}/{total}"))
    }

    pub fn cycle_zoom(&mut self) -> Result<String, String> {
        let Some(doc) = self.open_doc.as_mut() else {
            return Err("No slide open".into());
        };
        doc.zoom = if doc.zoom < 1.25 {
            1.5
        } else if doc.zoom < 1.75 {
            2.0
        } else {
            1.0
        };
        if doc.zoom <= 1.01 {
            doc.pan_x = 0;
            doc.pan_y = 0;
        }
        Ok(format!("Zoom {:.1}x", doc.zoom))
    }

    /// Returns the cached base RGBA for the current page (1.0x when unzoomed, or a single crisp
    /// 2.0x high-res base when zoomed) so interactive joystick zoom/pan runs in RAM at ~30 FPS
    /// without re-invoking `pdftoppm` on every zoom step!
    pub fn current_page_rgba(&mut self, fb_w: u32, fb_h: u32) -> Result<Arc<(u32, u32, Vec<u8>)>, String> {
        let Some(doc) = self.open_doc.as_ref() else {
            return Err("No slide open".into());
        };
        let render_scale = if doc.zoom > 1.02 { 2.0f32 } else { 1.0f32 };
        let max_w = ((fb_w as f32) * render_scale).round().clamp(64.0, MAX_PDF_DIM as f32) as u32;
        let max_h = ((fb_h as f32) * render_scale).round().clamp(64.0, MAX_PDF_DIM as f32) as u32;
        let fp = pdf_fingerprint(&doc.path);
        let cache_key = format!("{}#{}#p{}@{}x{}", doc.rel_key, fp, doc.current_page, max_w, max_h);
        if let Some(hit) = self.page_cache.lock().ok().and_then(|mut c| c.get_promote(&cache_key).cloned()) {
            return Ok(hit);
        }
        let rendered = Arc::new(render_pdf_page_rgba(&doc.path, doc.current_page, max_w, max_h, doc.aspect)?);
        let bytes = rendered.2.len();
        if let Ok(mut c) = self.page_cache.lock() {
            c.insert(cache_key, bytes, Arc::clone(&rendered));
        }
        Ok(rendered)
    }

    pub fn clear_cache(&mut self) {
        if let Ok(mut c) = self.page_cache.lock() {
            c.clear();
        }
    }

    pub fn schedule_prefetch(&self, view_w: u32, view_h: u32) {
        let Some(doc) = &self.open_doc else { return };
        if doc.zoom > 1.05 {
            return;
        }
        let mut pages = Vec::new();
        if doc.current_page < doc.page_count {
            pages.push(doc.current_page + 1);
        }
        if doc.current_page > 1 {
            pages.push(doc.current_page - 1);
        }
        if pages.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.prefetch_slot;
        if let Ok(mut g) = lock.lock() {
            *g = Some(PrefetchReq {
                path: doc.path.clone(),
                rel_key: doc.rel_key.clone(),
                pages,
                box_w: view_w,
                box_h: view_h,
                aspect: doc.aspect,
            });
            cvar.notify_one();
        }
    }

    pub fn jump_to_page(&mut self, target: u32) -> Result<String, String> {
        let Some(doc) = self.open_doc.as_mut() else {
            return Err("No slide open".into());
        };
        let clamped = target.clamp(1, doc.page_count.max(1));
        doc.current_page = clamped;
        doc.pan_x = 0;
        doc.pan_y = 0;
        doc.show_hud = true;
        doc.hud_deadline = Some(Instant::now() + Duration::from_millis(2600));
        let rel = doc.rel_key.clone();
        let total = doc.page_count;
        self.last_pages.insert(rel, clamped);
        self.save_last_pages_file();
        Ok(format!("Slide {clamped} / {total}"))
    }

    pub fn jump_first(&mut self) -> Result<String, String> {
        self.jump_to_page(1)
    }

    pub fn jump_one_third(&mut self) -> Result<String, String> {
        let pc = self.open_doc.as_ref().map(|d| d.page_count).unwrap_or(1);
        self.jump_to_page(((pc as f32) / 3.0).round().max(1.0) as u32)
    }

    pub fn jump_two_thirds(&mut self) -> Result<String, String> {
        let pc = self.open_doc.as_ref().map(|d| d.page_count).unwrap_or(1);
        self.jump_to_page(((pc as f32) * 2.0 / 3.0).round().max(1.0) as u32)
    }

    pub fn jump_last(&mut self) -> Result<String, String> {
        let pc = self.open_doc.as_ref().map(|d| d.page_count).unwrap_or(1);
        self.jump_to_page(pc)
    }

    pub fn adjust_zoom_delta(&mut self, delta: f32) -> bool {
        let Some(doc) = self.open_doc.as_mut() else { return false };
        let next = (doc.zoom + delta).clamp(1.0, 3.0);
        if (next - doc.zoom).abs() < 0.005 {
            return false;
        }
        doc.zoom = next;
        if doc.zoom <= 1.01 {
            doc.zoom = 1.0;
            doc.pan_x = 0;
            doc.pan_y = 0;
        }
        true
    }

    pub fn pan_by(&mut self, dx: i32, dy: i32, view_w: u32, view_h: u32) -> bool {
        let Some(doc) = self.open_doc.as_mut() else { return false };
        if doc.zoom <= 1.01 {
            return false;
        }
        let max_px = ((view_w as f32 * (doc.zoom - 1.0)) * 0.5).round() as i32;
        let max_py = ((view_h as f32 * (doc.zoom - 1.0)) * 0.5).round() as i32;
        let nx = (doc.pan_x + dx).clamp(-max_px, max_px);
        let ny = (doc.pan_y + dy).clamp(-max_py, max_py);
        if nx == doc.pan_x && ny == doc.pan_y {
            return false;
        }
        doc.pan_x = nx;
        doc.pan_y = ny;
        true
    }

    pub fn reset_zoom(&mut self) -> bool {
        let Some(doc) = self.open_doc.as_mut() else { return false };
        if doc.zoom <= 1.01 && doc.pan_x == 0 && doc.pan_y == 0 {
            return false;
        }
        doc.zoom = 1.0;
        doc.pan_x = 0;
        doc.pan_y = 0;
        true
    }

    pub fn tick_hud_timeout(&mut self) -> bool {
        let Some(doc) = self.open_doc.as_mut() else { return false };
        if doc.show_hud {
            if let Some(dl) = doc.hud_deadline {
                if Instant::now() >= dl {
                    doc.show_hud = false;
                    doc.hud_deadline = None;
                    return true;
                }
            }
        }
        false
    }

    pub fn toggle_hud(&mut self) {
        if let Some(doc) = self.open_doc.as_mut() {
            doc.show_hud = !doc.show_hud;
            doc.hud_deadline = if doc.show_hud {
                Some(Instant::now() + Duration::from_millis(2600))
            } else {
                None
            };
        }
    }
}

pub fn parse_pdfinfo_output(raw: &str) -> Result<(u32, f32), String> {
    let mut pages: Option<u32> = None;
    let mut aspect: f32 = 4.0 / 3.0;
    for line in raw.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Pages:") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                pages = Some(n.max(1));
            }
        } else if let Some(rest) = l.strip_prefix("Page size:") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 3 && parts[1] == "x" {
                if let (Ok(w), Ok(h)) = (parts[0].parse::<f32>(), parts[2].parse::<f32>()) {
                    if w > 1.0 && h > 1.0 {
                        aspect = (w / h).clamp(0.3, 4.0);
                    }
                }
            }
        }
    }
    pages.map(|p| (p, aspect)).ok_or_else(|| "pdfinfo: Pages count not found".into())
}

pub fn probe_pdf_info(path: &Path) -> Result<(u32, f32), String> {
    let out = Command::new("pdfinfo")
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("pdfinfo unavailable: {e}"))?;
    if !out.status.success() {
        return Err(format!("pdfinfo failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse_pdfinfo_output(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_ppm_p6(data: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if data.len() < 11 || &data[0..2] != b"P6" {
        return Err("invalid PPM P6 header".into());
    }
    let mut i = 2usize;
    let mut tokens = Vec::with_capacity(3);
    while tokens.len() < 3 && i < data.len() {
        while i < data.len() && data[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < data.len() && data[i] == b'#' {
            while i < data.len() && data[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < data.len() && !data[i].is_ascii_whitespace() && data[i] != b'#' {
            i += 1;
        }
        if start < i {
            tokens.push(std::str::from_utf8(&data[start..i]).map_err(|_| "bad utf8 in PPM")?);
        }
    }
    if tokens.len() != 3 || i >= data.len() {
        return Err("truncated PPM header".into());
    }
    // Skip single whitespace byte separating maxval from binary RGB pixels
    i += 1;
    let w: u32 = tokens[0].parse().map_err(|_| "bad PPM width")?;
    let h: u32 = tokens[1].parse().map_err(|_| "bad PPM height")?;
    let maxv: u32 = tokens[2].parse().map_err(|_| "bad PPM maxval")?;
    if w == 0 || h == 0 || w > MAX_PDF_DIM || h > MAX_PDF_DIM || maxv != 255 {
        return Err(format!("unsupported PPM dims/maxval: {w}x{h} max={maxv}"));
    }
    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|p| p.checked_mul(3))
        .ok_or_else(|| "PPM pixel overflow".to_string())?;
    if data.len().saturating_sub(i) < need {
        return Err("truncated PPM pixel payload".into());
    }
    let rgb = &data[i..i + need];
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    Ok((w, h, rgba))
}

pub fn render_pdf_page_rgba(
    path: &Path,
    page: u32,
    max_w: u32,
    max_h: u32,
    aspect: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let a = aspect.clamp(0.3, 4.0);
    let box_aspect = (max_w as f32) / (max_h.max(1) as f32);
    let (tw, th) = if a >= box_aspect {
        let w = max_w.max(64);
        let h = ((w as f32) / a).round().max(64.0) as u32;
        (w, h)
    } else {
        let h = max_h.max(64);
        let w = ((h as f32) * a).round().max(64.0) as u32;
        (w, h)
    };
    let page_s = page.max(1).to_string();
    let mut child = Command::new("pdftoppm")
        .args([
            "-f",
            &page_s,
            "-l",
            &page_s,
            "-scale-to-x",
            &tw.to_string(),
            "-scale-to-y",
            &th.to_string(),
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("pdftoppm unavailable: {e}"))?;
    let mut buf = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        out.by_ref()
            .take((MAX_PPM_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("pdftoppm read failed: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("pdftoppm wait failed: {e}"))?;
    if buf.len() > MAX_PPM_BYTES {
        return Err("pdftoppm output exceeded 32 MiB safety cap".into());
    }
    if !status.success() {
        return Err("pdftoppm exited with non-zero status".into());
    }
    parse_ppm_p6(&buf)
}

fn load_last_pages(path: &Path) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let l = line.trim().trim_end_matches(',');
        let Some((k, v)) = l.rsplit_once(':') else { continue };
        let key = k.trim().trim_matches('"').replace("\\\"", "\"");
        if let Ok(p) = v.trim().parse::<u32>() {
            if !key.is_empty() && p >= 1 {
                out.insert(key, p);
            }
        }
    }
    out
}

fn save_last_pages_atomic(path: &Path, map: &HashMap<String, u32>) {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut body = String::from("{\n");
    for (idx, k) in keys.iter().enumerate() {
        let esc = k.replace('"', "\\\"");
        let comma = if idx + 1 < keys.len() { "," } else { "" };
        body.push_str(&format!("  \"{esc}\": {}{comma}\n", map[*k]));
    }
    body.push_str("}\n");
    let tmp = path.with_extension("json.tmp");
    if let Ok(mut f) = std::fs::File::create(&tmp) {
        use std::io::Write;
        if f.write_all(body.as_bytes()).is_ok() && f.sync_all().is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ppm_p6_with_comments_and_bounds() {
        let mut raw = b"P6\n# generated by pdftoppm\n2 1\n255\n".to_vec();
        raw.extend_from_slice(&[10, 20, 30, 40, 50, 60]);
        let (w, h, rgba) = parse_ppm_p6(&raw).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);
        assert!(parse_ppm_p6(b"P5\n2 1\n255\n123456").is_err());
    }

    #[test]
    fn parse_pdfinfo_pages_and_aspect() {
        let sample = "Title: Lecture 9\nPages:          42\nPage size:      960 x 540 pts\n";
        let (pages, aspect) = parse_pdfinfo_output(sample).unwrap();
        assert_eq!(pages, 42);
        assert!((aspect - (960.0 / 540.0)).abs() < 0.01);
    }

    #[test]
    fn slides_state_persists_last_page_and_lists_subdirs() {
        let dir = std::env::temp_dir().join(format!("ultrax_slides_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let slides_dir = dir.join("Slides");
        std::fs::create_dir_all(slides_dir.join("Genetics")).unwrap();
        std::fs::write(slides_dir.join("Genetics/L9.pdf"), b"%PDF-1.4").unwrap();
        let state_path = dir.join("slides_state.json");
        let mut st = SlidesState::new(slides_dir.clone(), state_path.clone());
        assert_eq!(st.entries.len(), 1);
        assert!(st.entries[0].is_dir);
        assert_eq!(st.entries[0].name, "Genetics");
        st.last_pages.insert("Genetics/L9.pdf".into(), 14);
        save_last_pages_atomic(&state_path, &st.last_pages);
        let st2 = SlidesState::new(slides_dir, state_path);
        assert_eq!(st2.last_pages.get("Genetics/L9.pdf"), Some(&14));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl SlidesState {
    fn save_last_pages_file(&self) {
        let mut s = String::from("{\n");
        let len = self.last_pages.len();
        for (i, (k, v)) in self.last_pages.iter().enumerate() {
            let esc = k.replace('\\', "\\\\").replace('"', "\\\"");
            s.push_str(&format!("  \"{esc}\": {v}{}\n", if i + 1 < len { "," } else { "" }));
        }
        s.push_str("}\n");
        let tmp = self.state_path.with_extension("json.tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &self.state_path);
        }
    }
}

fn pdf_fingerprint(path: &Path) -> String {
    if let Ok(m) = std::fs::metadata(path) {
        let sz = m.len();
        let mt = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{sz}:{mt}")
    } else {
        "0:0".to_string()
    }
}
