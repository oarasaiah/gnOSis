#![allow(dead_code)]
//! Offline Reader (Markdown/TXT/CSV/TSV) & Goodnotes/Notability incremental backup state (§17, NOTES1).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Maximum document byte size opened by Reader before allocation (4 MiB).
pub const READER_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum logical lines supported in a single Reader plain-text/Markdown file.
pub const READER_MAX_TEXT_LINES: usize = 50_000;
/// Maximum data rows supported in a single Reader CSV/TSV table.
pub const READER_MAX_TABLE_ROWS: usize = 25_000;
/// Maximum columns supported in a single Reader CSV/TSV table.
pub const READER_MAX_TABLE_COLS: usize = 256;
/// Maximum total cells (headers + data cells) supported in a single Reader table.
pub const READER_MAX_TABLE_CELLS: usize = 250_000;
const GLYPH_CACHE_MAX_NON_ASCII: usize = 2048;

fn format_bytes_human(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const KIB: u64 = 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Resolves the table field delimiter for a path case-insensitively (`.tsv`/`.TSV` -> tab, else comma).
pub fn delimiter_for_path(path: &Path) -> u8 {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("tsv") => b'\t',
        _ => b',',
    }
}

/// Reads a regular, non-symlink UTF-8 document with an explicit byte limit enforced BEFORE allocation.
pub fn read_bounded_utf8_file(path: &Path, max_bytes: u64) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Stat document: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Refusing non-regular or symlink document".into());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "Document too large for Reader ({}; max {})",
            format_bytes_human(meta.len()),
            format_bytes_human(max_bytes),
        ));
    }
    let file = File::open(path).map_err(|e| format!("Open document: {e}"))?;
    let cap = meta.len().min(max_bytes) as usize;
    let mut buf = Vec::with_capacity(cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read document: {e}"))?;
    if (buf.len() as u64) > max_bytes {
        return Err(format!(
            "Document too large for Reader (exceeds {} limit)",
            format_bytes_human(max_bytes),
        ));
    }
    String::from_utf8(buf).map_err(|_| "Document is not valid UTF-8 text".into())
}

/// Splits UTF-8 text into logical lines, rejecting inputs over `max_lines` BEFORE allocating the line Vec.
pub fn parse_text_lines(raw: &str, max_lines: usize) -> Result<Vec<String>, String> {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut count = 0usize;
    for _ in clean.lines() {
        count += 1;
        if count > max_lines {
            return Err(format!(
                "Document exceeds Reader limit ({max_lines} lines max); split the file to view all lines"
            ));
        }
    }
    let mut lines = Vec::with_capacity(count);
    for line in clean.lines() {
        lines.push(line.to_string());
    }
    Ok(lines)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrappedLineSpan {
    pub logical_line: usize,
    pub byte_start: usize,
    pub byte_end: usize,
}

impl WrappedLineSpan {
    #[inline]
    pub fn slice<'a>(&self, lines: &'a [String]) -> &'a str {
        lines
            .get(self.logical_line)
            .and_then(|line| line.get(self.byte_start..self.byte_end))
            .unwrap_or("")
    }
}

/// Wraps logical text lines into visual spans fitting within `max_width` using `char_width`.
/// Never splits UTF-8 codepoints, never skips or collapses whitespace, preserves blank lines,
/// and always makes forward progress on unbroken words (ASCII or multi-byte Unicode).
pub fn wrap_logical_lines<F>(
    lines: &[String],
    max_width: f32,
    mut char_width: F,
) -> Vec<WrappedLineSpan>
where
    F: FnMut(char) -> f32,
{
    let limit = if max_width.is_finite() && max_width > 0.0 {
        max_width
    } else {
        1.0
    };
    let mut out = Vec::with_capacity(lines.len());
    for (logical_line, line) in lines.iter().enumerate() {
        if line.is_empty() {
            out.push(WrappedLineSpan {
                logical_line,
                byte_start: 0,
                byte_end: 0,
            });
            continue;
        }
        let mut line_start = 0usize;
        while line_start < line.len() {
            let mut width = 0.0f32;
            let mut char_count = 0usize;
            let mut seen_non_ws = false;
            let mut last_break: Option<usize> = None;
            let mut broke_at: Option<usize> = None;

            for (rel_idx, ch) in line[line_start..].char_indices() {
                let abs_idx = line_start + rel_idx;
                let abs_end = abs_idx + ch.len_utf8();
                let cw = {
                    let raw_w = char_width(ch);
                    if raw_w.is_finite() && raw_w > 0.0 {
                        raw_w
                    } else {
                        0.0
                    }
                };

                if char_count > 0 && width + cw > limit {
                    let break_pos = match last_break {
                        Some(brk) if brk > line_start && brk <= abs_idx => brk,
                        _ => abs_idx,
                    };
                    broke_at = Some(break_pos);
                    break;
                }

                width += cw;
                char_count += 1;
                if ch.is_whitespace() {
                    if seen_non_ws {
                        last_break = Some(abs_end);
                    }
                } else {
                    seen_non_ws = true;
                }
            }

            let byte_end = broke_at.unwrap_or(line.len());
            debug_assert!(byte_end > line_start);
            debug_assert!(line.is_char_boundary(line_start));
            debug_assert!(line.is_char_boundary(byte_end));
            out.push(WrappedLineSpan {
                logical_line,
                byte_start: line_start,
                byte_end,
            });
            line_start = byte_end;
        }
    }
    out
}

