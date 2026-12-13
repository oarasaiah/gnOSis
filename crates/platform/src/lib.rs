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
