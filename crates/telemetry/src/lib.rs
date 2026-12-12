//! Linux /proc memory, I/O, thread, context-switch, and latency percentile telemetry (R06, R18, R19).

use std::fs;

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
    if let Ok(io) = fs::read_to_string("/proc/self/io") {
        m.rchar_bytes = parse_kib_field(&io, "rchar:");
        m.wchar_bytes = parse_kib_field(&io, "wchar:");
        m.read_bytes = parse_kib_field(&io, "read_bytes:");
        m.write_bytes = parse_kib_field(&io, "write_bytes:");
    }
    m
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
}
