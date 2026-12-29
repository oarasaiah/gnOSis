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

#[derive(Debug, Clone, Default)]
pub struct BatteryLifetimeStats {
    pub cumulative_discharge_pct: f64,
    pub total_uptime_secs: u64,
    pub boot_count: u64,
    pub min_temp_mc: i32,
    pub max_temp_mc: i32,
    pub min_uv: i64,
    pub max_uv: i64,
    pub last_pct: u8,
    pub last_ts_s: i64,
}

impl BatteryLifetimeStats {
    pub fn charge_cycles(&self) -> f64 {
        self.cumulative_discharge_pct / 100.0
    }

    pub fn load(path: &Path) -> Self {
        let mut out = Self::default();
        let Ok(raw) = std::fs::read_to_string(path) else {
            return out;
        };
        for line in raw.lines() {
            let l = line.trim().trim_end_matches(',');
            let Some((k, v)) = l.split_once(':') else { continue };
            let key = k.trim().trim_matches('"');
            let val = v.trim().trim_matches('"');
            match key {
                "cumulative_discharge_pct" => if let Ok(x) = val.parse() { out.cumulative_discharge_pct = x; },
                "total_uptime_secs" => if let Ok(x) = val.parse() { out.total_uptime_secs = x; },
                "boot_count" => if let Ok(x) = val.parse() { out.boot_count = x; },
                "min_temp_mc" => if let Ok(x) = val.parse() { out.min_temp_mc = x; },
                "max_temp_mc" => if let Ok(x) = val.parse() { out.max_temp_mc = x; },
                "min_uv" => if let Ok(x) = val.parse() { out.min_uv = x; },
                "max_uv" => if let Ok(x) = val.parse() { out.max_uv = x; },
                "last_pct" => if let Ok(x) = val.parse() { out.last_pct = x; },
                "last_ts_s" => if let Ok(x) = val.parse() { out.last_ts_s = x; },
                _ => {}
            }
        }
        out
    }

