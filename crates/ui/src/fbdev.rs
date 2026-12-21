//! Real Linux `/dev/fb0` framebuffer display presenter (board-agnostic ARM64 / x86_64).
//! Queries `FBIOGET_VSCREENINFO` & `FBIOGET_FSCREENINFO`, converts RGBA8888 -> native pixel format,
//! and writes only dirty rows using `write_all_at` with zero full-screen reallocation.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::{DirtyRect, Framebuffer};

const FBIOGET_VSCREENINFO: std::ffi::c_ulong = 0x4600;
const FBIOGET_FSCREENINFO: std::ffi::c_ulong = 0x4602;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FbBitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

/// Exact 160-byte Linux `struct fb_var_screeninfo` (identical on 64-bit x86_64 & aarch64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FbVarScreeninfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    pub transp: FbBitfield,
    pub _rest: [u32; 20],
}

impl Default for FbVarScreeninfo {
    fn default() -> Self {
        Self {
            xres: 0,
            yres: 0,
            xres_virtual: 0,
            yres_virtual: 0,
            xoffset: 0,
            yoffset: 0,
            bits_per_pixel: 0,
            grayscale: 0,
            red: FbBitfield::default(),
            green: FbBitfield::default(),
            blue: FbBitfield::default(),
            transp: FbBitfield::default(),
            _rest: [0u32; 20],
        }
    }
}

/// Linux `struct fb_fix_screeninfo` (64-bit x86_64 & aarch64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FbFixScreeninfo {
    pub id: [u8; 16],
    pub smem_start: usize,
    pub smem_len: u32,
    pub fb_type: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub _pad: u16,
    pub line_length: u32,
    pub mmio_start: usize,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

impl Default for FbFixScreeninfo {
    fn default() -> Self {
        Self {
            id: [0u8; 16],
            smem_start: 0,
            smem_len: 0,
            fb_type: 0,
            type_aux: 0,
            visual: 0,
            xpanstep: 0,
            ypanstep: 0,
            ywrapstep: 0,
            _pad: 0,
            line_length: 0,
            mmio_start: 0,
            mmio_len: 0,
            accel: 0,
            capabilities: 0,
            reserved: [0u16; 2],
        }
    }
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FbPixelFormat {
    Bgra8888,
    Rgba8888,
    Rgb565,
}

impl FbPixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            FbPixelFormat::Bgra8888 | FbPixelFormat::Rgba8888 => 4,
            FbPixelFormat::Rgb565 => 2,
        }
    }
}

pub trait DisplayPresenter {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn present(&mut self, fb: &mut Framebuffer) -> Result<(), String>;
}

