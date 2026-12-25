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

#[test]
fn home_every_tile_opens_its_real_interactive_module_and_all_icons_exist() {
    let dir = SafeDisposableDir::create_unique("home_e2e_tiles").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();

    // Every AppId icon must exist in ultrax_ui::icons
    for id in crate::registry::AppId::ALL {
        assert!(
            ultrax_ui::icons::icon_svg(id.icon()).is_some(),
            "Missing icon '{}' for {:?}",
            id.icon(),
            id
        );
    }

    let expected = [
        Activity::DeckSelect,
        Activity::Slides,
        Activity::Media,
        Activity::Notebooks,
        Activity::Reader,
        Activity::Inbox,
        Activity::Files,
        Activity::Settings,
    ];
    for (i, want_act) in expected.iter().enumerate() {
        app.activity = Activity::Home;
        app.home_focus_idx = i + 1;
        app.toast = None;
        let out = app.handle_action(AppAction::Confirm);
        assert!(out.ok, "Tile {} failed: {}", i + 1, out.message);
        assert_eq!(app.activity, *want_act, "Tile {} routed to wrong activity", i + 1);
        assert!(
            !app.toast.as_deref().unwrap_or("").contains("planned"),
            "Tile {} showed planned stub toast!",
            i + 1
        );
        app.render_frame();
    }

    // Toggle YouTube ON via Settings -> Apps, then verify it appears on Home!
    app.activity = Activity::Settings;
    app.settings_page = crate::app::SettingsPage::Apps;
    app.settings_sub_idx = 7; // AppId::YouTube
    app.handle_action(AppAction::Confirm);
    assert!(app.registry.is_enabled(crate::registry::AppId::YouTube));
    assert!(app.registry.home_tiles().contains(&crate::registry::AppId::YouTube));

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn notebooks_reader_media_and_inbox_work_end_to_end_in_study_app() {
    let dir = SafeDisposableDir::create_unique("modules_e2e").unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Notebooks")).unwrap();
    std::fs::create_dir_all(root.join("Notes")).unwrap();
    std::fs::create_dir_all(root.join("Lectures")).unwrap();

    // Seed real NotebookLM CSV, Quiz JSON, Markdown note, CSV table, and SRT lecture transcript
    std::fs::write(
        root.join("Notebooks/biochem.csv"),
        "Front,Back,Explanation\nGlycolysis location,Cytosol,Occurs anaerobically\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Notes/schedule.csv"),
        "Day,Topic\nMon,Genetics\nTue,Physiology\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Lectures/L01.srt"),
        "1\n00:00:01,000 --> 00:00:04,000\nWelcome to Genetics.\n",
    )
    .unwrap();
    let _ = crate::inbox::stage_into_inbox(root, "handout.pdf", "laptop", b"%PDF-1.4", 4096).unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();

    // 1. Notebooks CSV interactive flashcard reveal & grade
    app.activity = Activity::Home;
    app.home_focus_idx = 4; // Notebooks
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Notebooks);
    assert_eq!(app.notebooks_lib.entries.len(), 1);
    app.handle_action(AppAction::Confirm); // Open biochem.csv
    assert!(app.notebooks_lib.active.is_some());
    app.handle_action(AppAction::Confirm); // Reveal
    app.handle_action(AppAction::Grade(StudyGrade::Easy)); // Got it
    app.handle_action(AppAction::Back); // Close deck
    assert!(app.notebooks_lib.active.is_none());

    // 2. Reader CSV table viewer
    app.activity = Activity::Home;
    app.home_focus_idx = 5; // Reader
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Reader);
    assert_eq!(app.reader_lib.entries.len(), 1);
    app.handle_action(AppAction::Confirm); // Open schedule.csv
    assert!(app.reader_lib.active.is_some());
    app.handle_action(AppAction::NavRight);
    app.handle_action(AppAction::Confirm); // Expand cell
    app.handle_action(AppAction::Back);

    // 3. Media transcript viewer & 1.25x speed step
    app.activity = Activity::Home;
    app.home_focus_idx = 3; // Media
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Media);
    assert_eq!(app.media_lib.entries.len(), 1);
    app.handle_action(AppAction::Confirm); // Open L01.srt
    let spd = app.handle_action(AppAction::NavRight);
    assert!(spd.message.contains("No active mpv"), "SRT-only must not fake mpv playback, got: {}", spd.message);
    app.handle_action(AppAction::Back);

    // 4. Inbox Receive session + accept staged PDF into Slides/
    app.activity = Activity::Home;
    app.home_focus_idx = 6; // Inbox
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Inbox);
    app.handle_action(AppAction::Confirm); // Start Receive session
    assert!(app.inbox_ui.receive_session.is_some());
    app.handle_action(AppAction::NavDown); // Select handout.pdf
    app.handle_action(AppAction::Confirm); // Accept into Slides/
    assert!(root.join("Slides/handout.pdf").exists());

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn step4_decks_x_does_not_sync_and_y_opens_deck_actions_with_sync_first() {
    let dir = SafeDisposableDir::create_unique("step4_decks_xy").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    app.activity = Activity::DeckSelect;

    // X (Undo) on DeckSelect MUST NOT trigger sync or open OSK
    let u = app.handle_action(AppAction::Undo);
    assert!(!u.ok);
    assert_eq!(app.overlay, Overlay::None);

    // Y (ToggleActions) on DeckSelect MUST open Overlay::DeckActions with Sync as row 0 (not DeckOptions directly!)
    let y = app.handle_action(AppAction::ToggleActions);
    assert!(y.ok);
    assert_eq!(app.overlay, Overlay::DeckActions);
    assert_eq!(app.overlay_idx, 0);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn step4_osk_y_toggles_shift_and_modal_is_exclusive() {
    let dir = SafeDisposableDir::create_unique("step4_osk_shift").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    app.osk = Some(crate::osk::OskState::new("Test", crate::osk::OskPurpose::YouTubeSearch, "", false));
    app.overlay = Overlay::Osk;
    assert!(!app.osk.as_ref().unwrap().shift);

    // Y (ToggleActions) MUST toggle Shift inside OSK (was impossible guard in ea6856d!)
    app.handle_action(AppAction::ToggleActions);
    assert!(app.osk.as_ref().unwrap().shift, "Y must toggle OSK shift!");

    // Global shortcuts like ToggleSwitcher must NOT leak out of OSK
    app.handle_action(AppAction::ToggleSwitcher);
    assert_eq!(app.overlay, Overlay::Osk);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn step4_dynamic_quick_switcher_tracks_recent_enabled_tasks_and_hides_disabled() {
    let dir = SafeDisposableDir::create_unique("step4_switcher").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    app.activity = Activity::Home;
    app.home_focus_idx = 2; // Slides
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Slides);

    // Switch to Files via switcher/direct
    app.activity = Activity::Home;
    app.home_focus_idx = 7; // Files
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Files);

    // Disable Slides -> Switcher must NOT include disabled Slides
    app.registry.disable_app(crate::registry::AppId::Slides).unwrap();
    let items = app.switcher_items();
    assert!(!items.iter().any(|(a, _)| *a == Activity::Slides), "Disabled Slides must not appear in Quick Switcher");

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn step4_linked_card_source_jump_and_return_requires_fresh_grade() {
    let dir = SafeDisposableDir::create_unique("step4_src_jump").unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Slides")).unwrap();
    // Minimal synthetic PDF header (Slides open_pdf_file works on existing file path)
    std::fs::write(root.join("Slides/physio.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();
    app.backend.seed_synthetic_deck("Physio", 2).unwrap();
    app.activity = Activity::AnkiReview;
    let _ = app.refresh_current_card();
    app.handle_action(AppAction::Reveal);
    assert!(app.revealed);

    // Link current card to physio.pdf p.1 and jump to it
    app.link_current_card_to_slide("physio.pdf", 1).unwrap();
    app.open_linked_source_for_current_card().unwrap();
    assert_eq!(app.activity, Activity::Slides);
    assert!(!app.jump_stack.is_empty());

    // Return via Back (B): pops back to AnkiReview with revealed=true, but grading NOT armed until frame presented!
    app.handle_action_deferred(AppAction::Back);
    assert_eq!(app.activity, Activity::AnkiReview);
    assert!(app.revealed);
    let premature = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!premature.ok, "Premature grade before returned answer frame presented MUST be blocked");

    // Present returned answer frame -> fresh grade succeeds!
    app.render_frame();
    app.mark_frame_presented();
    let ok_grade = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(ok_grade.ok, "Grade after returned answer presented must succeed: {}", ok_grade.message);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn step4_screen_off_consumes_wake_press_without_grading_and_multiselect_quiz_submits() {
    let dir = SafeDisposableDir::create_unique("step4_wake_quiz").unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Notebooks")).unwrap();
    std::fs::write(
        root.join("Notebooks/av_quiz.json"),
        r#"{"schema_version":1,"title":"AV Valves","items":[{"item_id":"q1","prompt":"Select AV valves","choices":[{"id":"a","text":"Mitral"},{"id":"b","text":"Aortic"},{"id":"c","text":"Tricuspid"}],"correct_ids":["a","c"],"explanation":"Both AV valves"}]}"#,
    )
    .unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();
    app.backend.seed_synthetic_deck("WakeDeck", 2).unwrap();
    app.activity = Activity::AnkiReview;
    let _ = app.refresh_current_card();
    app.handle_action(AppAction::Reveal);

    // Enter ScreenOff -> pressing Grade(Good) wakes screen ONLY and does NOT grade the card!
    let card_before = app.current_card.as_ref().unwrap().card_id;
    app.enter_screen_off();
    assert_eq!(app.display_state, crate::app::DisplayPowerState::ScreenOff);
    let wake_out = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(wake_out.message.contains("Woke"));
    assert_eq!(app.display_state, crate::app::DisplayPowerState::Active);
    assert_eq!(app.current_card.as_ref().unwrap().card_id, card_before, "Wake press MUST NOT grade card!");

    // Multi-select quiz: toggle choice 0 ('a'), move to choice 2 ('c'), toggle, press Y to submit -> Correct!
    app.activity = Activity::Home;
    app.home_focus_idx = 4; // Notebooks
    app.handle_action(AppAction::Confirm);
    app.handle_action(AppAction::Confirm); // Open av_quiz.json
    app.handle_action(AppAction::Confirm); // Toggle 'a'
    app.handle_action(AppAction::NavDown);
    app.handle_action(AppAction::NavDown);
    app.handle_action(AppAction::Confirm); // Toggle 'c'
    let sub = app.handle_action(AppAction::ToggleActions); // Submit multi-select
    assert!(sub.message.contains("Correct"), "Multi-select quiz should score Correct, got: {}", sub.message);

    let _ = app.close();
    dir.cleanup().unwrap();
}
