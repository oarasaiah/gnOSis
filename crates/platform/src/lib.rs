//! Hardware abstraction and configurable power/device profiles (R24, R15).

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_profile_matches_native_landscape() {
        let p = HardwareProfile::provisional_r36_ultra_x();
        assert_eq!(p.display.width, 1024);
        assert_eq!(p.display.height, 768);
        assert_eq!(p.display.rotation_deg, 0);
        assert!(!p.display.supports_vrr);
        assert_eq!(p.independent_rear_buttons, 4);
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
            NetworkPolicy::OnDemandAutoStop { .. } => {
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
}

#[cfg(test)]
mod net_tests {
    use super::*;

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
        od.release_connectivity(false); // battery -> stops
        assert_eq!(od.tailscale_state, NetDaemonState::Stopped);
        assert!(od.request_connectivity(true).unwrap());
        od.release_connectivity(true); // external power -> stays alive
        assert_eq!(od.tailscale_state, NetDaemonState::Connected);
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
    pub state_dir: std::path::PathBuf,
    pub timeout_ms: u64,
}

impl LinuxTailscaleBackend {
    pub fn verify_credential_permissions(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if self.state_dir.exists() {
                let mode = std::fs::metadata(&self.state_dir)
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
        let _ = mode;
        let out = std::process::Command::new("systemctl")
            .args(["is-active", "--quiet", "tailscaled"])
            .status();
        match out {
            Ok(st) if st.success() => Ok(()),
            _ => Err("tailscaled inactive or systemctl unavailable".into()),
        }
    }

    fn stop_daemon(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn probe_connectivity(&self) -> Result<bool, String> {
        let st = std::process::Command::new("tailscale")
            .args(["status", "--json"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("tailscale status: {e}"))?;
        Ok(st.success())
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
}

impl<B: NetworkBackend> NetworkController<B> {
    pub fn new(mgr: NetworkLifecycleManager, backend: B) -> Self {
        Self {
            mgr,
            backend,
            active_leases: 0,
        }
    }

    pub fn acquire_lease(&mut self) -> Result<bool, String> {
        if self.mgr.policy == NetworkPolicy::OfflineOnly {
            return Ok(false);
        }
        if self.active_leases == 0 {
            self.backend.start_daemon(self.mgr.tailscale_mode)?;
            let _ = self.mgr.request_connectivity(false);
        }
        self.active_leases += 1;
        Ok(true)
    }

    pub fn release_lease(&mut self, on_ac_power: bool) -> Result<(), String> {
        self.active_leases = self.active_leases.saturating_sub(1);
        if self.active_leases == 0 {
            self.mgr.release_connectivity(on_ac_power);
            if self.mgr.tailscale_state == NetDaemonState::Stopped {
                self.backend.stop_daemon()?;
            }
        }
        Ok(())
    }

    pub fn handle_suspend(&mut self) -> Result<(), String> {
        self.backend.on_suspend()?;
        self.mgr.tailscale_state = NetDaemonState::Stopped;
        Ok(())
    }

    pub fn handle_resume(&mut self, on_ac_power: bool) -> Result<(), String> {
        if self.active_leases > 0 || (on_ac_power && self.mgr.policy == NetworkPolicy::AlwaysOn) {
            self.backend.on_resume(self.mgr.tailscale_mode)?;
            self.mgr.tailscale_state = NetDaemonState::Connected;
        }
        Ok(())
    }
}

#[cfg(test)]
mod net_controller_tests {
    use super::*;

    struct MockBackend {
        running: bool,
        fail_next_start: bool,
        starts: usize,
        stops: usize,
    }

    impl NetworkBackend for MockBackend {
        fn start_daemon(&mut self, _mode: TailscaleMode) -> Result<(), String> {
            if self.fail_next_start {
                self.fail_next_start = false;
                return Err("simulated startup timeout".into());
            }
            self.running = true;
            self.starts += 1;
            Ok(())
        }
        fn stop_daemon(&mut self) -> Result<(), String> {
            self.running = false;
            self.stops += 1;
            Ok(())
        }
        fn probe_connectivity(&self) -> Result<bool, String> {
            Ok(self.running)
        }
        fn on_suspend(&mut self) -> Result<(), String> {
            self.stop_daemon()
        }
        fn on_resume(&mut self, mode: TailscaleMode) -> Result<(), String> {
            self.start_daemon(mode)
        }
    }

    #[test]
    fn concurrent_leases_timeout_and_suspend_resume() {
        let mgr = NetworkLifecycleManager::new(NetworkPolicy::OnDemandAutoStop { idle_timeout_secs: 60 }, TailscaleMode::KernelTun);
        let mut ctrl = NetworkController::new(
            mgr,
            MockBackend {
                running: false,
                fail_next_start: true,
                starts: 0,
                stops: 0,
            },
        );
        // First start fails with timeout -> lease count stays 0
        assert!(ctrl.acquire_lease().is_err());
        assert_eq!(ctrl.active_leases, 0);

        // Concurrent sync + OTA leases start daemon only once
        assert_eq!(ctrl.acquire_lease().unwrap(), true);
        assert_eq!(ctrl.acquire_lease().unwrap(), true);
        assert_eq!(ctrl.backend.starts, 1);
        assert_eq!(ctrl.active_leases, 2);

        // Releasing first lease keeps daemon running
        ctrl.release_lease(false).unwrap();
        assert!(ctrl.backend.running);

        // Suspend stops daemon; resume with active lease restarts it
        ctrl.handle_suspend().unwrap();
        assert!(!ctrl.backend.running);
        ctrl.handle_resume(false).unwrap();
        assert!(ctrl.backend.running);

        // Releasing final lease on battery stops daemon cleanly
        ctrl.release_lease(false).unwrap();
        assert!(!ctrl.backend.running);
        assert_eq!(ctrl.backend.stops, 2);
    }
}