pub fn convert_rgba_row(rgba_row: &[u8], fmt: FbPixelFormat, out: &mut Vec<u8>) {
    out.clear();
    match fmt {
        FbPixelFormat::Rgba8888 => out.extend_from_slice(rgba_row),
        FbPixelFormat::Bgra8888 => {
            out.reserve(rgba_row.len());
            for px in rgba_row.chunks_exact(4) {
                out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        FbPixelFormat::Rgb565 => {
            out.reserve(rgba_row.len() / 2);
            for px in rgba_row.chunks_exact(4) {
                let r5 = (px[0] as u16) >> 3;
                let g6 = (px[1] as u16) >> 2;
                let b5 = (px[2] as u16) >> 3;
                let v: u16 = (r5 << 11) | (g6 << 5) | b5;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
}

pub struct FbdevPresenter {
    file: File,
    width: u32,
    height: u32,
    xoffset: u32,
    yoffset: u32,
    line_length: u32,
    format: FbPixelFormat,
    row_scratch: Vec<u8>,
}

impl FbdevPresenter {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut var = FbVarScreeninfo::default();
        let mut fix = FbFixScreeninfo::default();
        let rc1 = unsafe { ioctl(file.as_raw_fd(), FBIOGET_VSCREENINFO, &mut var) };
        if rc1 < 0 {
            return Err(format!("FBIOGET_VSCREENINFO failed on {}", path.display()));
        }
        let rc2 = unsafe { ioctl(file.as_raw_fd(), FBIOGET_FSCREENINFO, &mut fix) };
        if rc2 < 0 {
            return Err(format!("FBIOGET_FSCREENINFO failed on {}", path.display()));
        }
        let format = match var.bits_per_pixel {
            16 => FbPixelFormat::Rgb565,
            32 if var.red.offset == 16 => FbPixelFormat::Bgra8888,
            32 => FbPixelFormat::Rgba8888,
            other => return Err(format!("unsupported fbdev bpp: {other}")),
        };
        let line_length = if fix.line_length > 0 {
            fix.line_length
        } else {
            var.xres * (format.bytes_per_pixel() as u32)
        };
        Ok(Self {
            file,
            width: var.xres.max(1),
            height: var.yres.max(1),
            xoffset: var.xoffset,
            yoffset: var.yoffset,
            line_length,
            format,
            row_scratch: Vec::with_capacity(line_length as usize),
        })
    }

    pub fn from_file_for_test(file: File, width: u32, height: u32, format: FbPixelFormat) -> Self {
        let line_length = width * (format.bytes_per_pixel() as u32);
        Self {
            file,
            width,
            height,
            xoffset: 0,
            yoffset: 0,
            line_length,
            format,
            row_scratch: Vec::with_capacity(line_length as usize),
        }
    }

    pub fn pixel_format(&self) -> FbPixelFormat {
        self.format
    }
}

impl DisplayPresenter for FbdevPresenter {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn present(&mut self, fb: &mut Framebuffer) -> Result<(), String> {
        let Some(dirty) = fb.take_dirty() else {
            return Ok(());
        };
        let rect = DirtyRect {
            x: dirty.x.min(self.width),
            y: dirty.y.min(self.height),
            w: dirty.w.min(self.width.saturating_sub(dirty.x)),
            h: dirty.h.min(self.height.saturating_sub(dirty.y)),
        };
        if rect.w == 0 || rect.h == 0 {
            return Ok(());
        }
        let bpp = self.format.bytes_per_pixel();
        let src_w = fb.width() as usize;
        let pixels = fb.pixels();
        for row_y in rect.y..(rect.y + rect.h).min(fb.height()) {
            let src_start = ((row_y as usize) * src_w + (rect.x as usize)) * 4;
            let copy_w = (rect.w as usize).min(src_w.saturating_sub(rect.x as usize));
            let src_slice = &pixels[src_start..src_start + copy_w * 4];
            convert_rgba_row(src_slice, self.format, &mut self.row_scratch);
            let dst_offset = ((row_y as u64) + (self.yoffset as u64)) * (self.line_length as u64)
                + ((rect.x as u64) + (self.xoffset as u64)) * (bpp as u64);
            self.file
                .write_all_at(&self.row_scratch, dst_offset)
                .map_err(|e| format!("fbdev write_all_at row {row_y}: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fbdev_struct_size_pixel_formats_and_dirty_present() {
        assert_eq!(std::mem::size_of::<FbVarScreeninfo>(), 160);

        let mut out = Vec::new();
        convert_rgba_row(&[0x11, 0x22, 0x33, 0xFF], FbPixelFormat::Bgra8888, &mut out);
        assert_eq!(out, vec![0x33, 0x22, 0x11, 0xFF]);

        convert_rgba_row(&[255, 0, 0, 255], FbPixelFormat::Rgb565, &mut out);
        assert_eq!(out, 0xF800u16.to_le_bytes());

        let path = std::env::temp_dir().join(format!("ultrax_fbdev_test_{}.bin", std::process::id()));
        let f = OpenOptions::new().create(true).read(true).write(true).truncate(true).open(&path).unwrap();
        f.set_len(16 * 8 * 4).unwrap();
        let mut pres = FbdevPresenter::from_file_for_test(f, 16, 8, FbPixelFormat::Bgra8888);
        let mut fb = Framebuffer::with_size(16, 8);
        fb.fill_rect(DirtyRect { x: 2, y: 3, w: 4, h: 2 }, [10, 20, 30, 255]);
        pres.present(&mut fb).unwrap();
        let raw = std::fs::read(&path).unwrap();
        let off = (3 * 16 + 2) * 4;
        assert_eq!(&raw[off..off + 4], &[30, 20, 10, 255]);
        let _ = std::fs::remove_file(&path);
    }
}
