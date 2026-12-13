//! Offline wall-clock integrity & anti-drift guard with batched checkpointing and dual-source revlog anchor (R26).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Minimum sane epoch (2025-01-01T00:00:00Z).
pub const MIN_VALID_UNIX_SECS: i64 = 1_735_689_600;
/// Maximum allowed backward clock skew (seconds) for minor NTP adjustments before blocking.
pub const MAX_ALLOWED_BACKWARD_SKEW_SECS: i64 = 300;
/// Maximum plausible forward jump without explicit manual/NTP confirmation (365 days).
pub const MAX_PLAUSIBLE_FORWARD_JUMP_SECS: i64 = 365 * 86_400;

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

    /// Incorporates the latest durably committed Anki revlog timestamp as a second independent floor.
    /// Protects against power loss occurring between batched `clock.ckpt` writes.
    pub fn sync_durable_revlog_anchor(&mut self, latest_revlog_unix_secs: i64) {
        if latest_revlog_unix_secs >= MIN_VALID_UNIX_SECS {
            self.durable_revlog_anchor_secs = self
                .durable_revlog_anchor_secs
                .max(latest_revlog_unix_secs);
            self.last_known_wall_secs = self
                .last_known_wall_secs
                .max(self.durable_revlog_anchor_secs);
        }
    }

    pub fn effective_floor_secs(&self) -> i64 {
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
    fn detects_epoch_reset_backward_forward_corrupt_and_recovers_via_revlog_anchor() {
        let dir = std::env::temp_dir().join(format!("ultrax_clock_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cp = dir.join("clock.ckpt");
        let mut g = ClockGuard::load_or_init(&cp, 10).unwrap();
        g.set_policy(CheckpointPolicy::MinIntervalSecs(60));

        assert!(matches!(
            g.evaluate(1000),
            ClockTrustState::UntrustedBeforeMinEpoch { .. }
        ));

        let t0 = 1_797_100_000;
        g.record_trusted_checkpoint(t0, 10).unwrap();
        assert_eq!(g.checkpoint_writes(), 1);
        // Within 60s interval -> no extra disk write
        g.record_trusted_checkpoint(t0 + 20, 30).unwrap();
        assert_eq!(g.checkpoint_writes(), 1);

        // Simulate abrupt power loss before next 60s flush, with Anki revlog durably at t0 + 500
        let mut g2 = ClockGuard::load_or_init(&cp, 0).unwrap();
        g2.sync_durable_revlog_anchor(t0 + 500);
        // Clock jumping backward to t0 + 100 (behind revlog anchor by 400s > 300s skew) must be blocked!
        assert!(matches!(
            g2.evaluate(t0 + 100),
            ClockTrustState::UntrustedBackwardJump { .. }
        ));
        // Implausible +2 year forward jump must be blocked
        assert!(matches!(
            g2.evaluate(t0 + 2 * 365 * 86_400),
            ClockTrustState::UntrustedForwardJump { .. }
        ));

        // Corrupt checkpoint file must be detected
        fs::write(&cp, b"CORRUPT_DATA").unwrap();
        let mut g3 = ClockGuard::load_or_init(&cp, 0).unwrap();
        assert_eq!(g3.evaluate(t0 + 600), ClockTrustState::UntrustedCorruptCheckpoint);
        g3.apply_manual_or_ntp_recovery(t0 + 600, 5).unwrap();
        assert!(matches!(g3.evaluate(t0 + 605), ClockTrustState::Trusted { .. }));

        let _ = fs::remove_dir_all(&dir);
    }
}
