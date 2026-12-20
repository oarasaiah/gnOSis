//! Linux /proc & /sys memory, I/O, thread, context-switch, power, thermal, and latency telemetry (R06, R07, R18, R19).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default)]
pub struct ProcMetrics {
    pub pss_kib: u64,
    pub rss_kib: u64,
    pub vm_hwm_kib: u64,
    pub vm_rss_kib: u64,
    pub threads: u64,
    pub voluntary_ctxt_switches: u64,
    pub nonvoluntary_ctxt_switches: u64,
    pub rchar_bytes: u64,
    pub wchar_bytes: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
}

fn parse_kib_field(content: &str, key: &str) -> u64 {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(num) = rest.split_whitespace().next() {
                if let Ok(v) = num.parse::<u64>() {
                    return v;
                }
            }
        }
    }
    0
}

fn sample_all_threads_ctxt() -> Option<(u64, u64, u64)> {
    let rd = fs::read_dir("/proc/self/task").ok()?;
    let mut threads = 0u64;
    let mut vol = 0u64;
    let mut nonvol = 0u64;
    for ent in rd.flatten() {
        threads += 1;
        if let Ok(st) = fs::read_to_string(ent.path().join("status")) {
            vol = vol.saturating_add(parse_kib_field(&st, "voluntary_ctxt_switches:"));
            nonvol = nonvol.saturating_add(parse_kib_field(&st, "nonvoluntary_ctxt_switches:"));
        }
    }
    if threads > 0 {
        Some((threads, vol, nonvol))
    } else {
        None
    }
}

pub fn sample_proc_metrics() -> ProcMetrics {
    let mut m = ProcMetrics::default();
    if let Ok(smaps) = fs::read_to_string("/proc/self/smaps_rollup") {
        m.pss_kib = parse_kib_field(&smaps, "Pss:");
        m.rss_kib = parse_kib_field(&smaps, "Rss:");
    }
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        m.vm_hwm_kib = parse_kib_field(&status, "VmHWM:");
        m.vm_rss_kib = parse_kib_field(&status, "VmRSS:");
        m.threads = parse_kib_field(&status, "Threads:");
        m.voluntary_ctxt_switches = parse_kib_field(&status, "voluntary_ctxt_switches:");
        m.nonvoluntary_ctxt_switches = parse_kib_field(&status, "nonvoluntary_ctxt_switches:");
    }
    if let Some((t, vol, nonvol)) = sample_all_threads_ctxt() {
        m.threads = t;
        m.voluntary_ctxt_switches = vol;
        m.nonvoluntary_ctxt_switches = nonvol;
    }
    if let Ok(io) = fs::read_to_string("/proc/self/io") {
        m.rchar_bytes = parse_kib_field(&io, "rchar:");
        m.wchar_bytes = parse_kib_field(&io, "wchar:");
        m.read_bytes = parse_kib_field(&io, "read_bytes:");
        m.write_bytes = parse_kib_field(&io, "write_bytes:");
    }
    m
}

#[derive(Debug, Clone, Default)]
pub struct SystemTelemetrySnapshot {
    pub timestamp_unix_ms: u64,
    pub proc: ProcMetrics,
    pub mem_total_kib: u64,
    pub mem_available_kib: u64,
    pub swap_total_kib: u64,
    pub swap_free_kib: u64,
    pub cpu_freqs_khz: Vec<u64>,
    pub cpu_governor: Option<String>,
    pub thermal_zones_mc: Vec<(String, i32)>,
    pub battery_capacity_pct: Option<i32>,
    pub battery_status: Option<String>,
    pub battery_voltage_uv: Option<i64>,
    pub battery_current_ua: Option<i64>,
    pub battery_power_mw: Option<i64>,
    pub external_power_online: Option<bool>,
    pub backlight_brightness: Option<u32>,
    pub backlight_max_brightness: Option<u32>,
    pub wifi_operstate: Option<String>,
}

fn read_trimmed(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn opt_str_json(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_string(),
    }
}

