//! System utilities for StudyOS: Storage breakdown (`statvfs`), Battery Health history over time,
//! real Wi-Fi scanning & joining (`iw` + `wpa_supplicant`), and ALSA volume control (`amixer`).

use std::ffi::CString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[repr(C)]
struct StatVfs {
    f_bsize: std::ffi::c_ulong,
    f_frsize: std::ffi::c_ulong,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: std::ffi::c_ulong,
    f_flag: std::ffi::c_ulong,
    f_namemax: std::ffi::c_ulong,
    _spare: [std::ffi::c_int; 6],
}

unsafe extern "C" {
    fn statvfs(path: *const std::ffi::c_char, buf: *mut StatVfs) -> std::ffi::c_int;
}

pub fn fs_usage_bytes(path: &Path) -> Option<(u64, u64, u64)> {
    let c = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    let mut st: StatVfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let unit = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
    let total = st.f_blocks.saturating_mul(unit);
    let avail = st.f_bavail.saturating_mul(unit);
    let used = total.saturating_sub(st.f_bfree.saturating_mul(unit));
    Some((used, total, avail))
}

pub fn dir_size_bytes(path: &Path, max_depth: usize) -> u64 {
    if max_depth == 0 || !path.exists() {
        return 0;
    }
    if path.is_file() {
        return path.metadata().map(|m| m.len()).unwrap_or(0);
    }
    let mut sum = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                sum = sum.saturating_add(dir_size_bytes(&p, max_depth - 1));
            } else {
                sum = sum.saturating_add(ent.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    sum
}

pub fn format_bytes(b: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if (b as f64) >= GIB {
        format!("{:.2} GiB", b as f64 / GIB)
    } else if (b as f64) >= MIB {
        format!("{:.1} MiB", b as f64 / MIB)
    } else if (b as f64) >= KIB {
        format!("{:.0} KiB", b as f64 / KIB)
    } else {
        format!("{b} B")
    }
}

#[derive(Debug, Clone)]
pub struct StorageBreakdown {
    pub data_used: u64,
    pub data_total: u64,
    pub data_avail: u64,
    pub root_used: u64,
    pub root_total: u64,
    pub categories: Vec<(String, u64)>,
}

impl StorageBreakdown {
    pub fn scan(study_root: &Path) -> Self {
        let (data_used, data_total, data_avail) =
            fs_usage_bytes(study_root).unwrap_or((0, 0, 0));
        let (root_used, root_total, _) = fs_usage_bytes(Path::new("/")).unwrap_or((0, 0, 0));

        let anki_bytes = dir_size_bytes(&study_root.join("collection.media"), 3)
            .saturating_add(dir_size_bytes(&study_root.join("collection.anki2"), 1))
            .saturating_add(dir_size_bytes(&study_root.join("collection.anki2-wal"), 1))
            .saturating_add(dir_size_bytes(&study_root.join("Decks"), 3));
        let slides_bytes = dir_size_bytes(&study_root.join("Slides"), 4);
        let lectures_bytes = dir_size_bytes(&study_root.join("Lectures"), 4);
        let videos_bytes = dir_size_bytes(&study_root.join("Videos"), 4);
        let notebooks_bytes = dir_size_bytes(&study_root.join("Notebooks"), 4);
        let inbox_bytes = dir_size_bytes(&study_root.join("Inbox"), 3);

        Self {
            data_used,
            data_total,
            data_avail,
            root_used,
            root_total,
            categories: vec![
                ("Anki decks & media".into(), anki_bytes),
                ("PDF slides".into(), slides_bytes),
                ("Lectures".into(), lectures_bytes),
                ("Videos".into(), videos_bytes),
                ("Notebooks".into(), notebooks_bytes),
                ("Inbox".into(), inbox_bytes),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BatterySample {
    pub ts_s: i64,
    pub pct: u8,
    pub uv: i64,
    pub mw: i64,
    pub temp_mc: i32,
    pub charging: bool,
}

pub struct BatteryHistory {
    path: PathBuf,
    pub samples: Vec<BatterySample>,
}

impl BatteryHistory {
    pub fn load(path: PathBuf) -> Self {
        let mut samples = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                if let Some(s) = parse_battery_line(line) {
                    samples.push(s);
                }
            }
        }
        if samples.len() > 2000 {
            let drain = samples.len() - 2000;
            samples.drain(0..drain);
        }
        Self { path, samples }
    }

    pub fn record_if_due(&mut self, sample: BatterySample) {
        if let Some(last) = self.samples.last() {
            let dt = sample.ts_s.saturating_sub(last.ts_s);
            let dp = sample.pct.abs_diff(last.pct);
            if dt < 60 && dp == 0 {
                return;
            }
        }
        self.samples.push(sample);
        if self.samples.len() > 2000 {
            self.samples.remove(0);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(
                f,
                "{{\"ts\":{},\"pct\":{},\"uv\":{},\"mw\":{},\"temp\":{},\"chg\":{}}}",
                sample.ts_s, sample.pct, sample.uv, sample.mw, sample.temp_mc, sample.charging
            );
        }
    }

    pub fn summary(&self) -> (Option<f64>, Option<f64>, Option<(f64, f64)>, Option<f64>) {
        if self.samples.is_empty() {
            return (None, None, None, None);
        }
        let mut mw_sum = 0i64;
        let mut mw_cnt = 0i64;
        let mut min_uv = i64::MAX;
        let mut max_uv = i64::MIN;
        for s in &self.samples {
            if s.mw > 0 {
                mw_sum += s.mw;
                mw_cnt += 1;
            }
            if s.uv > 0 {
                min_uv = min_uv.min(s.uv);
                max_uv = max_uv.max(s.uv);
            }
        }
        let avg_w = if mw_cnt > 0 {
            Some((mw_sum as f64 / mw_cnt as f64) / 1000.0)
        } else {
            None
        };
        let v_range = if min_uv <= max_uv {
            Some((min_uv as f64 / 1_000_000.0, max_uv as f64 / 1_000_000.0))
        } else {
            None
        };
        let mut drain_pct_hr = None;
        let mut est_hrs = None;
        if self.samples.len() >= 2 {
            let first = self.samples.first().unwrap();
            let last = self.samples.last().unwrap();
            let dt_hrs = (last.ts_s - first.ts_s) as f64 / 3600.0;
            if dt_hrs >= 0.05 && first.pct > last.pct {
                let rate = (first.pct - last.pct) as f64 / dt_hrs;
                drain_pct_hr = Some(rate);
                if rate > 0.1 {
                    est_hrs = Some(last.pct as f64 / rate);
                }
            }
        }
        (avg_w, drain_pct_hr, v_range, est_hrs)
    }
}

fn parse_battery_line(line: &str) -> Option<BatterySample> {
    let get_num = |key: &str| -> Option<i64> {
        let pat = format!("\"{key}\":");
        let idx = line.find(&pat)? + pat.len();
        let rest = &line[idx..];
        let end = rest.find(|c: char| c == ',' || c == '}').unwrap_or(rest.len());
        rest[..end].trim().parse::<i64>().ok()
    };
    Some(BatterySample {
        ts_s: get_num("ts")?,
        pct: get_num("pct")?.clamp(0, 100) as u8,
        uv: get_num("uv").unwrap_or(0),
        mw: get_num("mw").unwrap_or(0),
        temp_mc: get_num("temp").unwrap_or(0) as i32,
        charging: line.contains("\"chg\":true"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal_dbm: i32,
    pub secured: bool,
    pub connected: bool,
}

pub fn parse_iw_scan_output(raw: &str, connected_ssid: Option<&str>) -> Vec<WifiNetwork> {
    let mut best: std::collections::HashMap<String, WifiNetwork> = std::collections::HashMap::new();
    let mut cur_ssid = String::new();
    let mut cur_sig = -90i32;
    let mut cur_sec = false;

    let flush = |ssid: &mut String, sig: i32, sec: bool, best: &mut std::collections::HashMap<String, WifiNetwork>| {
        if ssid.is_empty() {
            return;
        }
        let s = std::mem::take(ssid);
        let conn = connected_ssid.map(|c| c == s).unwrap_or(false);
        best.entry(s.clone())
            .and_modify(|e| {
                if sig > e.signal_dbm {
                    e.signal_dbm = sig;
                }
                e.secured |= sec;
                e.connected |= conn;
            })
            .or_insert(WifiNetwork {
                ssid: s,
                signal_dbm: sig,
                secured: sec,
                connected: conn,
            });
    };

    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("BSS ") {
            flush(&mut cur_ssid, cur_sig, cur_sec, &mut best);
            cur_sig = -90;
            cur_sec = false;
        } else if let Some(rest) = t.strip_prefix("SSID:") {
            cur_ssid = rest.trim().to_string();
        } else if let Some(rest) = t.strip_prefix("signal:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<f32>() {
                    cur_sig = v.round() as i32;
                }
            }
        } else if t.starts_with("RSN:") || t.starts_with("WPA:") || t.contains("Privacy") {
            cur_sec = true;
        }
    }
    flush(&mut cur_ssid, cur_sig, cur_sec, &mut best);

    let mut out: Vec<WifiNetwork> = best.into_values().collect();
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal_dbm.cmp(&a.signal_dbm)));
    out
}

pub fn current_wifi_ssid() -> Option<String> {
    let out = Command::new("iw").args(["dev", "wlan0", "link"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    for line in s.lines() {
        if let Some(rest) = line.trim().strip_prefix("SSID:") {
            let ssid = rest.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_string());
            }
        }
    }
    None
}

pub fn scan_wifi_networks() -> Result<Vec<WifiNetwork>, String> {
    let _ = Command::new("ip").args(["link", "set", "wlan0", "up"]).status();
    let out = Command::new("iw")
        .args(["dev", "wlan0", "scan"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("iw scan unavailable: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Wi-Fi scan failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let connected = current_wifi_ssid();
    Ok(parse_iw_scan_output(
        &String::from_utf8_lossy(&out.stdout),
        connected.as_deref(),
    ))
}

pub fn connect_wifi_network(ssid: &str, passphrase: Option<&str>) -> Result<String, String> {
    if ssid.is_empty() || ssid.contains('\n') || ssid.contains('\r') || ssid.contains('"') {
        return Err("Invalid SSID".into());
    }
    let conf_path = Path::new("/etc/wpa_supplicant/wpa_supplicant-wlan0.conf");
    if let Some(parent) = conf_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut conf = String::from("ctrl_interface=DIR=/var/run/wpa_supplicant GROUP=netdev\nupdate_config=1\n\n");
    if let Some(pass) = passphrase {
        if pass.len() < 8 || pass.len() > 63 {
            return Err("WPA passphrase must be 8–63 characters".into());
        }
        let out = Command::new("wpa_passphrase")
            .arg(ssid)
            .arg(pass)
            .output()
            .map_err(|e| format!("wpa_passphrase failed: {e}"))?;
        if !out.status.success() {
            return Err("wpa_passphrase rejected credentials".into());
        }
        // Strip cleartext `#psk=...` comment line before persisting
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if !line.trim_start().starts_with("#psk=") {
                conf.push_str(line);
                conf.push('\n');
            }
        }
    } else {
        conf.push_str(&format!("network={{\n  ssid=\"{ssid}\"\n  key_mgmt=NONE\n}}\n"));
    }
    std::fs::write(conf_path, conf).map_err(|e| format!("write wpa_supplicant conf: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(conf_path, std::fs::Permissions::from_mode(0o600));
    }
    let _ = Command::new("ip").args(["link", "set", "wlan0", "up"]).status();
    let _ = Command::new("pkill").args(["-f", "wpa_supplicant.*wlan0"]).status();
    let st = Command::new("wpa_supplicant")
        .args(["-B", "-i", "wlan0", "-c", "/etc/wpa_supplicant/wpa_supplicant-wlan0.conf"])
        .status()
        .map_err(|e| format!("wpa_supplicant start failed: {e}"))?;
    if !st.success() {
        return Err("wpa_supplicant failed to start".into());
    }
    let _ = Command::new("dhclient").args(["-nw", "wlan0"]).status();
    Ok(format!("Connecting to {ssid}..."))
}

pub fn set_alsa_volume_pct(pct: u8) {
    let p = format!("{}%", pct.min(100));
    let _ = Command::new("amixer")
        .args(["-q", "-c", "0", "sset", "Playback", &p])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_iw_scan_sorts_connected_and_signal() {
        let sample = "\
BSS aa:bb:cc:dd:ee:01(on wlan0)
\tsignal: -72.00 dBm
\tSSID: Library_5G
\tRSN: * Version: 1
BSS aa:bb:cc:dd:ee:02(on wlan0)
\tsignal: -48.00 dBm
\tSSID: HomeNet
\tWPA: * Version: 1
";
        let nets = parse_iw_scan_output(sample, Some("Library_5G"));
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].ssid, "Library_5G");
        assert!(nets[0].connected);
        assert!(nets[0].secured);
        assert_eq!(nets[1].ssid, "HomeNet");
        assert_eq!(nets[1].signal_dbm, -48);
    }

    #[test]
    fn battery_history_persists_and_estimates_drain() {
        let p = std::env::temp_dir().join(format!("ultrax_bat_hist_{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let mut h = BatteryHistory::load(p.clone());
        h.record_if_due(BatterySample { ts_s: 1000, pct: 80, uv: 3_900_000, mw: 1500, temp_mc: 35000, charging: false });
        h.record_if_due(BatterySample { ts_s: 4600, pct: 70, uv: 3_800_000, mw: 1600, temp_mc: 36000, charging: false });
        let h2 = BatteryHistory::load(p.clone());
        assert_eq!(h2.samples.len(), 2);
        let (avg_w, drain, vrange, est) = h2.summary();
        assert!((avg_w.unwrap() - 1.55).abs() < 0.01);
        assert!((drain.unwrap() - 10.0).abs() < 0.1);
        assert_eq!(vrange.unwrap(), (3.8, 3.9));
        assert!((est.unwrap() - 7.0).abs() < 0.1);
        let _ = std::fs::remove_file(&p);
    }
}
