//! Versioned OTA update manifest & atomic rollback state machine (R22).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateChannel {
    Stable,
    Experimental,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub channel: UpdateChannel,
    pub target_model: String,
    pub artifact_sha256: String,
    pub signature_hex: String,
    pub min_compatible_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    ActiveConfirmed,
    PendingFirstBoot,
    RollbackRequired,
}

impl UpdateManifest {
    pub fn is_compatible(&self, device_model: &str, allow_experimental: bool) -> bool {
        if self.target_model != device_model {
            return false;
        }
        if self.channel == UpdateChannel::Experimental && !allow_experimental {
            return false;
        }
        !self.artifact_sha256.is_empty() && !self.signature_hex.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_experimental_without_opt_in_and_wrong_model() {
        let m = UpdateManifest {
            version: "0.2.0-rc1".into(),
            channel: UpdateChannel::Experimental,
            target_model: "udt-r36-ultra-x".into(),
            artifact_sha256: "abc".into(),
            signature_hex: "def".into(),
            min_compatible_version: "0.1.0".into(),
        };
        assert!(!m.is_compatible("udt-r36-ultra-x", false));
        assert!(m.is_compatible("udt-r36-ultra-x", true));
        assert!(!m.is_compatible("r36s-clone", true));
    }
}
