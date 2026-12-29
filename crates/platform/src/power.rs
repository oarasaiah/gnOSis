//! Real Linux sysfs hardware power controls: backlight, CPU governor, LED kill-switch,
//! Wi-Fi rfkill soft-block, and safe suspend-to-RAM (R07, R15).

use std::fs;
use std::path::{Path, PathBuf};

use crate::PowerProfile;

pub struct SysfsPowerControl {
    sys_root: PathBuf,
}

impl SysfsPowerControl {
    pub fn system_default() -> Self {
        Self {
            sys_root: PathBuf::from("/sys"),
        }
    }

    pub fn with_sys_root(sys_root: PathBuf) -> Self {
        Self { sys_root }
    }

    fn first_backlight_dir(&self) -> Result<PathBuf, String> {
        let bl = self.sys_root.join("class/backlight");
        let rd = fs::read_dir(&bl).map_err(|e| format!("read {}: {e}", bl.display()))?;
        rd.flatten()
            .next()
            .map(|e| e.path())
            .ok_or_else(|| "no backlight device found in sysfs".into())
    }

    pub fn get_backlight_pct(&self) -> Result<u8, String> {
        let dir = self.first_backlight_dir()?;
        let cur: u32 = fs::read_to_string(dir.join("brightness"))
            .map_err(|e| e.to_string())?
            .trim()
            .parse()
            .map_err(|_| "invalid brightness".to_string())?;
        let max: u32 = fs::read_to_string(dir.join("max_brightness"))
            .map_err(|e| e.to_string())?
            .trim()
            .parse()
            .map_err(|_| "invalid max_brightness".to_string())?;
        if max == 0 {
            return Err("invalid max_brightness: 0".into());
        }
        if cur == 0 {
            return Ok(0);
        }
        let linear = (cur as f64 / max as f64).clamp(0.0, 1.0);
        Ok((linear.sqrt() * 100.0).round().clamp(0.0, 100.0) as u8)
    }

    /// Sets backlight percentage using a perceptual gamma^2 curve into hardware PWM.
    /// `0` writes explicit hardware `0` (true display blackout); nonzero percentages clamp
    /// into `[5..=100]%` with a safe nonzero floor (`min(3, max)..=max`) after validating
    /// `max_brightness > 0`.
    pub fn set_backlight_pct(&self, pct: u8) -> Result<(), String> {
        let dir = self.first_backlight_dir()?;
        let max: u32 = fs::read_to_string(dir.join("max_brightness"))
            .map_err(|e| e.to_string())?
            .trim()
            .parse()
            .map_err(|_| "invalid max_brightness".to_string())?;
        if max == 0 {
            return Err("invalid max_brightness: 0".into());
        }
        let raw = if pct == 0 {
            0
        } else {
            let safe_pct = pct.clamp(5, 100) as f64;
            let gamma = (safe_pct / 100.0).powi(2);
            let min_raw = 3u32.min(max);
            ((gamma * max as f64).round() as u32).clamp(min_raw, max)
        };
        fs::write(dir.join("brightness"), raw.to_string())
            .map_err(|e| format!("write brightness: {e}"))
    }

