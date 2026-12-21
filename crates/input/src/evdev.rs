//! Real event-driven Linux `/dev/input/event*` multiplexer using blocking `poll(2)` (0% idle busy-wait).

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;

use crate::{KeyState, RawInputEvent};

const O_NONBLOCK: i32 = 0x800;
const EV_KEY: u16 = 0x01;
const POLLIN: i16 = 0x0001;

/// Exact 24-byte Linux `struct input_event` on 64-bit Linux (x86_64 & aarch64).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxInputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: std::ffi::c_ulong, timeout: i32) -> i32;
}

pub fn parse_evdev_event(bytes: &[u8; 24]) -> Option<RawInputEvent> {
    let tv_sec = i64::from_ne_bytes(bytes[0..8].try_into().ok()?);
    let tv_usec = i64::from_ne_bytes(bytes[8..16].try_into().ok()?);
    let type_ = u16::from_ne_bytes(bytes[16..18].try_into().ok()?);
    let code = u16::from_ne_bytes(bytes[18..20].try_into().ok()?);
    let value = i32::from_ne_bytes(bytes[20..24].try_into().ok()?);
    if type_ != EV_KEY {
        return None;
    }
    let state = match value {
        0 => KeyState::Released,
        1 => KeyState::Pressed,
        2 => KeyState::Repeat,
        _ => return None,
    };
    let ts_ms = (tv_sec.max(0) as u64)
        .saturating_mul(1000)
        .saturating_add((tv_usec.max(0) as u64) / 1000);
    Some(RawInputEvent {
        code,
        state,
        timestamp_ms: ts_ms,
    })
}

pub struct EvdevMultiplexer {
    files: Vec<File>,
}

impl EvdevMultiplexer {
    /// Auto-discovers all readable `/dev/input/event*` devices (gamepads, volume keys, USB keyboards).
    pub fn open_all() -> Result<Self, String> {
        let mut paths = Vec::new();
        if let Ok(rd) = fs::read_dir("/dev/input") {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with("event") {
                    paths.push(ent.path());
                }
            }
        }
        paths.sort();
        Self::open_paths(&paths)
    }

    pub fn open_paths(paths: &[PathBuf]) -> Result<Self, String> {
        let mut files = Vec::new();
        for p in paths {
            if let Ok(f) = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(p)
            {
                files.push(f);
            }
        }
        if files.is_empty() {
            return Err("no readable /dev/input/event* devices found".into());
        }
        Ok(Self { files })
    }

    pub fn from_files(files: Vec<File>) -> Self {
        Self { files }
    }

    pub fn device_count(&self) -> usize {
        self.files.len()
    }

    /// Blocks in kernel `poll(2)` up to `timeout_ms` with zero CPU busy-waiting.
    pub fn poll_events(&mut self, timeout_ms: i32) -> Result<Vec<RawInputEvent>, String> {
        if self.files.is_empty() {
            return Ok(Vec::new());
        }
        let mut pfds: Vec<PollFd> = self
            .files
            .iter()
            .map(|f| PollFd {
                fd: f.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            })
            .collect();
        let rc = unsafe { poll(pfds.as_mut_ptr(), pfds.len() as std::ffi::c_ulong, timeout_ms) };
        if rc < 0 {
            return Err(format!("poll(2) failed: {}", std::io::Error::last_os_error()));
        }
        if rc == 0 {
            return Ok(Vec::new());
        }
        const POLLERR: i16 = 0x0008;
        const POLLHUP: i16 = 0x0010;
        const POLLNVAL: i16 = 0x0020;
        let mut out = Vec::new();
        let mut dead = Vec::new();
        let mut buf = [0u8; 24];
        for (i, pfd) in pfds.iter().enumerate() {
            if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
                dead.push(i);
                continue;
            }
            if (pfd.revents & POLLIN) != 0 {
                loop {
                    match self.files[i].read_exact(&mut buf) {
                        Ok(()) => {
                            if let Some(ev) = parse_evdev_event(&buf) {
                                out.push(ev);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            dead.push(i);
                            break;
                        }
                    }
                }
            }
        }
        for idx in dead.into_iter().rev() {
            if idx < self.files.len() {
                self.files.remove(idx);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn evdev_struct_size_parse_and_poll_wakeup() {
        assert_eq!(std::mem::size_of::<LinuxInputEvent>(), 24);
        let mut raw = [0u8; 24];
        raw[0..8].copy_from_slice(&100i64.to_ne_bytes());
        raw[8..16].copy_from_slice(&250_000i64.to_ne_bytes());
        raw[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        raw[18..20].copy_from_slice(&0x137u16.to_ne_bytes());
        raw[20..24].copy_from_slice(&1i32.to_ne_bytes());
        let ev = parse_evdev_event(&raw).unwrap();
        assert_eq!(ev.code, 0x137);
        assert_eq!(ev.state, KeyState::Pressed);
        assert_eq!(ev.timestamp_ms, 100_250);

        let path = std::env::temp_dir().join(format!("ultrax_evdev_test_{}.bin", std::process::id()));
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(&raw).unwrap();
        }
        let mut mux = EvdevMultiplexer::open_paths(&[path.clone()]).unwrap();
        let events = mux.poll_events(50).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].code, 0x137);
        let _ = fs::remove_file(&path);
    }
}
