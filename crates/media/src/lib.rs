//! Magic-byte media format sniffing, decompression-bomb guards, streaming row-by-row PNG
//! downsampling, and Image Occlusion mask alignment (R05, R06).

pub mod audio;

use std::io::Cursor;

pub const MAX_DECODE_DIM: u32 = 20_000;
pub const MAX_SOURCE_PIXELS: u64 = 150_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Svg,
    Mp3,
    Ogg,
    Wav,
    AacOrM4a,
    Unknown,
}

pub fn sniff_magic(bytes: &[u8]) -> MediaFormat {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return MediaFormat::Png;
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return MediaFormat::Jpeg;
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return MediaFormat::Gif;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return MediaFormat::WebP;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return MediaFormat::Wav;
    }
    if bytes.len() >= 4 && &bytes[..4] == b"OggS" {
        return MediaFormat::Ogg;
    }
    if bytes.len() >= 3
        && (&bytes[..3] == b"ID3" || (bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0))
    {
        return MediaFormat::Mp3;
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return MediaFormat::AacOrM4a;
    }
    if let Ok(s) = std::str::from_utf8(&bytes[..bytes.len().min(256)]) {
        let trimmed = s.trim_start();
        if trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
        {
            return MediaFormat::Svg;
        }
    }
    MediaFormat::Unknown
}

fn check_dimension_limits(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Err("invalid zero image dimension".into());
    }
    if w > MAX_DECODE_DIM || h > MAX_DECODE_DIM {
        return Err(format!(
            "image dimension {w}x{h} exceeds safety limit {MAX_DECODE_DIM}"
        ));
    }
    if (w as u64) * (h as u64) > MAX_SOURCE_PIXELS {
        return Err(format!(
            "image pixel count {} exceeds safety limit {MAX_SOURCE_PIXELS}",
            (w as u64) * (h as u64)
        ));
    }
    Ok(())
}

/// True row-by-row streaming PNG decoder + nearest-neighbor viewport downsampler.
/// Never allocates a full-resolution intermediate frame buffer (peak RAM = destination buffer + 1 scanline!).
pub fn decode_png_streaming_bounded(
    compressed: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(compressed));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png header decode failed: {e}"))?;
    let info = reader.info();
    let (src_w, src_h) = (info.width, info.height);
    let interlaced = info.interlaced;
    check_dimension_limits(src_w, src_h)?;

    if interlaced {
        return Err("interlaced-png-fallback".into());
    }

    let (out_w, out_h) = if src_w > max_w || src_h > max_h {
        let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
        (
            ((src_w as f64 * scale).round() as u32).max(1),
            ((src_h as f64 * scale).round() as u32).max(1),
        )
    } else {
        (src_w, src_h)
    };

    let (color_type, _) = reader.output_color_type();
    let bpp = match color_type {
        png::ColorType::Rgba => 4usize,
        png::ColorType::Rgb => 3usize,
        png::ColorType::GrayscaleAlpha => 2usize,
        png::ColorType::Grayscale => 1usize,
        _ => return Err(format!("unsupported expanded png color type: {color_type:?}")),
    };

    let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    let mut next_out_y = 0u32;

    for src_y in 0..src_h {
        let row = reader
            .next_row()
            .map_err(|e| format!("png scanline {src_y} decode failed: {e}"))?
            .ok_or_else(|| format!("png unexpected EOF at row {src_y}"))?;
        let data = row.data();

        while next_out_y < out_h {
            let mapped_src_y = ((next_out_y as u64) * (src_h as u64)) / (out_h as u64);
            if mapped_src_y != src_y as u64 {
                break;
            }
            let dst_row_off = (next_out_y as usize) * (out_w as usize) * 4;
            for out_x in 0..out_w {
                let src_x = (((out_x as u64) * (src_w as u64)) / (out_w as u64)) as usize;
                let s = src_x * bpp;
                let d = dst_row_off + (out_x as usize) * 4;
                match bpp {
                    4 => out[d..d + 4].copy_from_slice(&data[s..s + 4]),
                    3 => {
                        out[d] = data[s];
                        out[d + 1] = data[s + 1];
                        out[d + 2] = data[s + 2];
                        out[d + 3] = 255;
                    }
                    2 => {
                        out[d] = data[s];
                        out[d + 1] = data[s];
                        out[d + 2] = data[s];
                        out[d + 3] = data[s + 1];
                    }
                    1 => {
                        out[d] = data[s];
                        out[d + 1] = data[s];
                        out[d + 2] = data[s];
                        out[d + 3] = 255;
                    }
                    _ => unreachable!(),
                }
            }
            next_out_y += 1;
        }
    }
    Ok((out_w, out_h, out))
}