    pub fn save_atomic(&self, path: &Path) {
        let json = format!(
            "{{\n  \"cumulative_discharge_pct\": {:.3},\n  \"total_uptime_secs\": {},\n  \"boot_count\": {},\n  \"min_temp_mc\": {},\n  \"max_temp_mc\": {},\n  \"min_uv\": {},\n  \"max_uv\": {},\n  \"last_pct\": {},\n  \"last_ts_s\": {}\n}}\n",
            self.cumulative_discharge_pct,
            self.total_uptime_secs,
            self.boot_count,
            self.min_temp_mc,
            self.max_temp_mc,
            self.min_uv,
            self.max_uv,
            self.last_pct,
            self.last_ts_s,
        );
        let tmp = path.with_extension("json.tmp");
        if let Ok(mut f) = std::fs::File::create(&tmp) {
            if f.write_all(json.as_bytes()).is_ok() && f.sync_all().is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}

pub struct BatteryHistory {
    path: PathBuf,
    lifetime_path: PathBuf,
    pub samples: Vec<BatterySample>,
    pub lifetime: BatteryLifetimeStats,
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
        if samples.len() > 4320 {
            let drain = samples.len() - 4320;
            samples.drain(0..drain);
        }
        let lifetime_path = path.with_file_name("battery_lifetime.json");
        let mut lifetime = BatteryLifetimeStats::load(&lifetime_path);
        lifetime.boot_count = lifetime.boot_count.saturating_add(1);
        lifetime.save_atomic(&lifetime_path);
        Self { path, lifetime_path, samples, lifetime }
    }

    pub fn record_if_due(&mut self, sample: BatterySample) {
        if let Some(last) = self.samples.last() {
            let dt = sample.ts_s.saturating_sub(last.ts_s);
            let dp = sample.pct.abs_diff(last.pct);
            if dt < 60 && dp == 0 && sample.charging == last.charging {
                return;
            }
        }
        if self.lifetime.last_pct > 0 && !sample.charging && sample.pct < self.lifetime.last_pct {
            self.lifetime.cumulative_discharge_pct += (self.lifetime.last_pct - sample.pct) as f64;
        }
        if self.lifetime.last_ts_s > 0 && sample.ts_s > self.lifetime.last_ts_s {
            let dt = (sample.ts_s - self.lifetime.last_ts_s) as u64;
            if dt <= 600 {
                self.lifetime.total_uptime_secs = self.lifetime.total_uptime_secs.saturating_add(dt);
            }
        }
        if sample.temp_mc > 0 {
            if self.lifetime.min_temp_mc == 0 || sample.temp_mc < self.lifetime.min_temp_mc {
                self.lifetime.min_temp_mc = sample.temp_mc;
            }
            if sample.temp_mc > self.lifetime.max_temp_mc {
                self.lifetime.max_temp_mc = sample.temp_mc;
            }
        }
        if sample.uv > 0 {
            if self.lifetime.min_uv == 0 || sample.uv < self.lifetime.min_uv {
                self.lifetime.min_uv = sample.uv;
            }
            if sample.uv > self.lifetime.max_uv {
                self.lifetime.max_uv = sample.uv;
            }
        }
        self.lifetime.last_pct = sample.pct;
        self.lifetime.last_ts_s = sample.ts_s;
        self.lifetime.save_atomic(&self.lifetime_path);

        self.samples.push(sample);
        if self.samples.len() > 4320 {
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
            let _ = f.sync_data();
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

const WIFI_CONF_PATH: &str = "/data/secrets/wifi_networks.conf";
const LEGACY_WIFI_CONF_PATH: &str = "/data/study/wifi_networks.conf";
const WPA_HEADER: &str = "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\ncountry=US\n\n";

pub fn unblock_wifi_rfkill() {
    if let Ok(rd) = std::fs::read_dir("/sys/class/rfkill") {
        for ent in rd.flatten() {
            let p = ent.path();
            if std::fs::read_to_string(p.join("type"))
                .map(|t| t.trim() == "wlan")
                .unwrap_or(false)
            {
                let _ = std::fs::write(p.join("soft"), b"0\n");
            }
        }
    }
}

pub fn stop_wpa_supplicant_wlan0() {
    let _ = Command::new("pkill")
        .args(["-TERM", "-f", "wpa_supplicant.*wlan0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for _ in 0..12 {
        let alive = Command::new("pgrep")
            .args(["-f", "wpa_supplicant.*wlan0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|st| st.success())
            .unwrap_or(false);
        if !alive {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = std::fs::remove_file("/run/wpa_supplicant/wlan0");
    let _ = std::fs::remove_file("/var/run/wpa_supplicant/wlan0");
}

pub fn parse_ipv4_from_ip_addr(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        for (i, &t) in toks.iter().enumerate() {
            if t == "inet" {
                if let Some(&cidr) = toks.get(i + 1) {
                    let ip = cidr.split('/').next().unwrap_or("");
                    if !ip.is_empty() && ip != "127.0.0.1" {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn current_wifi_ipv4() -> Option<String> {
    let out = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", "wlan0"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ipv4_from_ip_addr(&String::from_utf8_lossy(&out.stdout))
}

/// Parses `network={...}` blocks from a wpa_supplicant config, preserving all other SSIDs
/// and replacing/appending the block for `target_ssid`.
pub fn upsert_wpa_network_block(existing: &str, target_ssid: &str, new_block: &str) -> String {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut cur = String::new();
    let mut in_net = false;
    let mut cur_ssid = String::new();
    for line in existing.lines() {
        let t = line.trim();
        if !in_net {
            if t.starts_with("network={") {
                in_net = true;
                cur.clear();
                cur_ssid.clear();
                cur.push_str(line);
                cur.push('\n');
            }
        } else {
            cur.push_str(line);
            cur.push('\n');
            if let Some(rest) = t.strip_prefix("ssid=\"") {
                if let Some(end) = rest.find('"') {
                    cur_ssid = rest[..end].to_string();
                }
            }
            if t == "}" {
                in_net = false;
                if !cur_ssid.is_empty() && cur_ssid != target_ssid {
                    blocks.push((cur_ssid.clone(), cur.clone()));
                }
            }
        }
    }
    blocks.push((target_ssid.to_string(), format!("{}\n", new_block.trim())));
    let mut out = String::from(WPA_HEADER);
    for (_, blk) in blocks {
        out.push_str(&blk);
        out.push('\n');
    }
    out
}

pub fn list_saved_wifi_ssids_from_str(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("ssid=\"") {
            if let Some(end) = rest.find('"') {
                let s = &rest[..end];
                if !s.is_empty() && !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
        }
    }
    out
}

pub fn list_saved_wifi_ssids_paths(legacy: &Path, target: &Path) -> Vec<String> {
    let _ = migrate_wifi_conf_paths(legacy, target);
    if let Ok(raw) = std::fs::read_to_string(target) {
        list_saved_wifi_ssids_from_str(&raw)
    } else if let Ok(raw) = std::fs::read_to_string(legacy) {
        // Fallback read if migration write failed so user networks stay visible/recoverable
        list_saved_wifi_ssids_from_str(&raw)
    } else {
        Vec::new()
    }
}

pub fn list_saved_wifi_ssids() -> Vec<String> {
    list_saved_wifi_ssids_paths(Path::new(LEGACY_WIFI_CONF_PATH), Path::new(WIFI_CONF_PATH))
}

pub fn has_saved_wifi_network(ssid: &str) -> bool {
    list_saved_wifi_ssids().iter().any(|s| s == ssid)
}

pub fn forget_saved_wifi_networks_paths(legacy: &Path, target: &Path) -> Result<String, String> {
    if target.exists() {
        std::fs::remove_file(target).map_err(|e| format!("remove private wifi conf: {e}"))?;
    }
    if legacy.exists() {
        std::fs::remove_file(legacy).map_err(|e| format!("remove legacy wifi conf: {e}"))?;
    }
    Ok("Forgot all saved Wi-Fi networks".into())
}

pub fn forget_saved_wifi_networks() -> Result<String, String> {
    stop_wpa_supplicant_wlan0();
    let _ = std::fs::remove_file("/etc/wpa_supplicant/wpa_supplicant-wlan0.conf");
    forget_saved_wifi_networks_paths(Path::new(LEGACY_WIFI_CONF_PATH), Path::new(WIFI_CONF_PATH))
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
    unblock_wifi_rfkill();
    let _ = Command::new("ip").args(["link", "set", "wlan0", "up"]).status();
    let mut last_err = String::new();
    for attempt in 0..2 {
        let out = Command::new("iw")
            .args(["dev", "wlan0", "scan"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("iw scan unavailable: {e}"))?;
        if out.status.success() {
            let connected = current_wifi_ssid();
            return Ok(parse_iw_scan_output(
                &String::from_utf8_lossy(&out.stdout),
                connected.as_deref(),
            ));
        }
        last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if attempt == 0 && last_err.to_ascii_lowercase().contains("busy") {
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        }
        break;
    }
    Err(format!("Wi-Fi scan failed: {last_err}"))
}

fn start_wpa_and_wait_dhcp(target_ssid: Option<&str>) -> Result<String, String> {
    start_wpa_with_conf(WIFI_CONF_PATH, target_ssid)
}

fn start_wpa_with_conf(conf_path: &str, target_ssid: Option<&str>) -> Result<String, String> {
    unblock_wifi_rfkill();
    let _ = Command::new("ip").args(["link", "set", "wlan0", "up"]).status();
    stop_wpa_supplicant_wlan0();

    let out = Command::new("wpa_supplicant")
        .args(["-B", "-D", "nl80211,wext", "-i", "wlan0", "-c", conf_path])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("wpa_supplicant start failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "wpa_supplicant failed to start".into()
        } else {
            format!("wpa_supplicant error: {err}")
        });
    }

    let _ = Command::new("networkctl").args(["reconfigure", "wlan0"]).status();

    // Poll up to 10 seconds for association + DHCP IPv4
    let mut last_ssid: Option<String> = None;
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(400));
        if let Some(ssid) = current_wifi_ssid() {
            let matched = target_ssid.map(|t| t == ssid).unwrap_or(true);
            if matched {
                last_ssid = Some(ssid.clone());
                if let Some(ip) = current_wifi_ipv4() {
                    let _ = Command::new("timedatectl").args(["set-ntp", "true"]).status();
                    return Ok(format!("Connected to {ssid} ({ip})"));
                }
            }
        }
    }
    if let Some(ssid) = last_ssid {
        Err(format!("Joined {ssid} (waiting for DHCP IP)"))
    } else if let Some(t) = target_ssid {
        Err(format!("Could not join {t} (check password)"))
    } else {
        Err("No saved Wi-Fi network in range".into())
    }
}


/// Explicit Wi-Fi connection state machine (§11).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiConnectionState {
    Off,
    Scanning,
    Joining { ssid: String },
    AddressAcquired,
    LocalOnly,
    SignInRequired { portal_url: Option<String> },
    Online,
    Failed(String),
}

#[allow(dead_code)]
impl WifiConnectionState {
    pub fn label(&self) -> String {
        match self {
            WifiConnectionState::Off => "Off".into(),
            WifiConnectionState::Scanning => "Scanning...".into(),
            WifiConnectionState::Joining { ssid } => format!("Joining {ssid}..."),
            WifiConnectionState::AddressAcquired => "Address acquired".into(),
            WifiConnectionState::LocalOnly => "Local only (no internet)".into(),
            WifiConnectionState::SignInRequired { .. } => "Sign-in required (captive portal)".into(),
            WifiConnectionState::Online => "Online".into(),
            WifiConnectionState::Failed(e) => format!("Failed: {e}"),
        }
    }
}

/// Computes standard IEEE 802.11i WPA2-PSK (PBKDF2-HMAC-SHA1, 4096 iterations, 32 bytes hex)
/// entirely in-process so passphrases never enter command-line arguments (P0 05).
pub fn compute_wpa2_psk_hex(ssid: &str, passphrase: &str) -> String {
    use std::num::NonZeroU32;
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA1,
        NonZeroU32::new(4096).unwrap(),
        ssid.as_bytes(),
        passphrase.as_bytes(),
        &mut out,
    );
    hex::encode(out)
}

fn extract_wpa_network_blocks(raw: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_ssid = String::new();
    let mut in_net = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("network={") {
            in_net = true;
            cur.clear();
            cur_ssid.clear();
            cur.push_str(line);
            cur.push('\n');
            continue;
        }
        if in_net {
            cur.push_str(line);
            cur.push('\n');
            if let Some(rest) = t.strip_prefix("ssid=\"") {
                if let Some(end) = rest.find('"') {
                    cur_ssid = rest[..end].to_string();
                }
            }
            if t == "}" {
                in_net = false;
                if !cur_ssid.is_empty() {
                    blocks.push((cur_ssid.clone(), cur.clone()));
                }
            }
        }
    }
    blocks
}

/// Idempotently migrates `legacy` Wi-Fi config to private `target` (`0600`).
/// - If only `legacy` exists: writes validated `0600` copy to `target`, verifies bytes & permissions, then removes `legacy`.
/// - If both exist: merges any SSID blocks present only in `legacy` into `target` (target wins on duplicate SSIDs), validates, then removes `legacy`.
/// - On ANY write or validation error: leaves `legacy` completely intact and recoverable.
pub fn migrate_wifi_conf_paths(legacy: &Path, target: &Path) -> Result<bool, String> {
    if !legacy.exists() {
        return Ok(false);
    }
    let legacy_raw = std::fs::read_to_string(legacy)
        .map_err(|e| format!("read legacy wifi conf: {e}"))?;
    let legacy_blocks = extract_wpa_network_blocks(&legacy_raw);
    let legacy_ssids = list_saved_wifi_ssids_from_str(&legacy_raw);

    let merged = if target.exists() {
        let target_raw = std::fs::read_to_string(target)
            .map_err(|e| format!("read target wifi conf: {e}"))?;
        let mut final_blocks = extract_wpa_network_blocks(&target_raw);
        let existing_ssids: Vec<String> = final_blocks.iter().map(|(s, _)| s.clone()).collect();
        for (ssid, blk) in legacy_blocks {
            if !existing_ssids.iter().any(|x| x == &ssid) {
                final_blocks.push((ssid, blk));
            }
        }
        let mut out = String::from(WPA_HEADER);
        for (_, blk) in final_blocks {
            out.push_str(blk.trim());
            out.push_str("\n\n");
        }
        out
    } else if legacy_raw.contains("ctrl_interface=") {
        legacy_raw.clone()
    } else {
        let mut out = String::from(WPA_HEADER);
        for (_, blk) in legacy_blocks {
            out.push_str(blk.trim());
            out.push_str("\n\n");
        }
        out
    };

    // Write privately from first byte (0700 dir, 0600 file)
    ultrax_storage::write_atomic_durable_private(target, merged.as_bytes())
        .map_err(|e| format!("write migrated private wifi conf: {e}"))?;

    // Validate written target bytes, SSIDs, and 0600 permissions BEFORE retiring legacy!
    let verify_raw = std::fs::read_to_string(target)
        .map_err(|e| format!("verify migrated wifi conf readback: {e}"))?;
    if verify_raw != merged {
        return Err("migrated wifi conf readback mismatch; legacy retained".into());
    }
    let verify_ssids = list_saved_wifi_ssids_from_str(&verify_raw);
    for ssid in &legacy_ssids {
        if !verify_ssids.iter().any(|x| x == ssid) {
            return Err(format!("migrated wifi conf missing SSID '{ssid}'; legacy retained"));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(target)
            .map_err(|e| format!("stat migrated wifi conf: {e}"))?
            .permissions()
            .mode()
            & 0o777;
        if mode != 0o600 {
            return Err(format!("migrated wifi conf has unsafe mode {:o}; legacy retained", mode));
        }
    }

    std::fs::remove_file(legacy)
        .map_err(|e| format!("retire legacy wifi conf after valid migration: {e}"))?;
    Ok(true)
}

pub fn migrate_legacy_wifi_conf() -> Result<bool, String> {
    migrate_wifi_conf_paths(Path::new(LEGACY_WIFI_CONF_PATH), Path::new(WIFI_CONF_PATH))
}

/// Returns the current IPv4 address on `wlan0`, if any.
pub fn wlan0_ipv4_addr() -> Option<String> {
    let out = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", "wlan0"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ipv4_from_ip_addr(&String::from_utf8_lossy(&out.stdout))
}

/// Checks whether `wlan0` has a default route.
pub fn wlan0_has_default_route() -> bool {
    Command::new("ip")
        .args(["-4", "route", "show", "default", "dev", "wlan0"])
        .output()
        .ok()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

/// Probes actual live `wlan0` association, IPv4, and route state (never relying solely on `wifi_enabled`).
pub fn probe_live_wifi_state(wifi_enabled: bool) -> WifiConnectionState {
    if !wifi_enabled {
        return WifiConnectionState::Off;
    }
    let ssid = current_wifi_ssid();
    let ip = wlan0_ipv4_addr();
    match (ssid, ip) {
        (Some(_), Some(_)) => {
            if wlan0_has_default_route() {
                WifiConnectionState::Online
            } else {
                WifiConnectionState::LocalOnly
            }
        }
        (Some(s), None) => WifiConnectionState::Joining { ssid: s },
        (None, Some(_)) => WifiConnectionState::AddressAcquired,
        (None, None) => WifiConnectionState::Failed("Not connected".into()),
    }
}

/// Removes a single saved Wi-Fi network from the private wpa_supplicant config at explicit paths (§11).
pub fn forget_wifi_network_paths(legacy: &Path, target: &Path, ssid: &str) -> Result<String, String> {
    let _ = migrate_wifi_conf_paths(legacy, target);
    let conf_path = if target.exists() {
        target
    } else if legacy.exists() {
        legacy
    } else {
        return Ok(format!("No saved network '{ssid}'"));
    };
    let existing = std::fs::read_to_string(conf_path)
        .map_err(|e| format!("read wifi conf: {e}"))?;
    let mut kept = Vec::new();
    let mut in_blk = false;
    let mut cur_blk = String::new();
    let mut removed = false;
    let needle = format!("ssid=\"{ssid}\"");
    for line in existing.lines() {
        let t = line.trim();
        if t.starts_with("network={") {
            in_blk = true;
            cur_blk.clear();
            cur_blk.push_str(line);
            cur_blk.push('\n');
            continue;
        }
        if in_blk {
            cur_blk.push_str(line);
            cur_blk.push('\n');
            if t == "}" {
                in_blk = false;
                if cur_blk.lines().any(|l| l.trim() == needle) {
                    removed = true;
                } else {
                    kept.push(cur_blk.clone());
                }
            }
        } else {
            kept.push(format!("{line}\n"));
        }
    }
    let updated: String = kept.concat();
    ultrax_storage::write_atomic_durable_private(conf_path, updated.as_bytes())
        .map_err(|e| format!("write private wifi conf: {e}"))?;
    if removed {
        Ok(format!("Forgot Wi-Fi '{ssid}'"))
    } else {
        Ok(format!("'{ssid}' was not saved"))
    }
}

/// Removes a single saved Wi-Fi network from the private wpa_supplicant config (§11).
#[allow(dead_code)]
pub fn forget_wifi_network(ssid: &str) -> Result<String, String> {
    forget_wifi_network_paths(
        Path::new(LEGACY_WIFI_CONF_PATH),
        Path::new(WIFI_CONF_PATH),
        ssid,
    )
}

/// Removes all saved Wi-Fi networks (§11).
#[allow(dead_code)]
pub fn forget_all_wifi_networks() -> Result<String, String> {
    let _ = std::fs::remove_file(WIFI_CONF_PATH);
    let _ = std::fs::remove_file(LEGACY_WIFI_CONF_PATH);
    Ok("Forgot all saved Wi-Fi networks".into())
}

pub fn reconnect_saved_wifi() -> Result<String, String> {
    let mig_err = migrate_legacy_wifi_conf().err();
    let conf_path = if Path::new(WIFI_CONF_PATH).exists() {
        WIFI_CONF_PATH
    } else if Path::new(LEGACY_WIFI_CONF_PATH).exists() {
        // Fallback to legacy path if migration failed (e.g., read-only target dir)
        LEGACY_WIFI_CONF_PATH
    } else {
        if let Some(e) = mig_err {
            return Err(format!("Wi-Fi migration failed: {e}"));
        }
        return Err("No saved Wi-Fi networks".into());
    };
    start_wpa_with_conf(conf_path, None)
}

pub fn connect_wifi_network(ssid: &str, passphrase: Option<&str>) -> Result<String, String> {
    if ssid.is_empty() || ssid.contains('\n') || ssid.contains('\r') || ssid.contains('"') {
        return Err("Invalid SSID".into());
    }
    let conf_path = Path::new(WIFI_CONF_PATH);
    if let Some(parent) = conf_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(conf_path).unwrap_or_default();

    let _ = migrate_legacy_wifi_conf();
    let existing = std::fs::read_to_string(conf_path).unwrap_or(existing);

    let updated = if let Some(pass) = passphrase {
        if pass.len() < 8 || pass.len() > 63 {
            return Err("WPA passphrase must be 8–63 characters".into());
        }
        // Compute WPA2-PSK in pure Rust via PBKDF2-HMAC-SHA1 (4096 iterations) so the
        // passphrase NEVER appears in process argv or /proc/<pid>/cmdline (P0 05).
        let psk_hex = compute_wpa2_psk_hex(ssid, pass);
        let blk = format!("network={{\n\tssid=\"{ssid}\"\n\tpsk={psk_hex}\n}}\n");
        upsert_wpa_network_block(&existing, ssid, &blk)
    } else if has_saved_wifi_network(ssid) {
        existing
    } else {
        let blk = format!("network={{\n\tssid=\"{ssid}\"\n\tkey_mgmt=NONE\n}}\n");
        upsert_wpa_network_block(&existing, ssid, &blk)
    };

    ultrax_storage::write_atomic_durable_private(conf_path, updated.as_bytes())
        .map_err(|e| format!("write private wifi conf: {e}"))?;

    start_wpa_and_wait_dhcp(Some(ssid))
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioOutput {
    Speaker,
    Aux,
}

impl AudioOutput {
    pub fn label(self) -> &'static str {
        match self {
            AudioOutput::Speaker => "Speaker",
            AudioOutput::Aux => "AUX (Headphones)",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AudioOutput::Speaker => "speaker",
            AudioOutput::Aux => "aux",
        }
    }

    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("aux") || s.eq_ignore_ascii_case("headphones") {
            AudioOutput::Aux
        } else {
            AudioOutput::Speaker
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            AudioOutput::Speaker => AudioOutput::Aux,
            AudioOutput::Aux => AudioOutput::Speaker,
        }
    }
}

/// Routes RK817 audio exclusively to built-in Speaker or 3.5mm AUX Headphones.
pub fn set_audio_output(out: AudioOutput) {
    let (path_val, spk_sw, hp_sw) = match out {
        AudioOutput::Speaker => ("SPK", "on", "off"),
        AudioOutput::Aux => ("HP", "off", "on"),
    };
    for args in [
        ["-q", "-c", "0", "cset", "name=Playback Path", path_val],
        ["-q", "-c", "0", "cset", "name=Speaker Switch", spk_sw],
        ["-q", "-c", "0", "cset", "name=Headphone Switch", hp_sw],
        ["-q", "-c", "0", "cset", "name=Main Mic Switch", "off"],
    ] {
        let _ = Command::new("amixer")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Powers down the RK817 external speaker amplifier (`gpio-103 spk-ctl` -> LOW)
/// and internal DAC/Class-D stages when no audio is playing, preventing 2.4 GHz
/// Wi-Fi RF interference through the rear speaker and reducing idle power draw.
pub fn set_audio_idle() {
    for args in [
        ["-q", "-c", "0", "cset", "name=Playback Path", "HP"],
        ["-q", "-c", "0", "cset", "name=Playback Path", "OFF"],
        ["-q", "-c", "0", "cset", "name=Speaker Switch", "off"],
        ["-q", "-c", "0", "cset", "name=Headphone Switch", "off"],
        ["-q", "-c", "0", "cset", "name=Main Mic Switch", "off"],
    ] {
        let _ = Command::new("amixer")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn set_alsa_volume_pct(pct: u8) {
    let p = format!("{}%", pct.min(100));
    for ctrl in ["Master", "Playback", "PCM"] {
        if let Ok(s) = Command::new("amixer")
            .args(["-q", "-c", "0", "sset", ctrl, &p])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if s.success() {
                return;
            }
        }
    }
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
    fn wpa_upsert_preserves_other_networks_and_updates_existing() {
        let b1 = "network={\n\tssid=\"Home\"\n\tpsk=1111\n}\n";
        let c1 = upsert_wpa_network_block("", "Home", b1);
        assert_eq!(list_saved_wifi_ssids_from_str(&c1), vec!["Home"]);
        assert!(!c1.contains("GROUP=netdev"));

        let b2 = "network={\n\tssid=\"Campus\"\n\tpsk=2222\n}\n";
        let c2 = upsert_wpa_network_block(&c1, "Campus", b2);
        assert_eq!(list_saved_wifi_ssids_from_str(&c2), vec!["Home", "Campus"]);

        let b1_new = "network={\n\tssid=\"Home\"\n\tpsk=9999\n}\n";
        let c3 = upsert_wpa_network_block(&c2, "Home", b1_new);
        assert_eq!(list_saved_wifi_ssids_from_str(&c3), vec!["Campus", "Home"]);
        assert!(c3.contains("psk=9999"));
        assert!(!c3.contains("psk=1111"));
    }

    #[test]
    fn parses_ipv4_from_ip_addr_output() {
        let sample = "3: wlan0    inet 192.168.1.42/24 metric 1024 brd 192.168.1.255 scope global dynamic wlan0\\       valid_lft 86399sec preferred_lft 86399sec\n";
        assert_eq!(parse_ipv4_from_ip_addr(sample).as_deref(), Some("192.168.1.42"));
        assert_eq!(parse_ipv4_from_ip_addr("1: lo inet 127.0.0.1/8 scope host lo\n"), None);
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

    #[test]
    fn wifi_migration_matrix_old_new_both_neither_failed_write_repeat_and_forget() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("wifi_mig_matrix").unwrap();
        let root = dir.path();
        let legacy_blk = "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\ncountry=US\n\nnetwork={\n\tssid=\"HomeNet\"\n\tpsk=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n}\n";
        let new_blk = "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\ncountry=US\n\nnetwork={\n\tssid=\"CampusNet\"\n\tpsk=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n}\n";

        // 1. Neither exists -> no-op
        let leg1 = root.join("case1_old.conf");
        let tgt1 = root.join("sec1/new.conf");
        assert_eq!(migrate_wifi_conf_paths(&leg1, &tgt1).unwrap(), false);
        assert!(list_saved_wifi_ssids_paths(&leg1, &tgt1).is_empty());

        // 2. Old-only -> migrates to private 0600 target and retires legacy
        let leg2 = root.join("case2_old.conf");
        let tgt2 = root.join("sec2/new.conf");
        std::fs::write(&leg2, legacy_blk).unwrap();
        assert_eq!(migrate_wifi_conf_paths(&leg2, &tgt2).unwrap(), true);
        assert!(!leg2.exists(), "legacy should be retired after verified migration");
        assert!(tgt2.exists());
        assert_eq!(list_saved_wifi_ssids_paths(&leg2, &tgt2), vec!["HomeNet"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tgt2).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Repeated launch is idempotent
        assert_eq!(migrate_wifi_conf_paths(&leg2, &tgt2).unwrap(), false);
        assert_eq!(list_saved_wifi_ssids_paths(&leg2, &tgt2), vec!["HomeNet"]);

        // 3. New-only -> untouched
        let leg3 = root.join("case3_old.conf");
        let tgt3 = root.join("sec3/new.conf");
        ultrax_storage::write_atomic_durable_private(&tgt3, new_blk.as_bytes()).unwrap();
        assert_eq!(migrate_wifi_conf_paths(&leg3, &tgt3).unwrap(), false);
        assert_eq!(list_saved_wifi_ssids_paths(&leg3, &tgt3), vec!["CampusNet"]);

        // 4. Both exist -> merges unique SSIDs safely without losing either
        let leg4 = root.join("case4_old.conf");
        let tgt4 = root.join("sec4/new.conf");
        std::fs::write(&leg4, legacy_blk).unwrap();
        ultrax_storage::write_atomic_durable_private(&tgt4, new_blk.as_bytes()).unwrap();
        assert_eq!(migrate_wifi_conf_paths(&leg4, &tgt4).unwrap(), true);
        assert!(!leg4.exists());
        let ssids4 = list_saved_wifi_ssids_paths(&leg4, &tgt4);
        assert!(ssids4.contains(&"CampusNet".to_string()));
        assert!(ssids4.contains(&"HomeNet".to_string()));

        // 5. Failed write (target path is a directory) -> error AND legacy stays intact!
        let leg5 = root.join("case5_old.conf");
        let tgt5 = root.join("sec5_is_dir");
        std::fs::write(&leg5, legacy_blk).unwrap();
        std::fs::create_dir_all(&tgt5).unwrap();
        assert!(migrate_wifi_conf_paths(&leg5, &tgt5).is_err());
        assert!(leg5.exists(), "legacy MUST survive failed migration write");
        assert_eq!(list_saved_wifi_ssids_paths(&leg5, &tgt5), vec!["HomeNet"]);

        // 6. Explicit forget removes BOTH files and prevents resurrection on next launch
        let leg6 = root.join("case6_old.conf");
        let tgt6 = root.join("sec6/new.conf");
        std::fs::write(&leg6, legacy_blk).unwrap();
        ultrax_storage::write_atomic_durable_private(&tgt6, new_blk.as_bytes()).unwrap();
        forget_saved_wifi_networks_paths(&leg6, &tgt6).unwrap();
        assert!(!leg6.exists());
        assert!(!tgt6.exists());
        assert!(list_saved_wifi_ssids_paths(&leg6, &tgt6).is_empty());

        dir.cleanup().unwrap();
    }

}