/// O(1) lightweight identity signature for cached wrapped text layouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderTextDocSig {
    pub doc_gen: u64,
    pub lines_ptr: usize,
    pub line_count: usize,
    pub first_len: usize,
    pub last_len: usize,
    pub first_head: [u8; 16],
    pub last_tail: [u8; 16],
}

impl ReaderTextDocSig {
    pub fn from_lines(doc_gen: u64, lines: &[String]) -> Self {
        let mut first_head = [0u8; 16];
        let mut last_tail = [0u8; 16];
        let first_len = if let Some(first) = lines.first() {
            let b = first.as_bytes();
            let n = b.len().min(16);
            first_head[..n].copy_from_slice(&b[..n]);
            b.len()
        } else {
            0
        };
        let last_len = if let Some(last) = lines.last() {
            let b = last.as_bytes();
            let n = b.len().min(16);
            let start = b.len() - n;
            last_tail[..n].copy_from_slice(&b[start..]);
            b.len()
        } else {
            0
        };
        Self {
            doc_gen,
            lines_ptr: lines.as_ptr() as usize,
            line_count: lines.len(),
            first_len,
            last_len,
            first_head,
            last_tail,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderWrapKey {
    pub sig: ReaderTextDocSig,
    pub wrap_w_tenths: u32,
    pub font_px_tenths: u32,
    pub weight: u16,
}

#[derive(Debug, Clone)]
pub struct ReaderTextWrapCache {
    pub key: ReaderWrapKey,
    pub spans: Vec<WrappedLineSpan>,
}

/// Bounded per-character width cache keyed by `(font_px_tenths, weight)` to avoid repeated text shaping.
#[derive(Debug, Clone)]
pub struct ReaderGlyphWidthCache {
    font_px_tenths: u32,
    weight: u16,
    bars_w: f32,
    space_w: f32,
    ascii: [f32; 128],
    ascii_filled: [bool; 128],
    extra: HashMap<char, f32>,
}

impl Default for ReaderGlyphWidthCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ReaderGlyphWidthCache {
    pub fn new() -> Self {
        Self {
            font_px_tenths: 0,
            weight: 0,
            bars_w: 0.0,
            space_w: 6.0,
            ascii: [0.0; 128],
            ascii_filled: [false; 128],
            extra: HashMap::new(),
        }
    }

    pub fn prepare<F>(&mut self, font_px: f32, weight: u16, mut measure: F)
    where
        F: FnMut(&str) -> f32,
    {
        let px_tenths = (font_px * 10.0).round().max(1.0) as u32;
        if self.font_px_tenths == px_tenths && self.weight == weight {
            return;
        }
        self.font_px_tenths = px_tenths;
        self.weight = weight;
        self.ascii_filled = [false; 128];
        self.extra.clear();
        self.bars_w = measure("||").max(0.0);
        let sp = measure("| |") - self.bars_w;
        self.space_w = if sp.is_finite() && sp > 0.5 {
            sp
        } else {
            (font_px * 0.28).max(2.0)
        };
    }

    pub fn width_of<F>(&mut self, ch: char, font_px: f32, mut measure: F) -> f32
    where
        F: FnMut(&str) -> f32,
    {
        if ch == '\r' {
            return 0.0;
        }
        if ch == ' ' {
            return self.space_w;
        }
        if ch == '\t' {
            return self.space_w * 4.0;
        }
        let code = ch as u32;
        if code < 128 {
            let idx = code as usize;
            if self.ascii_filled[idx] {
                return self.ascii[idx];
            }
            let buf = [b'|', code as u8, b'|'];
            let s = std::str::from_utf8(&buf).unwrap_or("| |");
            let d = (measure(s) - self.bars_w).max(0.0);
            let w = if d.is_finite() && d > 0.0 {
                d
            } else if ch.is_control() {
                0.0
            } else {
                self.space_w
            };
            self.ascii[idx] = w;
            self.ascii_filled[idx] = true;
            return w;
        }
        if let Some(&w) = self.extra.get(&ch) {
            return w;
        }
        if self.extra.len() >= GLYPH_CACHE_MAX_NON_ASCII {
            return font_px.max(4.0);
        }
        let mut s = String::with_capacity(ch.len_utf8() + 2);
        s.push('|');
        s.push(ch);
        s.push('|');
        let d = (measure(&s) - self.bars_w).max(0.0);
        let w = if d.is_finite() { d } else { font_px.max(4.0) };
        self.extra.insert(ch, w);
        w
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDocument {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub frozen_header: bool,
}

impl TableDocument {
    pub fn parse_delimited(raw: &str, delimiter: u8, max_rows: usize) -> Result<Self, String> {
        Self::parse_delimited_bounded(
            raw,
            delimiter,
            max_rows,
            READER_MAX_TABLE_COLS,
            READER_MAX_TABLE_CELLS,
        )
    }

    pub fn parse_delimited_bounded(
        raw: &str,
        delimiter: u8,
        max_rows: usize,
        max_cols: usize,
        max_cells: usize,
    ) -> Result<Self, String> {
        let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .flexible(true)
            .has_headers(true)
            .from_reader(clean.as_bytes());
        let headers: Vec<String> = rdr
            .headers()
            .map_err(|e| format!("parse table headers: {e}"))?
            .iter()
            .map(|s| s.to_string())
            .collect();
        if headers.len() > max_cols {
            return Err(format!(
                "Table exceeds Reader limit ({max_cols} columns max)"
            ));
        }
        let mut total_cells = headers.len();
        if total_cells > max_cells {
            return Err(format!(
                "Table exceeds Reader limit ({max_cells} cells max)"
            ));
        }
        let mut rows = Vec::new();
        for rec in rdr.records() {
            let r = rec.map_err(|e| format!("parse table row {}: {e}", rows.len() + 2))?;
            if rows.len() >= max_rows {
                return Err(format!(
                    "Table exceeds Reader limit ({max_rows} rows max); split the file to view all rows"
                ));
            }
            if r.len() > max_cols {
                return Err(format!(
                    "Table row {} exceeds Reader limit ({max_cols} columns max)",
                    rows.len() + 2
                ));
            }
            total_cells = total_cells.saturating_add(r.len());
            if total_cells > max_cells {
                return Err(format!(
                    "Table exceeds Reader limit ({max_cells} cells max)"
                ));
            }
            rows.push(r.iter().map(|s| s.to_string()).collect());
        }
        Ok(Self {
            headers,
            rows,
            frozen_header: true,
        })
    }

    pub fn col_count(&self) -> usize {
        self.headers
            .len()
            .max(self.rows.iter().map(Vec::len).max().unwrap_or(0))
    }

    pub fn header_label(&self, col: usize) -> String {
        match self.headers.get(col) {
            Some(h) if !h.is_empty() => h.clone(),
            _ => format!("Col {}", col + 1),
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.rows
            .get(row)
            .and_then(|r| r.get(col))
            .map(String::as_str)
            .unwrap_or("")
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

    #[test]
    fn reader_delimiter_case_insensitive_and_limits_reject_without_silent_loss() {
        assert_eq!(delimiter_for_path(Path::new("Books/table.TSV")), b'\t');
        assert_eq!(delimiter_for_path(Path::new("Books/table.tsv")), b'\t');
        assert_eq!(delimiter_for_path(Path::new("Books/table.Tsv")), b'\t');
        assert_eq!(delimiter_for_path(Path::new("Books/rows.csv")), b',');
        assert_eq!(delimiter_for_path(Path::new("Books/rows.CSV")), b',');

        // Header + 2001 rows must preserve the 2001st row intact
        let mut csv_buf = String::from("Id,Label\n");
        for i in 1..=2001 {
            csv_buf.push_str(&format!("{i},row_{i}\n"));
        }
        let tbl = TableDocument::parse_delimited(&csv_buf, b',', READER_MAX_TABLE_ROWS).unwrap();
        assert_eq!(tbl.rows.len(), 2001);
        assert_eq!(tbl.cell(2000, 0), "2001");
        assert_eq!(tbl.cell(2000, 1), "row_2001");

        // Exceeding row limit must return explicit Err instead of silently truncating
        let row_err = TableDocument::parse_delimited(&csv_buf, b',', 2000).unwrap_err();
        assert!(row_err.contains("2000"), "expected row limit error, got: {row_err}");

        // Exceeding column or cell limit must return explicit Err
        let col_err = TableDocument::parse_delimited_bounded("a,b,c,d\n1,2,3,4\n", b',', 10, 3, 100)
            .unwrap_err();
        assert!(col_err.contains("3 columns"), "expected col limit error, got: {col_err}");
        let cell_err = TableDocument::parse_delimited_bounded("a,b\n1,2\n3,4\n", b',', 10, 10, 5)
            .unwrap_err();
        assert!(cell_err.contains("5 cells"), "expected cell limit error, got: {cell_err}");

        // 5002 lines preserved; exceeding max_lines returns explicit Err
        let mut txt_buf = String::new();
        for i in 1..=5002 {
            txt_buf.push_str(&format!("line_{i}\n"));
        }
        let lines = parse_text_lines(&txt_buf, READER_MAX_TEXT_LINES).unwrap();
        assert_eq!(lines.len(), 5002);
        assert_eq!(lines[5001], "line_5002");
        let line_err = parse_text_lines(&txt_buf, 5000).unwrap_err();
        assert!(line_err.contains("5000"), "expected line limit error, got: {line_err}");

        // Bounded file read rejects oversized and invalid UTF-8 cleanly
        let dir = std::env::temp_dir().join(format!("gnosis_reader_limits_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.txt");
        let f = File::create(&big).unwrap();
        f.set_len(2048).unwrap();
        drop(f);
        let size_err = read_bounded_utf8_file(&big, 1024).unwrap_err();
        assert!(size_err.contains("too large"), "expected size limit error, got: {size_err}");

        let bad_utf8 = dir.join("bad.txt");
        std::fs::write(&bad_utf8, &[0xff, 0xfe, 0xfd]).unwrap();
        let utf8_err = read_bounded_utf8_file(&bad_utf8, 1024).unwrap_err();
        assert!(utf8_err.contains("UTF-8"), "expected UTF-8 error, got: {utf8_err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_wrap_logical_lines_preserves_utf8_whitespace_and_final_marker() {
        let lines = vec![
            "    indented   multi-space  line".to_string(),
            String::new(),
            "alpha βγδ 日本語テスト文字列すごく長い単語🧬🔬🚀FINAL_MARKER".to_string(),
            "\ttabbed\tcontent".to_string(),
        ];

        // Normal width: must wrap into multiple spans and reconstruct every logical line verbatim
        let spans = wrap_logical_lines(&lines, 12.0, |ch| {
            if ch == '\t' {
                4.0
            } else if ch.is_ascii() {
                1.0
            } else {
                2.0
            }
        });
        assert!(spans.len() > lines.len(), "expected wrapping into multiple visual spans");
        for (li, orig) in lines.iter().enumerate() {
            let rebuilt: String = spans
                .iter()
                .filter(|sp| sp.logical_line == li)
                .map(|sp| sp.slice(&lines))
                .collect();
            assert_eq!(rebuilt, *orig, "lossless reconstruction failed for logical line {li}");
        }
        let assert_line2_final_marker = |wrapped: &[WrappedLineSpan], label: &str| {
            let line2_spans: Vec<(usize, WrappedLineSpan)> = wrapped
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, sp)| sp.logical_line == 2)
                .collect();
            assert!(
                !line2_spans.is_empty(),
                "{label}: expected at least one span for logical line 2"
            );
            for pair in line2_spans.windows(2) {
                assert_eq!(
                    pair[0].0 + 1,
                    pair[1].0,
                    "{label}: logical line 2 spans must be adjacent in output order"
                );
                assert_eq!(
                    pair[0].1.byte_end,
                    pair[1].1.byte_start,
                    "{label}: logical line 2 spans must be contiguous in byte order"
                );
            }
            assert_eq!(
                line2_spans.first().unwrap().1.byte_start,
                0,
                "{label}: logical line 2 must start at byte 0"
            );
            assert_eq!(
                line2_spans.last().unwrap().1.byte_end,
                lines[2].len(),
                "{label}: logical line 2 must end at full line length"
            );
            let combined: String = line2_spans
                .iter()
                .map(|(_, sp)| sp.slice(&lines))
                .collect();
            assert!(
                combined.ends_with("FINAL_MARKER"),
                "{label}: expected FINAL_MARKER at end of combined adjacent spans for logical line 2, got: {combined:?}"
            );
        };
        assert_line2_final_marker(&spans, "normal wrap");

        // Extreme narrow width smaller than a single multi-byte glyph: must still make forward progress
        let narrow_spans = wrap_logical_lines(&lines, 0.5, |_| 2.0);
        for (li, orig) in lines.iter().enumerate() {
            let rebuilt: String = narrow_spans
                .iter()
                .filter(|sp| sp.logical_line == li)
                .map(|sp| sp.slice(&lines))
                .collect();
            assert_eq!(rebuilt, *orig, "narrow wrap reconstruction failed for line {li}");
        }
        assert_line2_final_marker(&narrow_spans, "narrow wrap");
    }
}
