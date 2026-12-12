//! Offline wall-clock integrity & anti-drift guard (R26).
//! Prevents FSRS/scheduling corruption when an RTC-less device cold-boots offline.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Minimum sane epoch (2025-01-01T00:00:00Z). Any wall clock earlier than this is invalid.
pub const MIN_VALID_UNIX_SECS: i64 = 1_735_689_600;
/// Maximum allowed backward clock skew (seconds) for minor NTP adjustments before blocking.
pub const MAX_ALLOWED_BACKWARD_SKEW_SECS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockTrustState {
    Trusted {
        wall_unix_secs: i64,
    },
    UntrustedBeforeMinEpoch {
        observed_unix_secs: i64,
    },
    UntrustedBackwardJump {
        observed_unix_secs: i64,
        last_known_unix_secs: i64,
    },
}

pub struct ClockGuard {
    checkpoint_path: PathBuf,
    last_known_wall_secs: i64,
    last_monotonic_secs: u64,
}

impl ClockGuard {
    pub fn load_or_init(checkpoint_path: &Path, initial_monotonic_secs: u64) -> io::Result<Self> {
        let last_known_wall_secs = if checkpoint_path.exists() {
            let raw = fs::read_to_string(checkpoint_path)?;
            raw.trim().parse::<i64>().unwrap_or(0)
        } else {
            0
        };
        Ok(Self {
            checkpoint_path: checkpoint_path.to_path_buf(),
            last_known_wall_secs,
            last_monotonic_secs: initial_monotonic_secs,
        })
    }

    /// Evaluates whether `observed_wall_secs` is trustworthy enough to record a review.
    pub fn evaluate(&self, observed_wall_secs: i64) -> ClockTrustState {
        if observed_wall_secs < MIN_VALID_UNIX_SECS {
            return ClockTrustState::UntrustedBeforeMinEpoch {
                observed_unix_secs: observed_wall_secs,
            };
        }
        if self.last_known_wall_secs > 0
            && observed_wall_secs + MAX_ALLOWED_BACKWARD_SKEW_SECS < self.last_known_wall_secs
        {
            return ClockTrustState::UntrustedBackwardJump {
                observed_unix_secs: observed_wall_secs,
                last_known_unix_secs: self.last_known_wall_secs,
            };
        }
        ClockTrustState::Trusted {
            wall_unix_secs: observed_wall_secs,
        }
    }

    /// Persists a verified wall-clock checkpoint atomically after a trusted review or NTP sync.
    pub fn record_trusted_checkpoint(
        &mut self,
        wall_secs: i64,
        monotonic_secs: u64,
    ) -> io::Result<()> {
        if let ClockTrustState::Trusted { .. } = self.evaluate(wall_secs) {
            self.last_known_wall_secs = wall_secs.max(self.last_known_wall_secs);
            self.last_monotonic_secs = monotonic_secs;
            ultrax_storage::write_atomic_durable(
                &self.checkpoint_path,
                self.last_known_wall_secs.to_string().as_bytes(),
            )?;
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refusing to persist untrusted wall-clock timestamp",
            ))
        }
    }

    /// Explicit manual or NTP recovery when the user sets trustworthy time.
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
        self.last_known_wall_secs = verified_wall_secs;
        self.last_monotonic_secs = monotonic_secs;
        ultrax_storage::write_atomic_durable(
            &self.checkpoint_path,
            self.last_known_wall_secs.to_string().as_bytes(),
        )
    }

    pub fn monotonic_elapsed_since_checkpoint(&self, current_monotonic_secs: u64) -> u64 {
        current_monotonic_secs.saturating_sub(self.last_monotonic_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_epoch_reset_and_backward_jump_and_recovers() {
        let dir = std::env::temp_dir().join(format!("ultrax_clock_test_{}", std::process::id()));
        let cp = dir.join("clock.ckpt");
        let mut g = ClockGuard::load_or_init(&cp, 10).unwrap();

        // 1970 epoch reset must be rejected
        assert!(matches!(
            g.evaluate(1000),
            ClockTrustState::UntrustedBeforeMinEpoch { .. }
        ));

        // Valid 2026 timestamp succeeds and persists
        let t0 = 1_797_100_000;
        g.record_trusted_checkpoint(t0, 20).unwrap();
        assert_eq!(g.monotonic_elapsed_since_checkpoint(55), 35);

        // Reloading simulates cold boot; backward jump of 1 day must be blocked
        let mut g2 = ClockGuard::load_or_init(&cp, 0).unwrap();
        assert!(matches!(
            g2.evaluate(t0 - 86_400),
            ClockTrustState::UntrustedBackwardJump { .. }
        ));

        // Manual/NTP recovery restores trust
        g2.apply_manual_or_ntp_recovery(t0 + 3600, 15).unwrap();
        assert!(matches!(
            g2.evaluate(t0 + 3605),
            ClockTrustState::Trusted { .. }
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