fn opt_num_json<T: ToString>(v: &Option<T>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

impl SystemTelemetrySnapshot {
    pub fn to_json_line(&self) -> String {
        let freqs: Vec<String> = self.cpu_freqs_khz.iter().map(|f| f.to_string()).collect();
        let therms: Vec<String> = self
            .thermal_zones_mc
            .iter()
            .map(|(k, v)| format!("[\"{}\",{}]", json_escape(k), v))
            .collect();
        format!(
            "{{\"ts_ms\":{},\"pss_kib\":{},\"rss_kib\":{},\"vm_hwm_kib\":{},\"threads\":{},\"vol_ctxt\":{},\"nonvol_ctxt\":{},\"write_bytes\":{},\"mem_total_kib\":{},\"mem_avail_kib\":{},\"swap_total_kib\":{},\"swap_free_kib\":{},\"cpu_freqs_khz\":[{}],\"cpu_gov\":{},\"thermals_mc\":[{}],\"bat_pct\":{},\"bat_status\":{},\"bat_uv\":{},\"bat_ua\":{},\"bat_mw\":{},\"ac_online\":{},\"bl_cur\":{},\"bl_max\":{},\"wifi\":{}}}",
            self.timestamp_unix_ms,
            self.proc.pss_kib,
            self.proc.rss_kib,
            self.proc.vm_hwm_kib,
            self.proc.threads,
            self.proc.voluntary_ctxt_switches,
            self.proc.nonvoluntary_ctxt_switches,
            self.proc.write_bytes,
            self.mem_total_kib,
            self.mem_available_kib,
            self.swap_total_kib,
            self.swap_free_kib,
            freqs.join(","),
            opt_str_json(&self.cpu_governor),
            therms.join(","),
            opt_num_json(&self.battery_capacity_pct),
            opt_str_json(&self.battery_status),
            opt_num_json(&self.battery_voltage_uv),
            opt_num_json(&self.battery_current_ua),
            opt_num_json(&self.battery_power_mw),
            opt_num_json(&self.external_power_online),
            opt_num_json(&self.backlight_brightness),
            opt_num_json(&self.backlight_max_brightness),
            opt_str_json(&self.wifi_operstate),
        )
    }
}

pub fn sample_system_telemetry() -> SystemTelemetrySnapshot {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut s = SystemTelemetrySnapshot {
        timestamp_unix_ms: ts_ms,
        proc: sample_proc_metrics(),
        ..Default::default()
    };

    if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
        s.mem_total_kib = parse_kib_field(&mi, "MemTotal:");
        s.mem_available_kib = parse_kib_field(&mi, "MemAvailable:");
        s.swap_total_kib = parse_kib_field(&mi, "SwapTotal:");
        s.swap_free_kib = parse_kib_field(&mi, "SwapFree:");
    }

    for cpu_idx in 0..32 {
        let p = PathBuf::from(format!(
            "/sys/devices/system/cpu/cpu{cpu_idx}/cpufreq/scaling_cur_freq"
        ));
        if let Some(val) = read_trimmed(&p).and_then(|v| v.parse::<u64>().ok()) {
            s.cpu_freqs_khz.push(val);
        } else if cpu_idx > 0 {
            break;
        }
    }
    s.cpu_governor = read_trimmed(Path::new(
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor",
    ));

    if let Ok(rd) = fs::read_dir("/sys/class/thermal") {
        let mut zones = Vec::new();
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("thermal_zone") {
                let ztype = read_trimmed(&ent.path().join("type")).unwrap_or(name);
                if let Some(temp) = read_trimmed(&ent.path().join("temp"))
                    .and_then(|v| v.parse::<i32>().ok())
                {
                    zones.push((ztype, temp));
                }
            }
        }
        zones.sort_by(|a, b| a.0.cmp(&b.0));
        s.thermal_zones_mc = zones;
    }

    if let Ok(rd) = fs::read_dir("/sys/class/power_supply") {
        for ent in rd.flatten() {
            let p = ent.path();
            let ptype = read_trimmed(&p.join("type")).unwrap_or_default();
            if ptype.eq_ignore_ascii_case("Battery") {
                s.battery_capacity_pct =
                    read_trimmed(&p.join("capacity")).and_then(|v| v.parse().ok());
                s.battery_status = read_trimmed(&p.join("status"));
                s.battery_voltage_uv =
                    read_trimmed(&p.join("voltage_now")).and_then(|v| v.parse().ok());
                s.battery_current_ua =
                    read_trimmed(&p.join("current_now")).and_then(|v| v.parse().ok());
                if let Some(pw_uw) =
                    read_trimmed(&p.join("power_now")).and_then(|v| v.parse::<i64>().ok())
                {
                    s.battery_power_mw = Some(pw_uw.abs() / 1000);
                } else if let (Some(v), Some(i)) = (s.battery_voltage_uv, s.battery_current_ua) {
                    s.battery_power_mw =
                        Some(((v.abs() as i128 * i.abs() as i128) / 1_000_000_000) as i64);
                }
            } else if ptype.eq_ignore_ascii_case("Mains") || ptype.eq_ignore_ascii_case("USB") {
                if let Some(online) = read_trimmed(&p.join("online")) {
                    let is_on = online == "1";
                    s.external_power_online =
                        Some(s.external_power_online.unwrap_or(false) || is_on);
                }
            }
        }
    }

    if let Ok(rd) = fs::read_dir("/sys/class/backlight") {
        if let Some(ent) = rd.flatten().next() {
            let p = ent.path();
            s.backlight_brightness =
                read_trimmed(&p.join("brightness")).and_then(|v| v.parse().ok());
            s.backlight_max_brightness =
                read_trimmed(&p.join("max_brightness")).and_then(|v| v.parse().ok());
        }
    }

    if let Ok(rd) = fs::read_dir("/sys/class/net") {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("wl") {
                s.wifi_operstate = read_trimmed(&ent.path().join("operstate"));
                break;
            }
        }
    }

    s
}

