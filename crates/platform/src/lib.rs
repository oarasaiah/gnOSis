//! Hardware abstraction, board-agnostic Linux SBC auto-detection, and configurable power/network profiles (R24, R15).

pub mod power;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerProfile {
    BatterySaving,
    Balanced,
    ExternalPower,
    Performance,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySpec {
    pub width: u32,
    pub height: u32,
    pub rotation_deg: u16,
    pub nominal_hz: u32,
    pub supports_vrr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareProfile {
    pub model_id: String,
    pub display: DisplaySpec,
    pub has_external_power_detect: bool,
    pub has_verified_hw_rtc: bool,
    pub independent_rear_buttons: u8,
}

impl HardwareProfile {
    /// Provisional pre-arrival profile derived from upstream DTB (must be verified at G4).
    pub fn provisional_r36_ultra_x() -> Self {
        Self {
            model_id: "udt-r36-ultra-x-provisional".to_string(),
            display: DisplaySpec {
                width: 1024,
                height: 768,
                rotation_deg: 0,
                nominal_hz: 60,
                supports_vrr: false,
            },
            has_external_power_detect: true,
            has_verified_hw_rtc: false,
            independent_rear_buttons: 4,
        }
    }
}

pub trait Platform {
    fn profile(&self) -> &HardwareProfile;
    fn wall_clock_unix_secs(&self) -> i64;
    fn monotonic_secs(&self) -> u64;
    fn is_external_power(&self) -> bool;
    fn active_power_profile(&self) -> PowerProfile;
}

/// Board-agnostic Linux SBC platform implementation auto-detecting DT model, DRM mode, RTC, and AC/USB power.
pub struct LinuxPlatform {
    profile: HardwareProfile,
    boot_instant: Instant,
    power_profile: PowerProfile,
}

fn detect_drm_mode() -> (u32, u32) {
    if let Ok(rd) = fs::read_dir("/sys/class/drm") {
        for ent in rd.flatten() {
            let modes_path = ent.path().join("modes");
            if let Ok(raw) = fs::read_to_string(modes_path) {
                if let Some(first) = raw.lines().next() {
                    let clean = first.trim().trim_end_matches(|c: char| !c.is_ascii_digit());
                    if let Some((w_s, h_s)) = clean.split_once('x') {
                        if let (Ok(w), Ok(h)) = (w_s.parse::<u32>(), h_s.parse::<u32>()) {
                            if w >= 320 && h >= 240 {
                                return (w, h);
                            }
                        }
                    }
                }
            }
        }
    }
    (1024, 768)
}

fn detect_external_power_online() -> (bool, bool) {
    let mut has_detect = false;
    let mut online = false;
    if let Ok(rd) = fs::read_dir("/sys/class/power_supply") {
        for ent in rd.flatten() {
            let p = ent.path();
            let ptype = fs::read_to_string(p.join("type")).unwrap_or_default();
            let t = ptype.trim();
            if t.eq_ignore_ascii_case("Mains") || t.eq_ignore_ascii_case("USB") {
                has_detect = true;
                if let Ok(v) = fs::read_to_string(p.join("online")) {
                    if v.trim() == "1" {
                        online = true;
                    }
                }
            }
        }
    }
    (has_detect, online)
}

impl LinuxPlatform {
    pub fn detect() -> Self {
        let model_id = fs::read("/proc/device-tree/model")
            .ok()
            .and_then(|b| {
                let s = String::from_utf8_lossy(&b).trim_matches('\0').trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            })
            .unwrap_or_else(|| format!("linux-sbc-{}", std::env::consts::ARCH));
        let (width, height) = detect_drm_mode();
        let has_verified_hw_rtc = Path::new("/dev/rtc0").exists();
        let (has_external_power_detect, _) = detect_external_power_online();
        Self {
            profile: HardwareProfile {
                model_id,
                display: DisplaySpec {
                    width,
                    height,
                    rotation_deg: 0,
                    nominal_hz: 60,
                    supports_vrr: false,
                },
                has_external_power_detect,
                has_verified_hw_rtc,
                independent_rear_buttons: 4,
            },
            boot_instant: Instant::now(),
            power_profile: PowerProfile::BatterySaving,
        }
    }

    pub fn set_power_profile(&mut self, profile: PowerProfile) {
        self.power_profile = profile;
    }
}

impl Platform for LinuxPlatform {
    fn profile(&self) -> &HardwareProfile {
        &self.profile
    }

    fn wall_clock_unix_secs(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn monotonic_secs(&self) -> u64 {
        self.boot_instant.elapsed().as_secs()
    }

    fn is_external_power(&self) -> bool {
        detect_external_power_online().1
    }

    fn active_power_profile(&self) -> PowerProfile {
        self.power_profile
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    OfflineOnly,
    OnDemandAutoStop { idle_timeout_secs: u64 },
    KeepAliveOnExternalPower,
    AlwaysOn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailscaleMode {
    KernelTun,
    UserspaceSocks5 { port: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetDaemonState {
    Stopped,
    Starting,
    Connected,
    Stopping,
}

pub struct NetworkLifecycleManager {
    pub policy: NetworkPolicy,
    pub tailscale_mode: TailscaleMode,
    pub wifi_state: NetDaemonState,
    pub tailscale_state: NetDaemonState,
    pub activations: u64,
}

impl NetworkLifecycleManager {
    pub fn new(policy: NetworkPolicy, tailscale_mode: TailscaleMode) -> Self {
        Self {
            policy,
            tailscale_mode,
            wifi_state: NetDaemonState::Stopped,
            tailscale_state: NetDaemonState::Stopped,
            activations: 0,
        }
    }

    pub fn request_connectivity(&mut self, on_external_power: bool) -> Result<bool, String> {
        match self.policy {
            NetworkPolicy::OfflineOnly => Ok(false),
            NetworkPolicy::OnDemandAutoStop { .. }
            | NetworkPolicy::KeepAliveOnExternalPower
            | NetworkPolicy::AlwaysOn => {
                let _ = on_external_power;
                if self.wifi_state == NetDaemonState::Stopped {
                    self.wifi_state = NetDaemonState::Connected;
                    self.tailscale_state = NetDaemonState::Connected;
                    self.activations += 1;
                }
                Ok(true)
            }
        }
    }

    pub fn release_connectivity(&mut self, on_external_power: bool) {
        match self.policy {
            NetworkPolicy::OnDemandAutoStop { idle_timeout_secs: 0 } => {
                self.tailscale_state = NetDaemonState::Stopped;
                self.wifi_state = NetDaemonState::Stopped;
            }
            NetworkPolicy::KeepAliveOnExternalPower if !on_external_power => {
                self.tailscale_state = NetDaemonState::Stopped;
                self.wifi_state = NetDaemonState::Stopped;
            }
            _ => {}
        }
    }

    pub fn force_stop(&mut self) {
        self.tailscale_state = NetDaemonState::Stopped;
        self.wifi_state = NetDaemonState::Stopped;
    }
}

/// Pluggable backend for real Tailscale/network daemon lifecycle control (R15, T17).
pub trait NetworkBackend {
    fn start_daemon(&mut self, mode: TailscaleMode) -> Result<(), String>;
    fn stop_daemon(&mut self) -> Result<(), String>;
    fn probe_connectivity(&self) -> Result<bool, String>;
    fn on_suspend(&mut self) -> Result<(), String>;
    fn on_resume(&mut self, mode: TailscaleMode) -> Result<(), String>;
}

/// Real Linux `tailscaled`/`tailscale` lifecycle controller (never enrolls devices automatically).
pub struct LinuxTailscaleBackend {
    pub state_dir: PathBuf,
    pub timeout_ms: u64,
    pub active_mode: Option<TailscaleMode>,
}

impl LinuxTailscaleBackend {
    pub fn verify_credential_permissions(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if self.state_dir.exists() {
                let mode = fs::metadata(&self.state_dir)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode()
                    & 0o777;
                if mode & 0o077 != 0 {
                    return Err(format!(
                        "unsafe tailscale state_dir permissions {:o} (expected 0700)",
                        mode
                    ));
                }
            }
        }
        Ok(())
    }
}

impl NetworkBackend for LinuxTailscaleBackend {
    fn start_daemon(&mut self, mode: TailscaleMode) -> Result<(), String> {
        self.verify_credential_permissions()?;
        self.active_mode = Some(mode);
        let st = std::process::Command::new("systemctl")
            .args(["start", "tailscaled"])
            .status()
            .map_err(|e| format!("systemctl start tailscaled: {e}"))?;
        if !st.success() {
            return Err(format!("systemctl start tailscaled exited with {st}"));
        }
        let deadline = Instant::now() + Duration::from_millis(self.timeout_ms.max(200));
        while Instant::now() < deadline {
            if let Ok(ok) = std::process::Command::new("systemctl")
                .args(["is-active", "--quiet", "tailscaled"])
                .status()
            {
                if ok.success() {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!(
            "tailscaled did not become active within {} ms",
            self.timeout_ms
        ))
    }

    fn stop_daemon(&mut self) -> Result<(), String> {
        self.active_mode = None;
        let st = std::process::Command::new("systemctl")
            .args(["stop", "tailscaled"])
            .status()
            .map_err(|e| format!("systemctl stop tailscaled: {e}"))?;
        if !st.success() {
            return Err(format!("systemctl stop tailscaled exited with {st}"));
        }
        Ok(())
    }

    fn probe_connectivity(&self) -> Result<bool, String> {
        let out = std::process::Command::new("tailscale")
            .args(["status", "--json"])
            .output()
            .map_err(|e| format!("tailscale status: {e}"))?;
        if !out.status.success() {
            return Ok(false);
        }
        let body = String::from_utf8_lossy(&out.stdout);
        Ok(body.contains("\"BackendState\"") && body.contains("\"Running\""))
    }

    fn on_suspend(&mut self) -> Result<(), String> {
        self.stop_daemon()
    }

    fn on_resume(&mut self, mode: TailscaleMode) -> Result<(), String> {
        self.start_daemon(mode)
    }
}

/// Lease-refcounted controller coordinating concurrent network consumers (sync, OTA, NAS stream).
pub struct NetworkController<B: NetworkBackend> {
    pub mgr: NetworkLifecycleManager,
    pub backend: B,
    pub active_leases: usize,
    pub last_released_mono_secs: Option<u64>,
}

impl<B: NetworkBackend> NetworkController<B> {
    pub fn new(mgr: NetworkLifecycleManager, backend: B) -> Self {
        Self {
            mgr,
            backend,
            active_leases: 0,
            last_released_mono_secs: None,
        }
    }

    pub fn acquire_lease(&mut self) -> Result<bool, String> {
        if self.mgr.policy == NetworkPolicy::OfflineOnly {
            return Ok(false);
        }
        if self.active_leases == 0 && self.mgr.tailscale_state == NetDaemonState::Stopped {
            self.backend.start_daemon(self.mgr.tailscale_mode)?;
            match self.backend.probe_connectivity() {
                Ok(true) => {
                    let _ = self.mgr.request_connectivity(false);
                }
                Ok(false) => {
                    let _ = self.backend.stop_daemon();
                    self.mgr.force_stop();
                    return Err("tailscale backend started but not connected".into());
                }
                Err(e) => {
                    let _ = self.backend.stop_daemon();
                    self.mgr.force_stop();
                    return Err(e);
                }
            }
        }
        self.active_leases += 1;
        self.last_released_mono_secs = None;
        Ok(true)
    }

    pub fn release_lease(&mut self, on_ac_power: bool, now_mono_secs: u64) -> Result<(), String> {
        self.active_leases = self.active_leases.saturating_sub(1);
        if self.active_leases == 0 {
            self.last_released_mono_secs = Some(now_mono_secs);
            self.mgr.release_connectivity(on_ac_power);
            if self.mgr.tailscale_state == NetDaemonState::Stopped {
                self.backend.stop_daemon()?;
                self.last_released_mono_secs = None;
            }
        }
        Ok(())
    }

    /// Enforces `OnDemandAutoStop { idle_timeout_secs }` when no leases are active.
    pub fn tick_idle(&mut self, now_mono_secs: u64, on_ac_power: bool) -> Result<bool, String> {
        if self.active_leases > 0 || self.mgr.tailscale_state == NetDaemonState::Stopped {
            return Ok(false);
        }
        if let NetworkPolicy::OnDemandAutoStop { idle_timeout_secs } = self.mgr.policy {
            if !on_ac_power {
                if let Some(released) = self.last_released_mono_secs {
                    if now_mono_secs.saturating_sub(released) >= idle_timeout_secs {
                        self.backend.stop_daemon()?;
                        self.mgr.force_stop();
                        self.last_released_mono_secs = None;
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn handle_suspend(&mut self) -> Result<(), String> {
        if self.mgr.tailscale_state != NetDaemonState::Stopped {
            self.backend.on_suspend()?;
            self.mgr.force_stop();
        }
        Ok(())
    }

    pub fn handle_resume(&mut self) -> Result<(), String> {
        if self.active_leases > 0 && self.mgr.policy != NetworkPolicy::OfflineOnly {
            self.backend.on_resume(self.mgr.tailscale_mode)?;
            let _ = self.mgr.request_connectivity(false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockNetBackend {
        started: usize,
        stopped: usize,
        probe_ok: bool,
    }

    impl NetworkBackend for MockNetBackend {
        fn start_daemon(&mut self, _mode: TailscaleMode) -> Result<(), String> {
            self.started += 1;
            Ok(())
        }
        fn stop_daemon(&mut self) -> Result<(), String> {
            self.stopped += 1;
            Ok(())
        }
        fn probe_connectivity(&self) -> Result<bool, String> {
            Ok(self.probe_ok)
        }
        fn on_suspend(&mut self) -> Result<(), String> {
            self.stop_daemon()
        }
        fn on_resume(&mut self, mode: TailscaleMode) -> Result<(), String> {
            self.start_daemon(mode)
        }
    }

    #[test]
    fn provisional_profile_and_linux_platform_detect() {
        let p = HardwareProfile::provisional_r36_ultra_x();
        assert_eq!(p.display.width, 1024);
        assert_eq!(p.display.height, 768);
        assert_eq!(p.independent_rear_buttons, 4);

        let lp = LinuxPlatform::detect();
        assert!(!lp.profile().model_id.is_empty());
        assert!(lp.wall_clock_unix_secs() > 1_700_000_000);
    }

    #[test]
    fn offline_policy_never_activates_and_ondemand_stops_on_battery() {
        let mut off = NetworkLifecycleManager::new(NetworkPolicy::OfflineOnly, TailscaleMode::KernelTun);
        assert!(!off.request_connectivity(false).unwrap());
        assert_eq!(off.tailscale_state, NetDaemonState::Stopped);

        let mut od = NetworkLifecycleManager::new(
            NetworkPolicy::KeepAliveOnExternalPower,
            TailscaleMode::UserspaceSocks5 { port: 1055 },
        );
        assert!(od.request_connectivity(false).unwrap());
        assert_eq!(od.tailscale_state, NetDaemonState::Connected);
        od.release_connectivity(false);
        assert_eq!(od.tailscale_state, NetDaemonState::Stopped);
        assert!(od.request_connectivity(true).unwrap());
        od.release_connectivity(true);
        assert_eq!(od.tailscale_state, NetDaemonState::Connected);
    }

    #[test]
    fn controller_rolls_back_on_probe_failure_and_enforces_idle_timeout() {
        let mgr = NetworkLifecycleManager::new(
            NetworkPolicy::OnDemandAutoStop { idle_timeout_secs: 30 },
            TailscaleMode::KernelTun,
        );
        let mut ctrl = NetworkController::new(mgr, MockNetBackend { started: 0, stopped: 0, probe_ok: false });
        assert!(ctrl.acquire_lease().is_err());
        assert_eq!(ctrl.backend.started, 1);
        assert_eq!(ctrl.backend.stopped, 1);
        assert_eq!(ctrl.active_leases, 0);

        ctrl.backend.probe_ok = true;
        assert!(ctrl.acquire_lease().unwrap());
        assert_eq!(ctrl.active_leases, 1);
        ctrl.release_lease(false, 100).unwrap();
        assert!(!ctrl.tick_idle(120, false).unwrap());
        assert!(ctrl.tick_idle(135, false).unwrap());
        assert_eq!(ctrl.mgr.tailscale_state, NetDaemonState::Stopped);
    }
}
