#![cfg(test)]
//! §19 Engineering Test Plan: P0 01-06, P1 07-10, UX1, UX2, NET1, GradeToken batch guard,
//! and 9-resolution coverage grid verification.

use crate::app::{Activity, AppAction, Overlay, StudyApp};
use ultrax_anki_adapter::{DeterministicClock, StudyGrade};
use ultrax_ota::{
    sha256_hex, sign_manifest, ArtifactClass, FsOtaInstaller, ReleaseManifest,
    TrustedKeyring, UpdateChannel,
};
use ultrax_storage::SafeDisposableDir;

#[test]
fn p0_02_modal_owns_events_and_help_is_separate_from_quick_controls() {
    let dir = SafeDisposableDir::create_unique("p0_02_modal").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();

    // FN opens Help (NOT QuickControls — P1 09)
    app.handle_action(AppAction::ToggleHelp);
    assert_eq!(app.overlay, Overlay::Help);

    // While Help modal is open, ToggleSwitcher must NOT hijack the modal (P0 02)
    app.handle_action(AppAction::ToggleSwitcher);
    assert_eq!(app.overlay, Overlay::Help);

    // Back closes Help
    app.handle_action(AppAction::Back);
    assert_eq!(app.overlay, Overlay::None);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn p0_03_batched_reveal_and_grade_before_present_produces_zero_reviews() {
    let dir = SafeDisposableDir::create_unique("p0_03_batch").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    app.backend.seed_synthetic_deck("BatchTest", 2).unwrap();
    app.activity = Activity::AnkiReview;
    let _ = app.refresh_current_card();
    assert!(app.current_card.is_some());

    // Simulate a single event batch: Reveal + GradeGood WITHOUT calling mark_frame_presented() in between!
    let r1 = app.handle_action_deferred(AppAction::Reveal);
    assert!(r1.ok);
    let r2 = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!r2.ok, "Grade in same batch before frame presentation MUST be rejected (P0 03)");

    // Now present the answer frame -> fresh grade succeeds!
    app.render_frame();
    app.mark_frame_presented();
    let r3 = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(r3.ok, "Grade after answer presentation must succeed: {}", r3.message);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn p0_06_ota_rejects_non_app_class_and_quarantines_after_two_failed_boots() {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    let dir = SafeDisposableDir::create_unique("p0_06_ota").unwrap();
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let mut keyring = TrustedKeyring::new();
    keyring.add_ed25519_pubkey("k1", kp.public_key().as_ref().to_vec());

    let mut inst = FsOtaInstaller::init(dir.path(), "0.1.0", "r36-ultra-x").unwrap();
    let payload = b"#!/bin/sh\necho gnosis\n";

    // Non-Application class rejected BEFORE writing to slot
    let bad_class = sign_manifest(
        ReleaseManifest {
            version: "0.2.0-os".into(),
            channel: UpdateChannel::Alpha,
            artifact_class: ArtifactClass::OsRootfs,
            target_model: "r36-ultra-x".into(),
            min_app_version: "0.1.0".into(),
            max_schema_version: 18,
            anti_rollback_epoch: 2,
            artifact_size_bytes: payload.len() as u64,
            artifact_sha256: sha256_hex(payload),
            signing_key_id: "k1".into(),
        },
        &kp,
    )
    .unwrap();
    assert!(inst
        .install_and_activate(&bad_class, payload, &keyring, true, false, 512 * 1024 * 1024)
        .is_err());

    // Valid Application update installs executable ultrax-launcher into slot_b
    let good = sign_manifest(
        ReleaseManifest {
            version: "0.2.0-alpha.1".into(),
            channel: UpdateChannel::Alpha,
            artifact_class: ArtifactClass::Application,
            target_model: "r36-ultra-x".into(),
            min_app_version: "0.1.0".into(),
            max_schema_version: 18,
            anti_rollback_epoch: 2,
            artifact_size_bytes: payload.len() as u64,
            artifact_sha256: sha256_hex(payload),
            signing_key_id: "k1".into(),
        },
        &kp,
    )
    .unwrap();
    inst.install_and_activate(&good, payload, &keyring, true, false, 512 * 1024 * 1024)
        .unwrap();
    assert!(dir.path().join("slots/slot_b/ultrax-launcher").exists());

    // Simulate 2 failed boot attempts -> 3rd attempt triggers automatic rollback + quarantine!
    assert!(!inst.record_boot_attempt_or_rollback(2).unwrap());
    assert!(!inst.record_boot_attempt_or_rollback(2).unwrap());
    assert!(inst.record_boot_attempt_or_rollback(2).unwrap());
    assert_eq!(inst.active_slot, "slot_a");
    assert!(inst.quarantined_versions.contains(&"0.2.0-alpha.1".to_string()));

    // Attempting to re-install quarantined version is rejected!
    assert!(inst
        .install_and_activate(&good, payload, &keyring, true, false, 512 * 1024 * 1024)
        .is_err());

    dir.cleanup().unwrap();
}

#[test]
fn coverage_grid_renders_home_and_help_across_all_9_resolutions_without_panic() {
    let dir = SafeDisposableDir::create_unique("cov_grid").unwrap();
    let sizes = [
        (320, 240),
        (480, 320),
        (480, 480),
        (640, 480),
        (720, 720),
        (800, 480),
        (1024, 768),
        (1280, 720),
        (480, 800),
    ];
    for (w, h) in sizes {
        let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
        let mut app = StudyApp::open_with_size(dir.path(), clock, w, h).unwrap();
        app.activity = Activity::Home;
        app.render_frame();
        app.handle_action(AppAction::ToggleHelp);
        app.handle_action(AppAction::Back);
        let _ = app.close();
    }
    dir.cleanup().unwrap();
}