/// RAM-buffered JSONL telemetry logger minimizing SD-card write wear during continuous logging.
pub struct TelemetryLogger {
    output_path: PathBuf,
    max_buffered: usize,
    buffer: Vec<String>,
}

impl TelemetryLogger {
    pub fn new(output_path: PathBuf, max_buffered: usize) -> Self {
        Self {
            output_path,
            max_buffered: max_buffered.max(1),
            buffer: Vec::with_capacity(max_buffered.max(1)),
        }
    }

    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    pub fn record(&mut self, snap: &SystemTelemetrySnapshot) -> io::Result<()> {
        self.buffer.push(snap.to_json_line());
        if self.buffer.len() >= self.max_buffered {
            let _ = self.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<usize> {
        if self.buffer.is_empty() {
            return Ok(0);
        }
        if let Some(parent) = self.output_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.output_path)?;
        let count = self.buffer.len();
        for line in &self.buffer {
            writeln!(f, "{line}")?;
        }
        f.flush()?;
        self.buffer.clear();
        Ok(count)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LatencySummary {
    pub count: usize,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

pub fn summarize_latencies_us(samples: &mut [u64]) -> LatencySummary {
    if samples.is_empty() {
        return LatencySummary::default();
    }
    samples.sort_unstable();
    let n = samples.len();
    let idx = |pct: usize| -> usize { ((n - 1) * pct) / 100 };
    LatencySummary {
        count: n,
        p50_us: samples[idx(50)],
        p95_us: samples[idx(95)],
        p99_us: samples[idx(99)],
        max_us: samples[n - 1],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_and_proc_metrics_work() {
        let mut s = vec![10, 50, 20, 40, 30, 100, 60, 70, 80, 90];
        let sum = summarize_latencies_us(&mut s);
        assert_eq!(sum.count, 10);
        assert_eq!(sum.max_us, 100);
        assert!(sum.p95_us >= sum.p50_us);
        let pm = sample_proc_metrics();
        assert!(pm.threads >= 1);
    }

    #[test]
    fn system_telemetry_snapshot_and_ram_buffered_logger() {
        let snap = sample_system_telemetry();
        assert!(snap.mem_total_kib > 0);
        assert!(snap.proc.threads >= 1);
        let line = snap.to_json_line();
        assert!(line.starts_with('{') && line.ends_with('}'));
        assert!(line.contains("\"mem_total_kib\":"));

        let path = std::env::temp_dir().join(format!("ultrax_telem_test_{}.jsonl", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut logger = TelemetryLogger::new(path.clone(), 3);
        logger.record(&snap).unwrap();
        logger.record(&snap).unwrap();
        assert_eq!(logger.buffered_len(), 2);
        assert!(!path.exists()); // Not flushed to disk yet
        logger.record(&snap).unwrap();
        assert_eq!(logger.buffered_len(), 0); // Auto-flushed at 3
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content.lines().count(), 3);
        let _ = fs::remove_file(&path);
    }
}
