//! Cryptographically signed (Ed25519) OTA update manifest verification & atomic rollback state machine (R22, ADR-0006).

use std::collections::HashMap;

use ring::digest::{Context, SHA256};
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

pub const MIN_FREE_SPACE_MARGIN_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB safety margin

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArtifactClass {
    Application,
    OsRootfs,
    KernelFirmware,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateChannel {
    Stable,
    Experimental,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    pub channel: UpdateChannel,
    pub artifact_class: ArtifactClass,
    pub target_model: String,
    pub min_app_version: String,
    pub max_schema_version: u8,
    pub anti_rollback_epoch: u64,
    pub artifact_size_bytes: u64,
    pub artifact_sha256: String,
    pub signing_key_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedManifest {
    pub manifest: ReleaseManifest,
    pub signature_hex: String,
}

pub struct TrustedKeyring {
    keys: HashMap<String, Vec<u8>>,
}

impl TrustedKeyring {
    pub fn new() -> Self {
        Self { keys: HashMap::new() }
    }

    pub fn add_ed25519_pubkey(&mut self, key_id: impl Into<String>, pubkey_bytes: Vec<u8>) {
        self.keys.insert(key_id.into(), pubkey_bytes);
    }

    pub fn revoke_key(&mut self, key_id: &str) {
        self.keys.remove(key_id);
    }

    pub fn verify(&self, signed: &SignedManifest) -> Result<(), String> {
        let pubkey = self
            .keys
            .get(&signed.manifest.signing_key_id)
            .ok_or_else(|| format!("untrusted or revoked signing key: {}", signed.manifest.signing_key_id))?;
        let sig_bytes = hex::decode(&signed.signature_hex)
            .map_err(|e| format!("invalid signature hex: {e}"))?;
        let canonical = serde_json::to_vec(&signed.manifest)
            .map_err(|e| format!("manifest serialization failed: {e}"))?;
        UnparsedPublicKey::new(&ED25519, pubkey)
            .verify(&canonical, &sig_bytes)
            .map_err(|_| "Ed25519 signature verification failed".to_string())
    }
}

impl Default for TrustedKeyring {
    fn default() -> Self {
        Self::new()
    }
}

pub fn sign_manifest(manifest: ReleaseManifest, key_pair: &Ed25519KeyPair) -> Result<SignedManifest, String> {
    let canonical = serde_json::to_vec(&manifest)
        .map_err(|e| format!("manifest serialization failed: {e}"))?;
    let sig = key_pair.sign(&canonical);
    Ok(SignedManifest {
        manifest,
        signature_hex: hex::encode(sig.as_ref()),
    })
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut ctx = Context::new(&SHA256);
    ctx.update(data);
    hex::encode(ctx.finish().as_ref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    ActiveConfirmed,
    PendingFirstBoot,
    RolledBack,
}

pub struct OtaStateMachine {
    pub active_version: String,
    pub previous_known_good_version: Option<String>,
    pub current_epoch: u64,
    pub device_model: String,
    pub current_schema_version: u8,
    pub state: SlotState,
}

impl OtaStateMachine {
    #[allow(clippy::too_many_arguments)]
    pub fn stage_verified_update(
        &mut self,
        signed: &SignedManifest,
        payload: &[u8],
        keyring: &TrustedKeyring,
        allow_experimental: bool,
        user_authorized_rollback: bool,
        available_disk_bytes: u64,
    ) -> Result<(), String> {
        keyring.verify(signed)?;
        let m = &signed.manifest;
        if m.target_model != self.device_model {
            return Err(format!("model mismatch: expected {}, got {}", self.device_model, m.target_model));
        }
        if m.channel == UpdateChannel::Experimental && !allow_experimental {
            return Err("experimental channel requires explicit opt-in".into());
        }
        if m.max_schema_version < self.current_schema_version {
            return Err("update does not support current Anki DB schema version".into());
        }
        if m.anti_rollback_epoch < self.current_epoch && !user_authorized_rollback {
            return Err("blocked unauthorized downgrade (anti-rollback epoch)".into());
        }
        if (payload.len() as u64) != m.artifact_size_bytes {
            return Err("payload size mismatch (interrupted download)".into());
        }
        let needed = m.artifact_size_bytes.saturating_mul(2).saturating_add(MIN_FREE_SPACE_MARGIN_BYTES);
        if available_disk_bytes < needed {
            return Err(format!("insufficient free space: need {needed} bytes, have {available_disk_bytes}"));
        }
        let actual_hash = sha256_hex(payload);
        if actual_hash != m.artifact_sha256 {
            return Err("payload SHA-256 mismatch (corrupted or tampered)".into());
        }

        // Atomic transition to PendingFirstBoot; /data/study is strictly independent of slots
        self.previous_known_good_version = Some(self.active_version.clone());
        self.active_version = m.version.clone();
        self.current_epoch = m.anti_rollback_epoch;
        self.state = SlotState::PendingFirstBoot;
        Ok(())
    }

    pub fn confirm_boot_success(&mut self) {
        if self.state == SlotState::PendingFirstBoot {
            self.state = SlotState::ActiveConfirmed;
        }
    }

    pub fn trigger_automatic_rollback(&mut self) -> Result<(), String> {
        if self.state != SlotState::PendingFirstBoot {
            return Err("rollback only applies to unconfirmed PendingFirstBoot".into());
        }
        let prev = self
            .previous_known_good_version
            .take()
            .ok_or_else(|| "no previous known-good version available".to_string())?;
        self.active_version = prev;
        self.state = SlotState::RolledBack;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::KeyPair;

    #[test]
    fn ed25519_ota_verify_tamper_downgrade_space_and_auto_rollback() {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();

        let mut keyring = TrustedKeyring::new();
        keyring.add_ed25519_pubkey("key-2026-v1", kp.public_key().as_ref().to_vec());

        let payload = b"REAL_SIGNED_APP_BINARY_PAYLOAD";
        let manifest = ReleaseManifest {
            version: "0.2.0".into(),
            channel: UpdateChannel::Stable,
            artifact_class: ArtifactClass::Application,
            target_model: "udt-r36-ultra-x".into(),
            min_app_version: "0.1.0".into(),
            max_schema_version: 18,
            anti_rollback_epoch: 2,
            artifact_size_bytes: payload.len() as u64,
            artifact_sha256: sha256_hex(payload),
            signing_key_id: "key-2026-v1".into(),
        };
        let signed = sign_manifest(manifest.clone(), &kp).unwrap();

        let mut ota = OtaStateMachine {
            active_version: "0.1.0".into(),
            previous_known_good_version: None,
            current_epoch: 1,
            device_model: "udt-r36-ultra-x".into(),
            current_schema_version: 18,
            state: SlotState::ActiveConfirmed,
        };

        // Tampered payload must fail
        assert!(ota.stage_verified_update(&signed, b"TAMPERED_PAYLOAD_DATA_XXXXXXXX", &keyring, false, false, 1_000_000_000).is_err());
        // Insufficient free space must fail
        assert!(ota.stage_verified_update(&signed, payload, &keyring, false, false, 1024).is_err());

        // Valid update succeeds -> PendingFirstBoot -> failed boot triggers automatic rollback
        ota.stage_verified_update(&signed, payload, &keyring, false, false, 1_000_000_000).unwrap();
        assert_eq!(ota.state, SlotState::PendingFirstBoot);
        assert_eq!(ota.active_version, "0.2.0");
        ota.trigger_automatic_rollback().unwrap();
        assert_eq!(ota.state, SlotState::RolledBack);
        assert_eq!(ota.active_version, "0.1.0");

        // Unauthorized downgrade (epoch 1 < current_epoch 2) blocked unless user_authorized_rollback=true
        let mut old_m = manifest;
        old_m.version = "0.1.5".into();
        old_m.anti_rollback_epoch = 1;
        let signed_old = sign_manifest(old_m, &kp).unwrap();
        assert!(ota.stage_verified_update(&signed_old, payload, &keyring, false, false, 1_000_000_000).is_err());
        ota.stage_verified_update(&signed_old, payload, &keyring, false, true, 1_000_000_000).unwrap();
        ota.confirm_boot_success();
        assert_eq!(ota.state, SlotState::ActiveConfirmed);
    }
}


/// Filesystem-backed transactional OTA installer managing `slots/slot_a`, `slots/slot_b`,
/// `staging/`, atomic `current` symlink, and strictly isolated `data/study/` (R22).
pub struct FsOtaInstaller {
    pub root: std::path::PathBuf,
    pub machine: OtaStateMachine,
}

impl FsOtaInstaller {
    pub fn init(root: &std::path::Path, initial_version: &str, device_model: &str) -> Result<Self, String> {
        std::fs::create_dir_all(root.join("slots/slot_a")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root.join("slots/slot_b")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root.join("staging")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root.join("data/study")).map_err(|e| e.to_string())?;
        ultrax_storage::write_atomic_durable(&root.join("slots/slot_a/version.txt"), initial_version.as_bytes())
            .map_err(|e| e.to_string())?;
        Self::atomic_symlink(&root.join("slots/slot_a"), &root.join("current"))?;
        Ok(Self {
            root: root.to_path_buf(),
            machine: OtaStateMachine {
                active_version: initial_version.into(),
                previous_known_good_version: None,
                current_epoch: 1,
                device_model: device_model.into(),
                current_schema_version: 18,
                state: SlotState::ActiveConfirmed,
            },
        })
    }

    fn atomic_symlink(target: &std::path::Path, link: &std::path::Path) -> Result<(), String> {
        let tmp = link.with_extension("tmp_link");
        let _ = std::fs::remove_file(&tmp);
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &tmp).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, link).map_err(|e| e.to_string())?;
        if let Some(parent) = link.parent() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    }

    pub fn install_and_activate(
        &mut self,
        signed: &SignedManifest,
        payload: &[u8],
        keyring: &TrustedKeyring,
        allow_experimental: bool,
        user_authorized_rollback: bool,
        available_disk_bytes: u64,
    ) -> Result<(), String> {
        let lock_path = self.root.join("ota.lock");
        let _lock = std::fs::OpenOptions::new().create_new(true).write(true).open(&lock_path).map_err(|_| "concurrent OTA update in progress (ota.lock exists)".to_string())?;
        let staged_file = self.root.join("staging/payload.bin");
        ultrax_storage::write_atomic_durable(&staged_file, payload).map_err(|e| e.to_string())?;
        let verify_res = self.machine.stage_verified_update(
            signed,
            payload,
            keyring,
            allow_experimental,
            user_authorized_rollback,
            available_disk_bytes,
        );
        if let Err(e) = verify_res {
            let _ = std::fs::remove_file(&staged_file);
            let _ = std::fs::remove_file(&lock_path);
            return Err(e);
        }
        let target_slot = self.root.join("slots/slot_b");
        ultrax_storage::write_atomic_durable(&target_slot.join("payload.bin"), payload)
            .map_err(|e| e.to_string())?;
        ultrax_storage::write_atomic_durable(&target_slot.join("version.txt"), signed.manifest.version.as_bytes())
            .map_err(|e| e.to_string())?;
        Self::atomic_symlink(&target_slot, &self.root.join("current"))?;
        let _ = std::fs::remove_file(&staged_file);
        let _ = std::fs::remove_file(&lock_path);
        Ok(())
    }

    pub fn rollback_failed_boot(&mut self) -> Result<(), String> {
        self.machine.trigger_automatic_rollback()?;
        Self::atomic_symlink(&self.root.join("slots/slot_a"), &self.root.join("current"))?;
        Ok(())
    }
}

#[cfg(test)]
mod fs_ota_tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::KeyPair;

    #[test]
    fn fs_ota_rollback_preserves_independent_study_data() {
        let root = std::env::temp_dir().join(format!("ultrax_fs_ota_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut inst = FsOtaInstaller::init(&root, "0.1.0", "udt-r36-ultra-x").unwrap();

        // Simulate user study data in /data/study (strictly separate from slots)
        let study_db = root.join("data/study/collection.anki2");
        ultrax_storage::write_atomic_durable(&study_db, b"DURABLE_ANKI_REVIEWS_V18").unwrap();

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let mut kr = TrustedKeyring::new();
        kr.add_ed25519_pubkey("k1", kp.public_key().as_ref().to_vec());

        let payload = b"NEW_APP_SLOT_B_BINARY";
        let signed = sign_manifest(ReleaseManifest {
            version: "0.2.0".into(),
            channel: UpdateChannel::Stable,
            artifact_class: ArtifactClass::Application,
            target_model: "udt-r36-ultra-x".into(),
            min_app_version: "0.1.0".into(),
            max_schema_version: 18,
            anti_rollback_epoch: 2,
            artifact_size_bytes: payload.len() as u64,
            artifact_sha256: sha256_hex(payload),
            signing_key_id: "k1".into(),
        }, &kp).unwrap();

        // Interrupted download (truncated payload) rejected & active slot untouched
        assert!(inst.install_and_activate(&signed, b"TRUNCATED", &kr, false, false, 1_000_000_000).is_err());
        assert_eq!(std::fs::read_to_string(root.join("current/version.txt")).unwrap(), "0.1.0");

        // Valid install activates slot_b -> simulated boot failure rolls back to slot_a
        inst.install_and_activate(&signed, payload, &kr, false, false, 1_000_000_000).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("current/version.txt")).unwrap(), "0.2.0");
        inst.rollback_failed_boot().unwrap();
        assert_eq!(std::fs::read_to_string(root.join("current/version.txt")).unwrap(), "0.1.0");

        // Study data is 100% preserved across rollback!
        assert_eq!(std::fs::read(&study_db).unwrap(), b"DURABLE_ANKI_REVIEWS_V18");
        let _ = std::fs::remove_dir_all(&root);
    }
}
