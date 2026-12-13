//! Magic-byte media format sniffing, viewport-bounded scaling, and Image Occlusion mask alignment (R05, R06).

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

/// Sniffs media format strictly from magic bytes (never trusts filename extensions like .php/.ashx).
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

/// Viewport transform preserving exact Image Occlusion mask alignment across scaling, zoom, and pan.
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

    /// Maps an Image Occlusion mask rectangle in original image coordinates to screen pixels.
    pub fn mask_to_screen(&self, r: RectF) -> RectF {
        RectF {
            x: self.offset_x + r.x * self.scale,
            y: self.offset_y + r.y * self.scale,
            w: r.w * self.scale,
            h: r.h * self.scale,
        }
    }

    /// Inverse map from screen pixels back to original image coordinates.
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
        assert_eq!(
            sniff_magic(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"),
            MediaFormat::Svg
        );
    }

    #[test]
    fn occlusion_mask_roundtrips_under_oversized_zoom_and_pan() {
        // Reproduce AnKing V12 8640x5227 image on 1024x768 screen at 2.5x zoom + pan
        let vt = ViewportTransform::fit_centered(8640, 5227, 1024, 768, 2.5, -120.0, 45.0);
        let orig = RectF {
            x: 2000.0,
            y: 1500.0,
            w: 640.0,
            h: 220.0,
        };
        let screen = vt.mask_to_screen(orig);
        let back = vt.screen_to_mask(screen);
        assert!((back.x - orig.x).abs() < 1e-2);
        assert!((back.y - orig.y).abs() < 1e-2);
        assert!((back.w - orig.w).abs() < 1e-2);
        assert!((back.h - orig.h).abs() < 1e-2);
    }
}


/// Decodes a compressed image (JPEG/PNG/WebP/GIF) via real Rust codecs, rejecting malformed inputs
/// and downsampling to `max_w x max_h` while leaving the original compressed bytes untouched (R06).
pub fn decode_bounded_rgba(
    compressed: &[u8],
    max_w: u32,
    max_h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(compressed))
        .with_guessed_format()
        .map_err(|e| format!("format sniff failed: {e}"))?;
    let img = reader
        .decode()
        .map_err(|e| format!("codec decode failed: {e}"))?;
    let resized = if img.width() > max_w || img.height() > max_h {
        img.thumbnail(max_w, max_h)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}
