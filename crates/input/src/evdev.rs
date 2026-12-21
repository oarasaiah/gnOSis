//! Zero-dependency Linux `evdev` multiplexer using `poll(2)` on `/dev/input/event*`
//! with `EVIOCGABS` auto-calibrated dual analog joystick support (0% idle CPU).

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;

use crate::{KeyState, RawInputEvent, StickState};

const O_NONBLOCK: i32 = 0o4000;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;

const POLLIN: i16 = 0x0001;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxInputEvent {
    tv_sec: i64,
    tv_usec: i64,
    ev_type: u16,
    code: u16,
    value: i32,
}

extern "C" {
    fn poll(fds: *mut PollFd, nfds: std::ffi::c_ulong, timeout: i32) -> i32;
    fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
}

/// EVIOCGABS(axis) = _IOR('E', 0x40 + axis, struct input_absinfo) = 0x80184540 + axis
fn read_abs_bounds(fd: i32, axis: u16) -> Option<(i32, i32)> {
    let mut info = InputAbsInfo::default();
    let req: std::ffi::c_ulong = 0x8018_4540u64 as std::ffi::c_ulong + (axis as std::ffi::c_ulong);
    let rc = unsafe { ioctl(fd, req, &mut info as *mut InputAbsInfo) };
    if rc == 0 && info.maximum > info.minimum {
        Some((info.minimum, info.maximum))
    } else {
        None
    }
}

fn normalize_axis(val: i32, min: i32, max: i32) -> i8 {
    let span = (max - min) as f32;
    if span <= 1.0 {
        return 0;
    }
    let mid = (min as f32 + max as f32) * 0.5;
    let half = span * 0.5;
    let norm = ((val as f32 - mid) / half).clamp(-1.0, 1.0);
    // 18% deadzone prevents resting analog drift & idle CPU wakeups
    if norm.abs() < 0.18 {
        0
    } else {
        let scaled = ((norm.abs() - 0.18) / 0.82).clamp(0.0, 1.0) * norm.signum();
        (scaled * 100.0).round().clamp(-100.0, 100.0) as i8
    }
}

pub fn parse_evdev_event(bytes: &[u8; 24]) -> Option<RawInputEvent> {
    let ev_type = u16::from_ne_bytes([bytes[16], bytes[17]]);
    if ev_type != EV_KEY {
        return None;
    }
    let tv_sec = i64::from_ne_bytes(bytes[0..8].try_into().ok()?);
    let tv_usec = i64::from_ne_bytes(bytes[8..16].try_into().ok()?);
    let code = u16::from_ne_bytes([bytes[18], bytes[19]]);
    let value = i32::from_ne_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let state = match value {
        0 => KeyState::Released,
        1 => KeyState::Pressed,
        2 => KeyState::Repeat,
        _ => return None,
    };
    let timestamp_ms = (tv_sec.max(0) as u64)
        .saturating_mul(1000)
        .saturating_add((tv_usec.max(0) as u64) / 1000);
    Some(RawInputEvent {
        code,
        state,
        timestamp_ms,
    })
}

fn parse_abs_event(bytes: &[u8; 24]) -> Option<(u16, i32)> {
    let ev_type = u16::from_ne_bytes([bytes[16], bytes[17]]);
    if ev_type != EV_ABS {
        return None;
    }
    let code = u16::from_ne_bytes([bytes[18], bytes[19]]);
    let value = i32::from_ne_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((code, value))
}

struct DeviceEntry {
    file: File,
    abs_bounds: [(i32, i32); 5], // indexed by ABS_X(0), ABS_Y(1), _(2), ABS_RX(3), ABS_RY(4)
}

pub struct EvdevMultiplexer {
    devices: Vec<DeviceEntry>,
    sticks: StickState,
}

impl EvdevMultiplexer {
    /// Opens all readable `/dev/input/event*` devices (gamepads, volume keys, power key, USB keyboards).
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
        let mut devices = Vec::new();
        for p in paths {
            if let Ok(f) = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(p)
            {
                let fd = f.as_raw_fd();
                let mut bounds = [(-1800, 1800); 5];
                for axis in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
                    if let Some(b) = read_abs_bounds(fd, axis) {
                        bounds[axis as usize] = b;
                    }
                }
                devices.push(DeviceEntry {
                    file: f,
                    abs_bounds: bounds,
                });
            }
        }
        if devices.is_empty() {
            return Err("no readable /dev/input/event* devices found".into());
        }
        Ok(Self {
            devices,
            sticks: StickState::default(),
        })
    }

    pub fn from_files(files: Vec<File>) -> Self {
        let devices = files
            .into_iter()
            .map(|file| DeviceEntry {
                file,
                abs_bounds: [(-1800, 1800); 5],
            })
            .collect();
        Self {
            devices,
            sticks: StickState::default(),
        }
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    pub fn sticks(&self) -> StickState {
        self.sticks
    }

    /// Blocks in kernel `poll(2)` up to `timeout_ms` with zero CPU busy-waiting.
    pub fn poll_events(&mut self, timeout_ms: i32) -> Result<Vec<RawInputEvent>, String> {
        let (evs, _) = self.poll_events_and_sticks(timeout_ms)?;
        Ok(evs)
    }

    /// Polls key events AND updates live auto-calibrated dual-joystick `StickState`.
    pub fn poll_events_and_sticks(&mut self, timeout_ms: i32) -> Result<(Vec<RawInputEvent>, StickState), String> {
        if self.devices.is_empty() {
            return Ok((Vec::new(), self.sticks));
        }
        let mut pfds: Vec<PollFd> = self
            .devices
            .iter()
            .map(|d| PollFd {
                fd: d.file.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            })
            .collect();
        let rc = unsafe { poll(pfds.as_mut_ptr(), pfds.len() as std::ffi::c_ulong, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok((Vec::new(), self.sticks));
            }
            return Err(format!("poll(2) failed: {err}"));
        }
        if rc == 0 {
            return Ok((Vec::new(), self.sticks));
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
                    match self.devices[i].file.read_exact(&mut buf) {
                        Ok(()) => {
                            if let Some(ev) = parse_evdev_event(&buf) {
                                out.push(ev);
                            } else if let Some((axis, val)) = parse_abs_event(&buf) {
                                if (axis as usize) < 5 {
                                    let (mn, mx) = self.devices[i].abs_bounds[axis as usize];
                                    let n = normalize_axis(val, mn, mx);
                                    match axis {
                                        ABS_X => self.sticks.lx = n,
                                        ABS_Y => self.sticks.ly = n,
                                        ABS_RX => self.sticks.rx = n,
                                        ABS_RY => self.sticks.ry = n,
                                        _ => {}
                                    }
                                }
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
            if idx < self.devices.len() {
                self.devices.remove(idx);
            }
        }
        Ok((out, self.sticks))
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

    #[test]
    fn analog_deadzone_suppresses_resting_drift() {
        assert_eq!(normalize_axis(0, -1800, 1800), 0);
        assert_eq!(normalize_axis(200, -1800, 1800), 0);
        assert_eq!(normalize_axis(1800, -1800, 1800), 100);
        assert_eq!(normalize_axis(-1800, -1800, 1800), -100);
    }
}