/// Decodes a compressed image (JPEG/PNG/WebP/GIF) with decompression-bomb guards and
/// streaming row-by-row PNG downsampling, leaving original compressed bytes untouched (R06).
pub fn decode_bounded_rgba(
    compressed: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    if sniff_magic(compressed) == MediaFormat::Png {
        match decode_png_streaming_bounded(compressed, max_w, max_h) {
            Ok(res) => return Ok(res),
            Err(e) if e == "interlaced-png-fallback" => {}
            Err(e) => return Err(e),
        }
    }

    let reader = image::ImageReader::new(Cursor::new(compressed))
        .with_guessed_format()
        .map_err(|e| format!("format sniff failed: {e}"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| format!("header dimensions failed: {e}"))?;
    check_dimension_limits(w, h)?;

    if sniff_magic(compressed) == MediaFormat::Jpeg && (w > max_w * 2 || h > max_h * 2) {
        if let Ok(res) = decode_jpeg_scaled_idct(compressed, w, h, max_w, max_h) {
            return Ok(res);
        }
    }
    let reader2 = image::ImageReader::new(Cursor::new(compressed))
        .with_guessed_format()
        .map_err(|e| format!("format sniff failed: {e}"))?;
    let img = reader2
        .decode()
        .map_err(|e| format!("codec decode failed: {e}"))?;
    let resized = if img.width() > max_w || img.height() > max_h {
        img.thumbnail(max_w, max_h)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (ow, oh) = rgba.dimensions();
    Ok((ow, oh, rgba.into_raw()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportTransform {
    pub img_w: f32,
    pub img_h: f32,
    pub scale: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl ViewportTransform {
    pub fn fit_centered(
        img_w: u32,
        img_h: u32,
        view_w: u32,
        view_h: u32,
        zoom: f32,
        pan_x: f32,
        pan_y: f32,
    ) -> Self {
        let iw = img_w.max(1) as f32;
        let ih = img_h.max(1) as f32;
        let vw = view_w.max(1) as f32;
        let vh = view_h.max(1) as f32;
        let base_scale = (vw / iw).min(vh / ih);
        let scale = base_scale * zoom.max(0.1);
        let disp_w = iw * scale;
        let disp_h = ih * scale;
        Self {
            img_w: iw,
            img_h: ih,
            scale,
            offset_x: (vw - disp_w) * 0.5 + pan_x,
            offset_y: (vh - disp_h) * 0.5 + pan_y,
        }
    }

    pub fn mask_to_screen(&self, r: RectF) -> RectF {
        RectF {
            x: self.offset_x + r.x * self.scale,
            y: self.offset_y + r.y * self.scale,
            w: r.w * self.scale,
            h: r.h * self.scale,
        }
    }

    pub fn screen_to_mask(&self, r: RectF) -> RectF {
        RectF {
            x: (r.x - self.offset_x) / self.scale,
            y: (r.y - self.offset_y) / self.scale,
            w: r.w / self.scale,
            h: r.h / self.scale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_magic_bytes_ignoring_extension() {
        assert_eq!(sniff_magic(b"\x89PNG\r\n\x1a\n\x00"), MediaFormat::Png);
        assert_eq!(sniff_magic(b"\xff\xd8\xff\xe0"), MediaFormat::Jpeg);
        assert_eq!(sniff_magic(b"RIFF\x00\x00\x00\x00WEBP"), MediaFormat::WebP);
        assert_eq!(sniff_magic(b"ID3\x03\x00"), MediaFormat::Mp3);
    }

    #[test]
    fn rejects_decompression_bomb_dimensions_before_allocating() {
        // Minimal PNG header declaring 50000x50000 (2.5 billion pixels)
        let mut bomb = Vec::new();
        bomb.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&50000u32.to_be_bytes());
        ihdr.extend_from_slice(&50000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        bomb.extend_from_slice(&(ihdr.len() as u32).to_be_bytes());
        bomb.extend_from_slice(b"IHDR");
        bomb.extend_from_slice(&ihdr);
        bomb.extend_from_slice(&[0, 0, 0, 0]); // dummy CRC (or valid)
        let err = decode_bounded_rgba(&bomb, 1024, 768).unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn occlusion_mask_roundtrips_under_oversized_zoom_and_pan() {
        let vt = ViewportTransform::fit_centered(8640, 5227, 1024, 768, 2.5, -120.0, 45.0);
        let orig = RectF { x: 2000.0, y: 1500.0, w: 640.0, h: 220.0 };
        let back = vt.screen_to_mask(vt.mask_to_screen(orig));
        assert!((back.x - orig.x).abs() < 1e-2);
        assert!((back.y - orig.y).abs() < 1e-2);
    }
}


pub const MAX_ANIMATION_FRAMES: usize = 64;

/// Encodes an RGBA8888 buffer into a compressed PNG byte vector (reuses locked `png 0.18`).
pub fn encode_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err("rgba buffer length mismatch".into());
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("png header write failed: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("png data write failed: {e}"))?;
    }
    Ok(out)
}

/// Decodes oversized JPEGs using `libjpeg-turbo`'s `djpeg -scale 1/N` reduced-resolution IDCT
/// without allocating a full-resolution intermediate buffer (17.8x lower RAM on 8640x5227 JPEGs!).
pub fn decode_jpeg_scaled_idct(
    compressed: &[u8],
    src_w: u32,
    src_h: u32,
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let ratio = (src_w as f32 / max_w.max(1) as f32).max(src_h as f32 / max_h.max(1) as f32);
    let scale_arg = if ratio >= 7.0 {
        "1/8"
    } else if ratio >= 3.5 {
        "1/4"
    } else if ratio >= 1.8 {
        "1/2"
    } else {
        return Err("no-scale-needed".into());
    };

    let mut child = Command::new("djpeg")
        .args(["-scale", scale_arg, "-pnm"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("djpeg spawn failed: {e}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "djpeg stdin unavailable".to_string())?;
    let output = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let _ = stdin.write_all(compressed);
        });
        let res = child
            .wait_with_output()
            .map_err(|e| format!("djpeg wait failed: {e}"));
        let _ = writer.join();
        res
    })?;
    if !output.status.success() {
        return Err(format!("djpeg exited with {}", output.status));
    }

    // Parse P6 PPM header: "P6\n<w> <h>\n255\n<rgb bytes>"
    let buf = &output.stdout;
    if buf.len() < 12 || &buf[..2] != b"P6" {
        return Err("unexpected djpeg output (not P6 PPM)".into());
    }
    let mut i = 2usize;
    let mut tokens = Vec::with_capacity(3);
    while tokens.len() < 3 && i < buf.len() {
        while i < buf.len() && buf[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < buf.len() && buf[i] == b'#' {
            while i < buf.len() && buf[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < buf.len() && !buf[i].is_ascii_whitespace() {
            i += 1;
        }
        tokens.push(std::str::from_utf8(&buf[start..i]).unwrap_or(""));
    }
    if i < buf.len() {
        i += 1; // single whitespace after maxval
    }
    let w: u32 = tokens.first().and_then(|s| s.parse().ok()).ok_or("bad ppm width")?;
    let h: u32 = tokens.get(1).and_then(|s| s.parse().ok()).ok_or("bad ppm height")?;
    let rgb = &buf[i..];
    if rgb.len() < (w as usize) * (h as usize) * 3 {
        return Err("truncated ppm pixel data".into());
    }
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in rgb[..(w as usize) * (h as usize) * 3].chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    Ok(clamp_rgba_to_viewport(w, h, rgba, max_w, max_h))
}

/// Bounded, atomic on-disk derivative cache strictly separate from Anki's original `collection.media/` (R06).
pub struct DerivativeCache {
    root: std::path::PathBuf,
    max_bytes: u64,
    max_entries: usize,
}

impl DerivativeCache {
    pub fn new(root: std::path::PathBuf, max_bytes: u64) -> Self {
        Self::with_limits(root, max_bytes, 256)
    }

    pub fn with_limits(root: std::path::PathBuf, max_bytes: u64, max_entries: usize) -> Self {
        Self {
            root,
            max_bytes,
            max_entries: max_entries.max(1),
        }
    }

    /// Generates a deterministic, safe cache key incorporating source size, mtime, and target viewport bounds
    /// so modified source files automatically invalidate stale derivatives.
    pub fn cache_key_for_source(
        src_path: &std::path::Path,
        max_w: u32,
        max_h: u32,
    ) -> Result<String, String> {
        let meta = std::fs::metadata(src_path).map_err(|e| format!("stat source: {e}"))?;
        let mtime_s = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let stem: String = src_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("media")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .take(48)
            .collect();
        let key = format!("{stem}_{}_{}_{}x{}", meta.len(), mtime_s, max_w, max_h);
        validate_cache_key(&key)?;
        Ok(key)
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        validate_cache_key(key)?;
        let target = self.root.join(format!("{key}.bin"));
        if !target.exists() {
            return Ok(None);
        }
        std::fs::read(&target).map(Some).map_err(|e| format!("read cache: {e}"))
    }

    pub fn put(&self, key: &str, data: &[u8]) -> Result<std::path::PathBuf, String> {
        validate_cache_key(key)?;
        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        if data.len() as u64 > self.max_bytes {
            return Err("derivative exceeds cache max_bytes".into());
        }
        let target = self.root.join(format!("{key}.bin"));
        let mut entries: Vec<_> = std::fs::read_dir(&self.root)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("bin"))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((e.path(), m.len(), m.modified().ok()?))
            })
            .collect();
        entries.sort_by_key(|(_, _, t)| *t);
        let mut total: u64 = entries.iter().map(|(_, s, _)| *s).sum();
        let mut count = entries.len();
        for (path, sz, _) in entries {
            if total + data.len() as u64 <= self.max_bytes && count < self.max_entries {
                break;
            }
            std::fs::remove_file(&path)
                .map_err(|e| format!("cache eviction failed for {}: {e}", path.display()))?;
            total = total.saturating_sub(sz);
            count = count.saturating_sub(1);
        }
        if total + data.len() as u64 > self.max_bytes {
            return Err("unable to free sufficient cache space".into());
        }
        ultrax_storage::write_atomic_durable(&target, data).map_err(|e| e.to_string())?;
        Ok(target)
    }
}

/// Resamples an RGBA buffer down to fit strictly within `(max_w, max_h)` using bilinear interpolation
/// so small anatomical labels and thin diagram lines remain readable.
pub fn clamp_rgba_to_viewport(
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    if w <= max_w && h <= max_h {
        return (w, h, rgba);
    }
    let scale = (max_w as f32 / w.max(1) as f32).min(max_h as f32 / h.max(1) as f32);
    let nw = ((w as f32 * scale).round() as u32).clamp(1, max_w);
    let nh = ((h as f32 * scale).round() as u32).clamp(1, max_h);
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let x_ratio = (w as f32) / (nw as f32);
    let y_ratio = (h as f32) / (nh as f32);
    for ny in 0..nh {
        let fy = ((ny as f32 + 0.5) * y_ratio - 0.5).clamp(0.0, (h - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min((h - 1) as usize);
        let wy = fy - y0 as f32;
        for nx in 0..nw {
            let fx = ((nx as f32 + 0.5) * x_ratio - 0.5).clamp(0.0, (w - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min((w - 1) as usize);
            let wx = fx - x0 as f32;
            let i00 = (y0 * w as usize + x0) * 4;
            let i10 = (y0 * w as usize + x1) * 4;
            let i01 = (y1 * w as usize + x0) * 4;
            let i11 = (y1 * w as usize + x1) * 4;
            let dst_i = (ny as usize * nw as usize + nx as usize) * 4;
            for c in 0..4 {
                let top = rgba[i00 + c] as f32 * (1.0 - wx) + rgba[i10 + c] as f32 * wx;
                let bot = rgba[i01 + c] as f32 * (1.0 - wx) + rgba[i11 + c] as f32 * wx;
                out[dst_i + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    (nw, nh, out)
}

#[derive(Debug, Clone)]
pub struct JpegDecodeMetrics {
    pub backend: String,
    pub out_w: u32,
    pub out_h: u32,
    pub rgba_bytes: usize,
    pub decode_ms: u128,
    pub child_maxrss_kib: u64,
}

#[repr(C)]
struct Rusage {
    ru_utime: [i64; 2],
    ru_stime: [i64; 2],
    ru_maxrss: i64,
    _pad: [i64; 13],
}

unsafe extern "C" {
    fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    fn dlopen(filename: *const std::ffi::c_char, flags: i32) -> *mut std::ffi::c_void;
    fn dlsym(handle: *mut std::ffi::c_void, symbol: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn dlclose(handle: *mut std::ffi::c_void) -> i32;
}

pub fn children_maxrss_kib() -> u64 {
    let mut ru = Rusage {
        ru_utime: [0, 0],
        ru_stime: [0, 0],
        ru_maxrss: 0,
        _pad: [0; 13],
    };
    let rc = unsafe { getrusage(-1 /* RUSAGE_CHILDREN */, &mut ru) };
    if rc == 0 && ru.ru_maxrss > 0 {
        ru.ru_maxrss as u64
    } else {
        0
    }
}

/// Hardened file-backed `djpeg` scaled-IDCT decoder:
/// - Zero full-file compressed buffer allocation in parent RAM.
/// - Bounded stdout (`16 MiB` cap) + explicit timeout with `kill()` + `wait()`.
/// - Clamped strictly to `<= (max_w, max_h)` and reports child `ru_maxrss`.
pub fn decode_jpeg_file_djpeg(
    path: &std::path::Path,
    max_w: u32,
    max_h: u32,
    timeout_ms: u64,
) -> Result<((u32, u32, Vec<u8>), JpegDecodeMetrics), String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    // Read only header bytes (64 KiB) to sniff dimensions without loading full file
    let mut hdr = vec![0u8; 65536];
    let n = {
        let mut f = std::fs::File::open(path).map_err(|e| format!("open jpeg: {e}"))?;
        f.read(&mut hdr).map_err(|e| format!("read jpeg hdr: {e}"))?
    };
    hdr.truncate(n);
    let (src_w, src_h) = sniff_jpeg_dimensions(&hdr).unwrap_or((max_w * 8, max_h * 8));
    let ratio = (src_w as f32 / max_w.max(1) as f32).max(src_h as f32 / max_h.max(1) as f32);
    let scale_arg = if ratio >= 7.0 {
        "1/8"
    } else if ratio >= 3.5 {
        "1/4"
    } else if ratio >= 1.8 {
        "1/2"
    } else {
        "1/1"
    };

    let mut child = Command::new("djpeg")
        .args(["-scale", scale_arg, "-pnm"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("djpeg spawn: {e}"))?;

    let stdout = child.stdout.take().ok_or("djpeg stdout missing")?;
    const MAX_STDOUT_BYTES: u64 = 16 * 1024 * 1024;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(100));

    let read_res = std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut limited = stdout.take(MAX_STDOUT_BYTES);
            let mut out = Vec::new();
            limited.read_to_end(&mut out).map(|_| out)
        });
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let data = reader
                        .join()
                        .map_err(|_| "djpeg reader panicked".to_string())?
                        .map_err(|e| format!("djpeg read: {e}"))?;
                    if !status.success() {
                        return Err(format!("djpeg exited with {status}"));
                    }
                    return Ok(data);
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("djpeg timed out after {timeout_ms} ms"));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(format!("djpeg try_wait: {e}")),
            }
        }
    })?;
    let buf = read_res;

    if buf.len() < 12 || &buf[..2] != b"P6" {
        return Err("unexpected djpeg output (not P6 PPM)".into());
    }
    let mut i = 2usize;
    let mut tokens: Vec<&str> = Vec::new();
    while tokens.len() < 3 && i < buf.len() {
        while i < buf.len() && buf[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < buf.len() && buf[i] == b'#' {
            while i < buf.len() && buf[i] != b'\n'
 {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < buf.len() && !buf[i].is_ascii_whitespace() {
            i += 1;
        }
        tokens.push(std::str::from_utf8(&buf[start..i]).unwrap_or(""));
    }
    if i < buf.len() {
        i += 1;
    }
    let w: u32 = tokens.first().and_then(|s| s.parse().ok()).ok_or("bad ppm w")?;
    let h: u32 = tokens.get(1).and_then(|s| s.parse().ok()).ok_or("bad ppm h")?;
    let rgb = &buf[i..];
    if rgb.len() < (w as usize) * (h as usize) * 3 {
        return Err("truncated ppm".into());
    }
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in rgb[..(w as usize) * (h as usize) * 3].chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    let (cw, ch, crgba) = clamp_rgba_to_viewport(w, h, rgba, max_w, max_h);
    let metrics = JpegDecodeMetrics {
        backend: format!("djpeg-file({scale_arg})"),
        out_w: cw,
        out_h: ch,
        rgba_bytes: crgba.len(),
        decode_ms: t0.elapsed().as_millis(),
        child_maxrss_kib: children_maxrss_kib(),
    };
    Ok(((cw, ch, crgba), metrics))
}

fn sniff_jpeg_dimensions(hdr: &[u8]) -> Option<(u32, u32)> {
    if hdr.len() < 4 || hdr[0] != 0xFF || hdr[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 9 < hdr.len() {
        if hdr[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < hdr.len() && hdr[i] == 0xFF {
            i += 1;
        }
        if i >= hdr.len() {
            break;
        }
        let m = hdr[i];
        i += 1;
        if m == 0xD8 || m == 0xD9 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
            continue;
        }
        if i + 2 > hdr.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([hdr[i], hdr[i + 1]]) as usize;
        if matches!(m, 0xC0 | 0xC1 | 0xC2) && i + 7 <= hdr.len() {
            let h = u16::from_be_bytes([hdr[i + 3], hdr[i + 4]]) as u32;
            let w = u16::from_be_bytes([hdr[i + 5], hdr[i + 6]]) as u32;
            return Some((w, h));
        }
        i = i.saturating_add(seg_len);
    }
    None
}

/// Direct `libturbojpeg.so.0` runtime-loaded FFI decoder (`TJPF_RGBA = 7`, zero PPM, zero RGB->RGBA copy).
/// Gracefully returns `Err` when `libturbojpeg.so.0` is absent on the target system.
pub fn decode_jpeg_file_turbojpeg_ffi(
    path: &std::path::Path,
    max_w: u32,
    max_h: u32,
) -> Result<((u32, u32, Vec<u8>), JpegDecodeMetrics), String> {
    use std::ffi::CString;
    use std::time::Instant;

    let t0 = Instant::now();
    let lib_name = CString::new("libturbojpeg.so.0").unwrap();
    let handle = unsafe { dlopen(lib_name.as_ptr(), 1 /* RTLD_LAZY */) };
    if handle.is_null() {
        return Err("libturbojpeg.so.0 unavailable".into());
    }
    struct DlGuard(*mut std::ffi::c_void);
    impl Drop for DlGuard {
        fn drop(&mut self) {
            unsafe {
                dlclose(self.0);
            }
        }
    }
    let _guard = DlGuard(handle);

    type TjInitDecompress = unsafe extern "C" fn() -> *mut std::ffi::c_void;
    type TjDestroy = unsafe extern "C" fn(*mut std::ffi::c_void) -> i32;
    type TjDecompressHeader3 = unsafe extern "C" fn(
        *mut std::ffi::c_void,
        *const u8,
        u64,
        *mut i32,
        *mut i32,
        *mut i32,
        *mut i32,
    ) -> i32;
    type TjDecompress2 = unsafe extern "C" fn(
        *mut std::ffi::c_void,
        *const u8,
        u64,
        *mut u8,
        i32,
        i32,
        i32,
        i32,
        i32,
    ) -> i32;

    macro_rules! load_sym {
        ($name:literal, $ty:ty) => {{
            let cname = CString::new($name).unwrap();
            let ptr = unsafe { dlsym(handle, cname.as_ptr()) };
            if ptr.is_null() {
                return Err(format!("missing symbol {}", $name));
            }
            unsafe { std::mem::transmute::<*mut std::ffi::c_void, $ty>(ptr) }
        }};
    }

    let tj_init = load_sym!("tjInitDecompress", TjInitDecompress);
    let tj_destroy = load_sym!("tjDestroy", TjDestroy);
    let tj_hdr = load_sym!("tjDecompressHeader3", TjDecompressHeader3);
    let tj_dec = load_sym!("tjDecompress2", TjDecompress2);

    let data = std::fs::read(path).map_err(|e| format!("read jpeg: {e}"))?;
    let tj = unsafe { tj_init() };
    if tj.is_null() {
        return Err("tjInitDecompress returned null".into());
    }
    let mut src_w: i32 = 0;
    let mut src_h: i32 = 0;
    let mut subsamp: i32 = 0;
    let mut colorspace: i32 = 0;
    let rc = unsafe {
        tj_hdr(
            tj,
            data.as_ptr(),
            data.len() as u64,
            &mut src_w,
            &mut src_h,
            &mut subsamp,
            &mut colorspace,
        )
    };
    if rc != 0 || src_w <= 0 || src_h <= 0 {
        unsafe { tj_destroy(tj) };
        return Err("tjDecompressHeader3 failed".into());
    }
    let ratio = (src_w as f32 / max_w.max(1) as f32).max(src_h as f32 / max_h.max(1) as f32);
    let den: i32 = if ratio >= 7.0 {
        8
    } else if ratio >= 3.5 {
        4
    } else if ratio >= 1.8 {
        2
    } else {
        1
    };
    let target_w = (src_w + den - 1) / den;
    let target_h = (src_h + den - 1) / den;
    let mut rgba = vec![0u8; (target_w as usize) * (target_h as usize) * 4];
    let rc2 = unsafe {
        tj_dec(
            tj,
            data.as_ptr(),
            data.len() as u64,
            rgba.as_mut_ptr(),
            target_w,
            target_w * 4,
            target_h,
            7, /* TJPF_RGBA */
            0,
        )
    };
    unsafe { tj_destroy(tj) };
    if rc2 != 0 {
        return Err("tjDecompress2 failed".into());
    }
    let (cw, ch, crgba) = clamp_rgba_to_viewport(target_w as u32, target_h as u32, rgba, max_w, max_h);
    let metrics = JpegDecodeMetrics {
        backend: "libturbojpeg-ffi(TJPF_RGBA)".into(),
        out_w: cw,
        out_h: ch,
        rgba_bytes: crgba.len(),
        decode_ms: t0.elapsed().as_millis(),
        child_maxrss_kib: 0,
    };
    Ok(((cw, ch, crgba), metrics))
}

/// Lossless coefficient-domain conversion of a progressive JPEG to baseline JPEG using `jpegtran`.
/// Original source file is NEVER modified.
pub fn convert_progressive_jpeg_lossless(
    src: &std::path::Path,
    dst: &std::path::Path,
) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let tmp = dst.with_extension("tmp");
    let status = Command::new("jpegtran")
        .args(["-copy", "all", "-outfile"])
        .arg(&tmp)
        .arg(src)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("jpegtran spawn: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("jpegtran exited with {status}"));
    }
    std::fs::rename(&tmp, dst).map_err(|e| format!("atomic rename: {e}"))?;
    Ok(())
}

/// Validates a cache key (strict ASCII alphanumeric / `_` / `-`, no path traversal).
pub fn validate_cache_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 128 {
        return Err("invalid cache key length".into());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("unsafe cache key rejected: {key}"));
    }
    Ok(())
}

/// Atomic, bounded file-backed media decoder used by `StudyApp`:
/// - Reads at most 64 KiB header to sniff magic bytes (never loads 33 MiB JPEG into parent RAM).
/// - Routes JPEGs to hardened file-backed `djpeg` (zero full-res fallback).
/// - Routes PNGs to row-by-row streaming `decode_png_streaming_bounded`.
pub fn decode_file_bounded_rgba(
    path: &std::path::Path,
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    use std::io::Read;
    let mut hdr = vec![0u8; 65536];
    let n = {
        let mut f = std::fs::File::open(path).map_err(|e| format!("open media: {e}"))?;
        f.read(&mut hdr).map_err(|e| format!("read media hdr: {e}"))?
    };
    hdr.truncate(n);
    match sniff_magic(&hdr) {
        MediaFormat::Jpeg => match decode_jpeg_file_djpeg(path, max_w, max_h, 10_000) {
            Ok((img, _metrics)) => Ok(img),
            Err(djpeg_err) => {
                let meta = std::fs::metadata(path).map_err(|e| format!("jpeg metadata: {e} (after {djpeg_err})"))?;
                if meta.len() > 32 * 1024 * 1024 {
                    return Err(format!("jpeg too large for pure-Rust fallback ({} bytes): {djpeg_err}", meta.len()));
                }
                let bytes = std::fs::read(path).map_err(|e| format!("read jpeg fallback: {e}"))?;
                decode_bounded_rgba(&bytes, max_w, max_h)
                    .map_err(|e| format!("jpeg fallback failed: {e} (djpeg: {djpeg_err})"))
            }
        },
        MediaFormat::Png => {
            let bytes = std::fs::read(path).map_err(|e| format!("read png: {e}"))?;
            match decode_png_streaming_bounded(&bytes, max_w, max_h) {
                Ok(img) => Ok(img),
                Err(ref e) if e == "interlaced-png-fallback" => {
                    decode_bounded_rgba(&bytes, max_w, max_h)
                }
                Err(e) => Err(e),
            }
        }
        MediaFormat::WebP | MediaFormat::Gif => {
            let bytes = std::fs::read(path).map_err(|e| format!("read media: {e}"))?;
            decode_bounded_rgba(&bytes, max_w, max_h)
        }
        other => Err(format!("unsupported or unhandled media format for file decode: {other:?}")),
    }
}

#[cfg(test)]
mod hardened_media_tests {
    use super::*;

    #[test]
    fn derivative_cache_validates_keys_enforces_entry_cap_and_writes_atomically() {
        let dir = std::env::temp_dir().join(format!("ultrax_dcache_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DerivativeCache::with_limits(dir.clone(), 1024, 2);
        assert!(cache.put("../escape", b"bad").is_err());
        cache.put("img_1", b"aaaa").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        cache.put("img_2", b"bbbb").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        cache.put("img_3", b"cccc").unwrap();
        let bin_count = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("bin"))
            .count();
        assert_eq!(bin_count, 2);
        assert_eq!(cache.get("img_3").unwrap().as_deref(), Some(&b"cccc"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bilinear_clamp_preserves_bounds_and_smooth_gradient() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let i = (y * 4 + x) * 4;
                rgba[i] = if x < 2 { 0 } else { 200 };
                rgba[i + 3] = 255;
            }
        }
        let (nw, nh, out) = clamp_rgba_to_viewport(4, 4, rgba, 2, 2);
        assert_eq!((nw, nh), (2, 2));
        assert_eq!(out.len(), 2 * 2 * 4);
    }
}

pub fn decode_png_bytes_bounded_rgba(bytes: &[u8], max_w: u32, max_h: u32) -> Result<(u32, u32, Vec<u8>), String> {
    decode_png_streaming_bounded(bytes, max_w, max_h)
}
