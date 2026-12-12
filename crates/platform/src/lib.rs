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