    pub fn set_cpu_governor(&self, governor: &str) -> Result<usize, String> {
        let cpu_root = self.sys_root.join("devices/system/cpu");
        let rd = fs::read_dir(&cpu_root).map_err(|e| format!("read {}: {e}", cpu_root.display()))?;
        let mut updated = 0usize;
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("cpu") && name[3..].chars().all(|c| c.is_ascii_digit()) {
                let gov_path = ent.path().join("cpufreq/scaling_governor");
                if gov_path.exists() {
                    fs::write(&gov_path, governor)
                        .map_err(|e| format!("write {}: {e}", gov_path.display()))?;
                    updated += 1;
                }
            }
        }
        if updated == 0 {
            return Err("no cpufreq scaling_governor nodes found".into());
        }
        Ok(updated)
    }

    pub fn apply_power_profile(&self, profile: PowerProfile) -> Result<String, String> {
        let avail_path = self
            .sys_root
            .join("devices/system/cpu/cpu0/cpufreq/scaling_available_governors");
        let avail = fs::read_to_string(&avail_path).unwrap_or_default();
        let candidates: &[&str] = match profile {
            PowerProfile::BatterySaving => &["powersave", "conservative", "schedutil", "ondemand"],
            PowerProfile::Balanced | PowerProfile::ExternalPower | PowerProfile::Custom => {
                &["schedutil", "ondemand", "interactive", "conservative"]
            }
            PowerProfile::Performance => &["performance", "schedutil", "ondemand"],
        };
        let chosen = candidates
            .iter()
            .find(|g| avail.split_whitespace().any(|a| a == **g))
            .copied()
            .unwrap_or(candidates[0]);
        self.set_cpu_governor(chosen)?;
        Ok(chosen.to_string())
    }

    /// Writes `0` to all `/sys/class/leds/*/brightness` nodes (disables distracting/power-draining LEDs).
    pub fn set_all_leds_off(&self) -> Result<usize, String> {
        let leds_dir = self.sys_root.join("class/leds");
        if !leds_dir.exists() {
            return Ok(0);
        }
        let mut off_count = 0usize;
        for ent in fs::read_dir(&leds_dir).map_err(|e| e.to_string())?.flatten() {
            let b = ent.path().join("brightness");
            if b.exists() && fs::write(&b, "0").is_ok() {
                off_count += 1;
            }
        }
        Ok(off_count)
    }

    /// Soft-blocks or unblocks all WLAN rfkill switches in `/sys/class/rfkill/rfkill*`.
    pub fn set_wifi_soft_block(&self, blocked: bool) -> Result<usize, String> {
        let rf_dir = self.sys_root.join("class/rfkill");
        if !rf_dir.exists() {
            return Ok(0);
        }
        let mut count = 0usize;
        for ent in fs::read_dir(&rf_dir).map_err(|e| e.to_string())?.flatten() {
            let p = ent.path();
            let rtype = fs::read_to_string(p.join("type")).unwrap_or_default();
            if rtype.trim().eq_ignore_ascii_case("wlan") {
                fs::write(p.join("soft"), if blocked { "1" } else { "0" })
                    .map_err(|e| format!("write rfkill soft: {e}"))?;
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn suspend_to_ram(&self) -> Result<(), String> {
        let state = Path::new(&self.sys_root).join("power/state");
        fs::write(&state, "mem").map_err(|e| format!("suspend_to_ram: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysfs_power_control_backlight_governor_leds_and_rfkill() {
        let root = std::env::temp_dir().join(format!("ultrax_sysfs_pwr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        // Mock backlight
        let bl = root.join("class/backlight/backlight");
        fs::create_dir_all(&bl).unwrap();
        fs::write(bl.join("max_brightness"), "255").unwrap();
        fs::write(bl.join("brightness"), "128").unwrap();

        // Mock cpufreq
        let cpu0 = root.join("devices/system/cpu/cpu0/cpufreq");
        fs::create_dir_all(&cpu0).unwrap();
        fs::write(cpu0.join("scaling_available_governors"), "conservative ondemand powersave performance").unwrap();
        fs::write(cpu0.join("scaling_governor"), "performance").unwrap();

        // Mock LED & rfkill
        let led = root.join("class/leds/joystick_rgb");
        fs::create_dir_all(&led).unwrap();
        fs::write(led.join("brightness"), "255").unwrap();

        let rf = root.join("class/rfkill/rfkill0");
        fs::create_dir_all(&rf).unwrap();
        fs::write(rf.join("type"), "wlan\n").unwrap();
        fs::write(rf.join("soft"), "0\n").unwrap();

        let ctrl = SysfsPowerControl::with_sys_root(root.clone());
        assert!((ctrl.get_backlight_pct().unwrap() as i32 - 71).abs() <= 2);
        ctrl.set_backlight_pct(0).unwrap(); // explicit 0 blackout
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "0");
        assert_eq!(ctrl.get_backlight_pct().unwrap(), 0);
        ctrl.set_backlight_pct(1).unwrap(); // nonzero safe floor
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "3");
        assert!(ctrl.get_backlight_pct().unwrap() >= 4);

        let chosen = ctrl.apply_power_profile(PowerProfile::BatterySaving).unwrap();
        assert_eq!(chosen, "powersave");
        assert_eq!(fs::read_to_string(cpu0.join("scaling_governor")).unwrap(), "powersave");

        assert_eq!(ctrl.set_all_leds_off().unwrap(), 1);
        assert_eq!(fs::read_to_string(led.join("brightness")).unwrap(), "0");

        assert_eq!(ctrl.set_wifi_soft_block(true).unwrap(), 1);
        assert_eq!(fs::read_to_string(rf.join("soft")).unwrap(), "1");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sysfs_backlight_blackout_safe_floor_and_max_validation() {
        let root = std::env::temp_dir().join(format!("ultrax_sysfs_bl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bl = root.join("class/backlight/panel0");
        fs::create_dir_all(&bl).unwrap();
        let ctrl = SysfsPowerControl::with_sys_root(root.clone());

        // 1. Standard max=255: 0 writes raw 0, nonzero clamps to safe floor raw 3, >=100 clamps to 255.
        fs::write(bl.join("max_brightness"), "255\n").unwrap();
        fs::write(bl.join("brightness"), "100").unwrap();
        ctrl.set_backlight_pct(0).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "0");
        assert_eq!(ctrl.get_backlight_pct().unwrap(), 0);

        ctrl.set_backlight_pct(1).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "3");
        ctrl.set_backlight_pct(5).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "3");
        ctrl.set_backlight_pct(100).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "255");
        ctrl.set_backlight_pct(200).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "255");

        // 2. Small hardware max (max=2 and max=1): nonzero floor never exceeds hardware max.
        fs::write(bl.join("max_brightness"), "2").unwrap();
        ctrl.set_backlight_pct(0).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "0");
        ctrl.set_backlight_pct(1).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "2");

        fs::write(bl.join("max_brightness"), "1").unwrap();
        ctrl.set_backlight_pct(0).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "0");
        ctrl.set_backlight_pct(5).unwrap();
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "1");

        // 3. Invalid max_brightness=0 or non-numeric: rejected without overwriting brightness.
        fs::write(bl.join("max_brightness"), "0").unwrap();
        fs::write(bl.join("brightness"), "77").unwrap();
        assert!(ctrl.set_backlight_pct(0).is_err());
        assert!(ctrl.set_backlight_pct(50).is_err());
        assert!(ctrl.get_backlight_pct().is_err());
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "77");

        fs::write(bl.join("max_brightness"), "invalid").unwrap();
        assert!(ctrl.set_backlight_pct(0).is_err());
        assert!(ctrl.set_backlight_pct(50).is_err());
        assert_eq!(fs::read_to_string(bl.join("brightness")).unwrap(), "77");

        let _ = fs::remove_dir_all(&root);
    }
}
