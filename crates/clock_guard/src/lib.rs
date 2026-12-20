//! Offline wall-clock integrity & anti-drift guard (R26, ADR-0004).
//! - Separates local trusted checkpoint (`clock.ckpt`) from advisory Anki revlog anchor.
//! - Prevents erroneous future synced revlog timestamps from permanently locking out recovery.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const MIN_VALID_UNIX_SECS: i64 = 1_735_689_600; // 2025-01-01T00:00:00Z
pub const MAX_ALLOWED_BACKWARD_SKEW_SECS: i64 = 300;
pub const MAX_PLAUSIBLE_FORWARD_JUMP_SECS: i64 = 365 * 86_400;
pub const MAX_FUTURE_REVLOG_SKEW_SECS: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointPolicy {
    EveryReview,
    MinIntervalSecs(u64),
    OnCloseOrSuspendOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockTrustState {
    Trusted { wall_unix_secs: i64 },
    UntrustedBeforeMinEpoch { observed_unix_secs: i64 },
    UntrustedBackwardJump { observed_unix_secs: i64, floor_unix_secs: i64 },
    UntrustedForwardJump { observed_unix_secs: i64, floor_unix_secs: i64 },
    UntrustedCorruptCheckpoint,
}

pub struct ClockGuard {
    checkpoint_path: PathBuf,
    policy: CheckpointPolicy,
    corrupt_on_load: bool,
    last_persisted_wall_secs: i64,
    last_known_wall_secs: i64,
    durable_revlog_anchor_secs: i64,
    future_revlog_anomaly_secs: Option<i64>,
    manual_override_active: bool,
    last_monotonic_secs: u64,
    last_persist_monotonic_secs: u64,
    checkpoint_writes: u64,
}

impl ClockGuard {
    pub fn load_or_init(checkpoint_path: &Path, initial_monotonic_secs: u64) -> io::Result<Self> {
        let mut corrupt_on_load = false;
        let last_persisted_wall_secs = if checkpoint_path.exists() {
            let raw = fs::read_to_string(checkpoint_path)?;
            match raw.trim().parse::<i64>() {
                Ok(v) if v >= MIN_VALID_UNIX_SECS => v,
                _ => {
                    corrupt_on_load = true;
                    0
                }
            }
        } else {
            0
        };
        Ok(Self {
            checkpoint_path: checkpoint_path.to_path_buf(),
            policy: CheckpointPolicy::MinIntervalSecs(60),
            corrupt_on_load,
            last_persisted_wall_secs,
            last_known_wall_secs: last_persisted_wall_secs,
            durable_revlog_anchor_secs: 0,
            future_revlog_anomaly_secs: None,
            manual_override_active: false,
            last_monotonic_secs: initial_monotonic_secs,
            last_persist_monotonic_secs: initial_monotonic_secs,
            checkpoint_writes: 0,
        })
    }

    pub fn set_policy(&mut self, policy: CheckpointPolicy) {
        self.policy = policy;
    }

    pub fn checkpoint_writes(&self) -> u64 {
        self.checkpoint_writes
    }

    pub fn future_revlog_anomaly_secs(&self) -> Option<i64> {
        self.future_revlog_anomaly_secs
    }

    /// Incorporates the latest durably committed Anki revlog timestamp as a second independent floor.
    /// Rejects implausibly far-future revlog entries (> reference_wall + 1 day when reference is valid)
    /// as an anomaly rather than poisoning the monotonic floor and permanently locking out recovery.
    pub fn sync_durable_revlog_anchor(
        &mut self,
        latest_revlog_unix_secs: i64,
        reference_wall_secs: Option<i64>,
    ) {
        if latest_revlog_unix_secs < MIN_VALID_UNIX_SECS || self.manual_override_active {
            return;
        }
        if let Some(ref_wall) = reference_wall_secs {
            if ref_wall >= MIN_VALID_UNIX_SECS
                && latest_revlog_unix_secs > ref_wall + MAX_FUTURE_REVLOG_SKEW_SECS
            {
                self.future_revlog_anomaly_secs = Some(latest_revlog_unix_secs);
                return; // Do NOT poison floor with erroneous future synced timestamp!
            }
        }
        if self.last_persisted_wall_secs > 0
            && latest_revlog_unix_secs
                > self.last_persisted_wall_secs + MAX_PLAUSIBLE_FORWARD_JUMP_SECS
        {
            self.future_revlog_anomaly_secs = Some(latest_revlog_unix_secs);
            return;
        }
        self.durable_revlog_anchor_secs = self
            .durable_revlog_anchor_secs
            .max(latest_revlog_unix_secs);
        self.last_known_wall_secs = self
            .last_known_wall_secs
            .max(self.durable_revlog_anchor_secs);
    }

    pub fn effective_floor_secs(&self) -> i64 {
        if self.manual_override_active {
            return self.last_known_wall_secs.max(self.last_persisted_wall_secs);
        }
        self.last_known_wall_secs
            .max(self.last_persisted_wall_secs)
            .max(self.durable_revlog_anchor_secs)
    }

    pub fn evaluate(&self, observed_wall_secs: i64) -> ClockTrustState {
        if self.corrupt_on_load {
            return ClockTrustState::UntrustedCorruptCheckpoint;
        }
        if observed_wall_secs < MIN_VALID_UNIX_SECS {
            return ClockTrustState::UntrustedBeforeMinEpoch {
                observed_unix_secs: observed_wall_secs,
            };
        }
        let floor = self.effective_floor_secs();
        if floor > 0 && observed_wall_secs + MAX_ALLOWED_BACKWARD_SKEW_SECS < floor {
            return ClockTrustState::UntrustedBackwardJump {
                observed_unix_secs: observed_wall_secs,
                floor_unix_secs: floor,
            };
        }
        if floor > 0 && observed_wall_secs - floor > MAX_PLAUSIBLE_FORWARD_JUMP_SECS {
            return ClockTrustState::UntrustedForwardJump {
                observed_unix_secs: observed_wall_secs,
                floor_unix_secs: floor,
            };
        }
        ClockTrustState::Trusted {
            wall_unix_secs: observed_wall_secs,
        }
    }

    pub fn record_trusted_checkpoint(
        &mut self,
        wall_secs: i64,
        monotonic_secs: u64,
    ) -> io::Result<()> {
        if let ClockTrustState::Trusted { .. } = self.evaluate(wall_secs) {
            self.last_known_wall_secs = wall_secs.max(self.last_known_wall_secs);
            self.last_monotonic_secs = monotonic_secs;

            let should_persist = match self.policy {
                CheckpointPolicy::EveryReview => true,
                CheckpointPolicy::MinIntervalSecs(interval) => {
                    self.last_persisted_wall_secs == 0
                        || monotonic_secs.saturating_sub(self.last_persist_monotonic_secs)
                            >= interval
                }
                CheckpointPolicy::OnCloseOrSuspendOnly => false,
            };

            if should_persist {
                self.flush_checkpoint(monotonic_secs)?;
            }
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refusing to persist untrusted wall-clock timestamp",
            ))
        }
    }

    pub fn flush_checkpoint(&mut self, monotonic_secs: u64) -> io::Result<()> {
        let floor = self.effective_floor_secs();
        if floor < MIN_VALID_UNIX_SECS || floor == self.last_persisted_wall_secs {
            return Ok(());
        }
        ultrax_storage::write_atomic_durable(
            &self.checkpoint_path,
            floor.to_string().as_bytes(),
        )?;
        self.last_persisted_wall_secs = floor;
        self.last_persist_monotonic_secs = monotonic_secs;
        self.checkpoint_writes += 1;
        Ok(())
    }

    /// Explicit manual or NTP recovery. Clears corrupt state and overrides any poisoned future revlog floor.
    pub fn apply_manual_or_ntp_recovery(
        &mut self,
        verified_wall_secs: i64,
        monotonic_secs: u64,
    ) -> io::Result<()> {
        if verified_wall_secs < MIN_VALID_UNIX_SECS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recovery timestamp is before minimum valid epoch",
            ));
        }
        self.corrupt_on_load = false;
        self.manual_override_active = true;
        self.durable_revlog_anchor_secs = 0;
        self.last_known_wall_secs = verified_wall_secs;
        self.last_monotonic_secs = monotonic_secs;
        ultrax_storage::write_atomic_durable(
            &self.checkpoint_path,
            verified_wall_secs.to_string().as_bytes(),
        )?;
        self.last_persisted_wall_secs = verified_wall_secs;
        self.last_persist_monotonic_secs = monotonic_secs;
        self.checkpoint_writes += 1;
        Ok(())
    }

    pub fn monotonic_elapsed_since_checkpoint(&self, current_monotonic_secs: u64) -> u64 {
        current_monotonic_secs.saturating_sub(self.last_monotonic_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_suite_power_loss_future_revlog_corrupt_offline_and_recovery() {
        let dir = std::env::temp_dir().join(format!("ultrax_clock_fault_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cp = dir.join("clock.ckpt");
        let t0 = 1_797_100_000i64;

        // 1. Power loss between batched 60s checkpoints recovered via durable revlog anchor
        let mut g = ClockGuard::load_or_init(&cp, 10).unwrap();
        g.set_policy(CheckpointPolicy::MinIntervalSecs(60));
        g.record_trusted_checkpoint(t0, 10).unwrap();
        let mut g_reboot = ClockGuard::load_or_init(&cp, 0).unwrap();
        g_reboot.sync_durable_revlog_anchor(t0 + 500, Some(t0 + 510));
        assert!(matches!(
            g_reboot.evaluate(t0 + 100),
            ClockTrustState::UntrustedBackwardJump { .. }
        ));

        // 2. Erroneous future synced revlog (year 2035) is flagged as anomaly, does NOT permanently lock out!
        let mut g_future = ClockGuard::load_or_init(&cp, 0).unwrap();
        let year_2035 = t0 + 9 * 365 * 86_400;
        g_future.sync_durable_revlog_anchor(year_2035, Some(t0 + 600));
        assert_eq!(g_future.future_revlog_anomaly_secs(), Some(year_2035));
        assert!(matches!(g_future.evaluate(t0 + 600), ClockTrustState::Trusted { .. }));

        // 3. Legitimate 60-day offline gap without reviews is accepted
        assert!(matches!(
            g_future.evaluate(t0 + 60 * 86_400),
            ClockTrustState::Trusted { .. }
        ));

        // 4. Implausible +2 year forward jump is blocked until manual/NTP recovery
        assert!(matches!(
            g_future.evaluate(t0 + 2 * 365 * 86_400),
            ClockTrustState::UntrustedForwardJump { .. }
        ));

        // 5. Corrupt checkpoint file is detected and recovered via manual/NTP override
        fs::write(&cp, b"CORRUPT").unwrap();
        let mut g_corrupt = ClockGuard::load_or_init(&cp, 0).unwrap();
        assert_eq!(g_corrupt.evaluate(t0 + 700), ClockTrustState::UntrustedCorruptCheckpoint);
        g_corrupt.apply_manual_or_ntp_recovery(t0 + 700, 5).unwrap();
        assert!(matches!(g_corrupt.evaluate(t0 + 705), ClockTrustState::Trusted { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_open_future_revlog_with_wall_hint_does_not_poison_floor() {
        let dir = std::env::temp_dir().join(format!("ultrax_clock_firstopen_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cp = dir.join("clock.ckpt");
        let t0 = 1_797_100_000i64;
        let year_2035 = t0 + 9 * 365 * 86_400;
        let mut g = ClockGuard::load_or_init(&cp, 0).unwrap();
        g.sync_durable_revlog_anchor(year_2035, Some(t0));
        assert_eq!(g.future_revlog_anomaly_secs(), Some(year_2035));
        assert!(matches!(g.evaluate(t0 + 10), ClockTrustState::Trusted { .. }));
        let _ = fs::remove_dir_all(&dir);
    }
}
