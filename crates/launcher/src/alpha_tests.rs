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

#[test]
fn safety_pass_shared_menu_models_and_focus_bounds_align_end_to_end() {
    use crate::app::{
        CardActionKind, DeckActionKind, QuickControlKind, SettingsPage, StudySettingKind,
    };

    let dir = SafeDisposableDir::create_unique("safety_menus_align").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    let did = app.backend.seed_synthetic_deck("MenuAlignDeck", 2).unwrap();
    app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
    app.deck_rows = app.backend.deck_tree_rows_at(1_770_000_000).unwrap();

    // 1. SELECT Quick Controls: all 7 items match labels, indices, Left/Right, and Confirm
    app.handle_action(AppAction::ToggleQuickControls);
    assert_eq!(app.overlay, Overlay::QuickControls);
    let qc = app.quick_controls_items();
    assert_eq!(qc.len(), 7);
    assert_eq!(qc[2].kind, QuickControlKind::AudioOutput);
    assert_eq!(qc[3].kind, QuickControlKind::Theme);
    assert_eq!(qc[4].kind, QuickControlKind::Network);
    assert_eq!(qc[5].kind, QuickControlKind::Home);
    assert_eq!(qc[6].kind, QuickControlKind::Power);
    // Navigate to index 2 (AudioOutput) -> Confirm toggles AudioOutput (NOT Theme!)
    let prev_theme = app.theme_mode;
    let prev_audio = app.audio_output;
    app.handle_action(AppAction::NavDown);
    app.handle_action(AppAction::NavDown);
    assert_eq!(app.overlay_idx, 2);
    app.handle_action(AppAction::Confirm);
    assert_ne!(app.audio_output, prev_audio, "QuickControls index 2 must toggle AudioOutput");
    assert_eq!(app.theme_mode, prev_theme, "QuickControls index 2 must NOT toggle Theme");
    // Navigate to index 3 (Theme) -> Confirm toggles Theme
    app.handle_action(AppAction::NavDown);
    assert_eq!(app.overlay_idx, 3);
    app.handle_action(AppAction::Confirm);
    assert_ne!(app.theme_mode, prev_theme, "QuickControls index 3 must toggle Theme");
    // Navigate to index 6 (Power) -> bounds clamp at 6 and Confirm opens PowerConfirm (Cancel-first)
    for _ in 0..10 {
        app.handle_action(AppAction::NavDown);
    }
    assert_eq!(app.overlay_idx, 6);
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.overlay, Overlay::PowerConfirm);
    assert_eq!(app.overlay_idx, 0);
    app.handle_action(AppAction::Back);
    assert_eq!(app.overlay, Overlay::None);

    // 2. START Quick Switcher: uses real recents and renders/switches consistently
    app.handle_action(AppAction::SwitchActivity(Activity::Slides));
    app.handle_action(AppAction::SwitchActivity(Activity::Files));
    app.handle_action(AppAction::ToggleSwitcher);
    assert_eq!(app.overlay, Overlay::QuickSwitcher);
    let sw = app.switcher_items();
    assert_eq!(sw[0].0, Activity::Slides, "Most recent prior activity must be first in switcher");
    app.render_frame();
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Slides);
    assert_eq!(app.overlay, Overlay::None);

    // 3. Y Card Actions: all 12 items (including index 11 LinkedSource) exist and are reachable
    app.handle_action(AppAction::SwitchActivity(Activity::AnkiReview));
    let _ = app.refresh_current_card();
    app.handle_action(AppAction::ToggleActions);
    assert_eq!(app.overlay, Overlay::CardActions);
    let ca = app.card_actions_items();
    assert_eq!(ca.len(), 12);
    assert_eq!(ca[0].kind, CardActionKind::Undo);
    assert_eq!(ca[11].kind, CardActionKind::LinkedSource);
    for _ in 0..20 {
        app.handle_action(AppAction::NavDown);
    }
    assert_eq!(app.overlay_idx, 11, "CardActions index 11 (LinkedSource) must be reachable and rendered");
    app.render_frame();
    app.handle_action(AppAction::Back);

    // 4. Decks: Y opens DeckActions with SyncNow at row 0; X stays Undo (not sync)
    app.handle_action(AppAction::SwitchActivity(Activity::DeckSelect));
    let da = app.deck_actions_items();
    assert_eq!(da.len(), 3);
    assert_eq!(da[0].kind, DeckActionKind::SyncNow);
    assert!(!app.handle_action(AppAction::Undo).ok);
    assert_eq!(app.overlay, Overlay::None);
    app.handle_action(AppAction::ToggleActions);
    assert_eq!(app.overlay, Overlay::DeckActions);
    assert_eq!(app.overlay_idx, 0);
    app.handle_action(AppAction::Back);

    // 5. Deck Options: every tab's row_count() matches rows().len(), including Presets row 4 Reset
    app.open_deck_options_for(did, Activity::DeckSelect).unwrap();
    if let Some(ui) = app.deck_options_ui.as_mut() {
        for tab in crate::deck_options::DeckOptionsTab::ALL {
            ui.switch_tab(tab);
            assert_eq!(
                ui.row_count(),
                ui.rows().len(),
                "DeckOptions tab {:?} row_count drifted from rendered rows",
                tab
            );
        }
        ui.switch_tab(crate::deck_options::DeckOptionsTab::Presets);
        assert_eq!(ui.rows().len(), 5);
        assert!(ui.rows()[4].0.to_ascii_lowercase().contains("reset"));
        for _ in 0..10 {
            ui.nav_down();
        }
        assert_eq!(ui.row_idx, 4);
    }
    app.render_frame();
    app.handle_action(AppAction::Back);

    // 6. Settings -> Study: all 8 rows reachable (including Sign out at index 7)
    app.handle_action(AppAction::SwitchActivity(Activity::Settings));
    app.settings_page = SettingsPage::Study;
    app.settings_sub_idx = 0;
    let study_items = app.study_settings_items();
    assert_eq!(study_items.len(), 8);
    assert_eq!(study_items[7].kind, StudySettingKind::SignOutSync);
    assert_eq!(app.settings_sub_row_count(), 8);
    for _ in 0..15 {
        app.handle_action(AppAction::NavDown);
    }
    assert_eq!(app.settings_sub_idx, 7, "Settings -> Study index 7 (Sign out) must be reachable");
    app.render_frame();

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn safety_pass_saved_wifi_requires_inspection_and_named_cancel_first_confirm() {
    use crate::app::{SettingsPage, WifiForgetTarget};

    let dir = SafeDisposableDir::create_unique("safety_saved_wifi").unwrap();
    let leg = dir.path().join("legacy_wifi.conf");
    let priv_conf = dir.path().join("secrets/wifi_networks.conf");
    let sample_conf = "ctrl_interface=/run/wpa_supplicant\nupdate_config=1\ncountry=US\n\n\
        network={\n\tssid=\"Library_5G\"\n\tpsk=1111111111111111111111111111111111111111111111111111111111111111\n}\n\n\
        network={\n\tssid=\"HomeStudy\"\n\tpsk=2222222222222222222222222222222222222222222222222222222222222222\n}\n";
    ultrax_storage::write_atomic_durable_private(&priv_conf, sample_conf.as_bytes()).unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    app.wifi_conf_paths = Some((leg.clone(), priv_conf.clone()));

    // Enter Settings -> Network -> row 2 (Saved Wi-Fi networks): MUST inspect non-destructively!
    app.handle_action(AppAction::SwitchActivity(Activity::Settings));
    app.settings_page = SettingsPage::Network;
    app.settings_sub_idx = 2;
    let open_out = app.handle_action(AppAction::Confirm);
    assert!(open_out.ok);
    assert_eq!(app.settings_page, SettingsPage::SavedWifi);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.saved_wifi_ssids, vec!["Library_5G", "HomeStudy"]);
    assert_eq!(app.load_saved_wifi_ssids(), vec!["Library_5G", "HomeStudy"], "Inspection MUST NOT delete networks");

    // Pressing Confirm on row 0 ("Library_5G") opens named, cancel-first ForgetWifiConfirm
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.overlay, Overlay::ForgetWifiConfirm);
    assert_eq!(app.overlay_idx, 0, "ForgetWifiConfirm MUST default to Cancel (0)");
    assert_eq!(
        app.pending_forget_wifi,
        Some(WifiForgetTarget::Single("Library_5G".into()))
    );

    // Confirming default row 0 cancels safely and preserves BOTH networks
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.load_saved_wifi_ssids(), vec!["Library_5G", "HomeStudy"]);

    // Re-open, move to row 1 (explicit Forget 'Library_5G'), confirm -> forgets ONLY Library_5G!
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.overlay, Overlay::ForgetWifiConfirm);
    app.handle_action(AppAction::NavDown);
    assert_eq!(app.overlay_idx, 1);
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.load_saved_wifi_ssids(), vec!["HomeStudy"], "Only the explicitly named SSID may be forgotten");

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn safety_pass_no_stale_grade_on_overlay_exit_task_switch_wake_or_same_batch() {
    let dir = SafeDisposableDir::create_unique("safety_grade_guard").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    let did = app.backend.seed_synthetic_deck("GradeSafetyDeck", 4).unwrap();
    app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
    app.backend.select_deck(did).unwrap();
    app.handle_action(AppAction::SwitchActivity(Activity::AnkiReview));
    let _ = app.refresh_current_card();
    assert!(app.current_card.is_some());

    // Helper: reveal and present answer cleanly
    app.handle_action(AppAction::Reveal);
    assert!(app.is_grade_eligible());

    // 1. Opening CardActions (Y) disarms immediately; same-batch [Back, GradeGood] MUST be blocked!
    app.handle_action(AppAction::ToggleActions);
    assert_eq!(app.overlay, Overlay::CardActions);
    assert!(!app.is_grade_eligible());
    app.handle_action_deferred(AppAction::Back);
    assert_eq!(app.overlay, Overlay::None);
    assert!(!app.is_grade_eligible(), "Same-batch overlay exit must stay disarmed until re-presented");
    let same_batch_overlay = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!same_batch_overlay.ok, "Grade in same batch as overlay exit MUST be rejected");
    assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 0);

    // Calling mark_frame_presented() WITHOUT rendering the visible answer MUST NOT arm grading!
    app.mark_frame_presented();
    assert!(!app.is_grade_eligible(), "Presentation without rendered visible answer must not arm grading");

    // Rendering & presenting arms grading again
    app.render_frame();
    app.mark_frame_presented();
    assert!(app.is_grade_eligible());

    // 2. Same-batch [PowerConfirm Back, GradeGood] MUST be blocked
    app.handle_action(AppAction::OpenPowerMenu);
    assert!(!app.is_grade_eligible());
    app.handle_action_deferred(AppAction::Back);
    let same_batch_power = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!same_batch_power.ok, "Grade in same batch as PowerConfirm exit MUST be rejected");
    app.render_frame();
    app.mark_frame_presented();
    assert!(app.is_grade_eligible());

    // 3. Same-batch [Wake from ScreenOff, GradeGood] MUST be blocked
    app.enter_screen_off();
    assert!(!app.is_grade_eligible());
    // Presenting while ScreenOff must NOT arm grading
    app.render_frame();
    app.mark_frame_presented();
    assert!(!app.is_grade_eligible());
    // Event 1 wakes display; Event 2 (GradeGood) in SAME batch before presentation MUST be blocked!
    let wake = app.handle_action_deferred(AppAction::Confirm);
    assert!(wake.message.contains("Woke"));
    assert!(!app.is_grade_eligible());
    let same_batch_wake = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!same_batch_wake.ok, "Grade in same batch as ScreenOff wake MUST be rejected");
    assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 0);

    // 4. Task switch away from AnkiReview clears revealed & disarms; returning in same batch cannot grade
    app.render_frame();
    app.mark_frame_presented();
    assert!(app.is_grade_eligible());
    app.handle_action(AppAction::SwitchActivity(Activity::Home));
    assert!(!app.is_grade_eligible());
    assert!(!app.revealed);
    app.handle_action_deferred(AppAction::SwitchActivity(Activity::AnkiReview));
    let same_batch_switch = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!same_batch_switch.ok, "Grade immediately after task switch back MUST be rejected");
    assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 0);

    // 5. Fresh reveal -> render -> present -> fresh grade succeeds, and 2nd grade in same batch is blocked!
    app.handle_action(AppAction::Reveal);
    assert!(app.is_grade_eligible());
    let g1 = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(g1.ok, "Fresh grade on visible presented answer must succeed: {}", g1.message);
    let g2 = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!g2.ok, "Second grade in same batch MUST be rejected");
    assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 1);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn layout_pass_disabling_anki_removes_continue_hero_and_action() {
    let dir = SafeDisposableDir::create_unique("layout_disable_anki").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    let did = app.backend.seed_synthetic_deck("Bio::Genetics", 2).unwrap();
    app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
    app.backend.select_deck(did).unwrap();
    let _ = app.refresh_current_card();
    assert!(app.show_continue_hero());

    // Disable Anki through Settings -> Apps & Modules
    app.handle_action(AppAction::SwitchActivity(Activity::Settings));
    app.settings_page = crate::app::SettingsPage::Apps;
    app.settings_sub_idx = 0; // AppId::Anki
    app.handle_action(AppAction::Confirm);
    assert!(!app.registry.is_enabled(crate::registry::AppId::Anki));
    assert!(!app.show_continue_hero());

    app.handle_action(AppAction::SwitchActivity(Activity::Home));
    app.home_focus_idx = 0;
    let lay = app.current_home_layout();
    assert!(!lay.show_hero);
    assert_eq!(lay.hero_rect.h, 0);
    app.render_frame();

    // Confirm on focus 0 must open the first enabled app tile (Slides), NEVER AnkiReview/DeckSelect
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.activity, Activity::Slides);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn layout_pass_deck_separator_u001f_normalized_for_display() {
    assert_eq!(
        crate::app::normalize_deck_name_display("MWU\u{001f}Q2\u{001f}Genetics"),
        "MWU::Q2::Genetics"
    );
    assert_eq!(
        crate::app::deck_leaf_display("MWU\u{001f}Q2\u{001f}Genetics"),
        "Genetics"
    );
    assert_eq!(
        ultrax_anki_adapter::normalize_deck_name("Parent\u{001f}Child"),
        "Parent::Child"
    );

    let dir = SafeDisposableDir::create_unique("layout_u001f_decks").unwrap();
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(dir.path(), clock, 1024, 768).unwrap();
    let did = app.backend.seed_synthetic_deck("MWU::Q2::Genetics", 2).unwrap();
    app.backend.configure_deck_limits(did, 20, 200, true).unwrap();
    app.backend.select_deck(did).unwrap();

    for (_, name) in app.backend.list_decks().unwrap() {
        assert!(!name.contains('\u{001f}'), "list_decks leaked U+001F: {name:?}");
    }
    let card = app.backend.peek_current_card().unwrap().unwrap();
    assert!(!card.deck_name.contains('\u{001f}'), "PresentedCard leaked U+001F: {:?}", card.deck_name);
    assert!(card.deck_name.contains("MWU::Q2::Genetics"));

    let opts = app.backend.get_deck_options(did).unwrap();
    assert!(!opts.deck_name.contains('\u{001f}'), "DeckOptionsSnapshot leaked U+001F: {:?}", opts.deck_name);

    let info = app.backend.card_info(card.card_id).unwrap();
    assert!(!info.deck_name.contains('\u{001f}'), "CardInfoSummary leaked U+001F: {:?}", info.deck_name);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn layout_pass_small_and_large_screens_render_without_overflow() {
    use crate::app::SettingsPage;
    use crate::sys_tools::BatterySample;
    use ultrax_ui::theme::TextScale;

    let cases = [
        (320u32, 240u32, TextScale::Large),
        (480, 320, TextScale::Large),
        (480, 480, TextScale::Large),
        (480, 800, TextScale::Large),
        (1024, 768, TextScale::Large),
    ];
    for (w, h, scale) in cases {
        let dir = SafeDisposableDir::create_unique(&format!("layout_sweep_{w}x{h}")).unwrap();
        let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
        let mut app = StudyApp::open_with_size(dir.path(), clock, w, h).unwrap();
        app.text_scale = scale;
        app.registry.enable_app(crate::registry::AppId::YouTube);
        assert_eq!(app.registry.home_tiles().len(), 9);
        for i in 0..12 {
            app.battery_history.samples.push(BatterySample {
                ts_s: 1_770_000_000 + i * 300,
                pct: (90 - i * 3) as u8,
                uv: 3_950_000 - i * 15_000,
                mw: 1_450,
                temp_mc: 31_000,
                charging: false,
            });
        }

        // Home: hero + 9 apps (focus 0 and focus 9)
        app.handle_action(AppAction::SwitchActivity(Activity::Home));
        app.home_focus_idx = 0;
        app.render_frame();
        app.home_focus_idx = 9;
        let lay = app.current_home_layout();
        assert!(lay.visible_tiles.iter().any(|(i, _)| *i == 8));
        app.render_frame();

        // Stats
        app.handle_action(AppAction::SwitchActivity(Activity::Stats));
        app.render_frame();

        // Settings Root + all key subpages including Battery, Storage, Study, SavedWifi, Apps
        app.handle_action(AppAction::SwitchActivity(Activity::Settings));
        for page in [
            SettingsPage::Root,
            SettingsPage::Display,
            SettingsPage::Network,
            SettingsPage::SavedWifi,
            SettingsPage::Study,
            SettingsPage::Storage,
            SettingsPage::Battery,
            SettingsPage::Apps,
            SettingsPage::System,
        ] {
            app.settings_page = page;
            app.settings_idx = 7;
            app.settings_sub_idx = 0;
            app.render_frame();
        }

        // Quick Controls overlay at both ends of focus range
        app.overlay = Overlay::QuickControls;
        app.overlay_idx = 0;
        app.render_frame();
        app.overlay_idx = 6;
        app.render_frame();

        let _ = app.close();
        dir.cleanup().unwrap();
    }
}

#[test]
fn media_sidecar_dedup_standalone_transcript_controls_and_stalled_b_cancel() {
    use crate::app::media_active_hint;
    use crate::mpv_ipc::PlaybackDiagState;

    let dir = SafeDisposableDir::create_unique("media_ui_pass").unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Lectures")).unwrap();

    // Video + same-name .srt sidecar -> single Video entry (not two same-title entries)
    std::fs::write(root.join("Lectures/A_Cardio.mp4"), b"dummy-mp4").unwrap();
    std::fs::write(
        root.join("Lectures/A_Cardio.srt"),
        "1\n00:00:01,000 --> 00:00:03,000\nSystole.\n",
    )
    .unwrap();
    // Standalone .vtt transcript -> preserved as Transcript entry
    std::fs::write(
        root.join("Lectures/B_Notes.vtt"),
        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nCue one.\n\n00:00:03.000 --> 00:00:05.000\nCue two.\n",
    )
    .unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();

    app.handle_action(AppAction::SwitchActivity(Activity::Media));
    app.media_lib.refresh();
    assert_eq!(app.media_lib.entries.len(), 2);
    assert_eq!(app.media_lib.entries[0].title, "A_Cardio");
    assert_eq!(app.media_lib.entries[0].kind, "Video");
    assert!(app.media_lib.entries[0].transcript_path.is_some());
    assert_eq!(app.media_lib.entries[1].title, "B_Notes");
    assert_eq!(app.media_lib.entries[1].kind, "Transcript");

    // Open standalone transcript: honest controls, cue navigation works, mpv ops fail honestly
    app.media_lib.selected_idx = 1;
    let open = app.handle_action(AppAction::Confirm);
    assert!(open.ok);
    assert!(app.media_lib.active.as_ref().unwrap().is_transcript_only());
    assert!(media_active_hint(true, false).contains("Up/Down Cues"));
    assert!(!media_active_hint(true, false).contains("Play/Pause"));

    app.handle_action(AppAction::NavDown);
    assert_eq!(app.media_lib.active.as_ref().unwrap().cue_idx, 1);
    app.handle_action(AppAction::Grade(StudyGrade::Again)); // L1 page up
    assert_eq!(app.media_lib.active.as_ref().unwrap().cue_idx, 0);

    let fake_pause = app.handle_action(AppAction::Confirm);
    assert!(!fake_pause.ok, "standalone transcript must not fake play/pause");
    let fake_speed = app.handle_action(AppAction::NavRight);
    assert!(!fake_speed.ok, "standalone transcript must not fake speed change");
    assert!(fake_speed.message.contains("No active mpv"));

    app.render_frame();
    let close = app.handle_action(AppAction::Back);
    assert!(close.ok);
    assert!(app.media_lib.active.is_none());

    // Simulate stalled playback in Media -> B cancels and clears stalled state cleanly
    app.media_lib.active = Some(crate::study_modules_ui::ActiveMediaSession {
        entry: app.media_lib.entries[0].clone(),
        transcript: crate::transcript::TranscriptIndex::default(),
        cue_idx: 0,
        manual_transcript_browse: false,
    });
    app.media_lib.player.title = "A_Cardio".into();
    app.media_lib.player.snapshot.running = true;
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
    app.media_lib.player.snapshot.diag_note =
        Some("Playback clock stalled (4s+) — B to cancel".into());
    app.render_frame();
    let cancel_media = app.handle_action(AppAction::Back);
    assert!(cancel_media.ok);
    assert!(!app.media_lib.player.snapshot.running);
    assert!(app.media_lib.active.is_none());

    // Simulate stalled playback in YouTube -> B cancels cleanly, and YouTubeActions audio-only fails honestly when inactive
    app.handle_action(AppAction::SwitchActivity(Activity::YouTube));
    app.youtube.player.title = "Streamed Lecture".into();
    app.youtube.player.snapshot.running = true;
    app.youtube.player.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
    app.youtube.player.snapshot.diag_note = Some("Buffering stalled (4s+) — B to cancel".into());
    app.render_frame();
    let cancel_yt = app.handle_action(AppAction::Back);
    assert!(cancel_yt.ok);
    assert!(!app.youtube.player.snapshot.running);
    assert_eq!(app.activity, Activity::YouTube);

    app.overlay = Overlay::YouTubeActions;
    app.overlay_idx = 2; // Continue in Background (Audio)
    let bg_fail = app.handle_action(AppAction::Confirm);
    assert!(!bg_fail.ok, "background audio must fail honestly when no active playback");

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn study_ui_pass_quiz_hint_decks_badge_and_deck_options_320x240_all_tabs() {
    use crate::app::{layout_decks_badge, quiz_press_hint};
    use crate::deck_options::DeckOptionsTab;
    use ultrax_ui::theme::{TextScale, TypeMetrics, TypeRole};

    // 1. Multi-answer quiz press hint explicitly advertises A Toggle and Y Submit
    let multi = quiz_press_hint(true, false);
    assert!(multi.contains("A Toggle"), "multi-answer hint missing A Toggle: {multi}");
    assert!(multi.contains("Y Submit"), "multi-answer hint missing Y Submit: {multi}");
    let single = quiz_press_hint(false, false);
    assert!(single.contains("A Submit"), "single-answer hint missing A Submit: {single}");
    let after = quiz_press_hint(true, true);
    assert!(after.contains("A Next Question"), "post-submit hint wrong: {after}");

    // 2. Decks badge layout never clips or overlaps icon across standard screens & text scales
    let dir_decks = SafeDisposableDir::create_unique("decks_badge_check").unwrap();
    let clock_d = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app_d = StudyApp::open_with_size(dir_decks.path(), clock_d, 1024, 768).unwrap();
    for scale in [TextScale::Small, TextScale::Default, TextScale::Large] {
        let hd = TypeMetrics::for_role(TypeRole::Heading, scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, scale);
        let title_w = app_d.tt.measure_text_width(hd.px, 600, "Decks").ceil() as u32;
        for badge in [
            "[Y] Actions · Sign in",
            "[Y] Actions · Laptop",
            "[Y] Actions · Sync",
        ] {
            let text_w = app_d.tt.measure_text_width(mt.px, 400, badge).ceil() as u32;
            for w in [640u32, 800, 1024] {
                let (icon_x, badge_x, badge_w) =
                    layout_decks_badge(w, 48, title_w, text_w, 22, 8);
                assert!(
                    badge_w >= text_w,
                    "Decks badge '{badge}' clipped at w={w} scale={scale:?}: box={badge_w} < text={text_w}"
                );
                let ix = icon_x.expect("icon should fit on >=640px");
                assert!(ix + 22 <= badge_x, "sync icon overlapped badge text");
                assert!(ix >= 48 + title_w + 12, "sync icon overlapped Decks title");
            }
        }
    }
    app_d.activity = Activity::DeckSelect;
    app_d.render_frame();
    let _ = app_d.close();
    dir_decks.cleanup().unwrap();

    // 3. Deck Options renders cleanly at 320x240 (Large scale) across ALL 7 tabs with zero width underflow
    let dir_opt = SafeDisposableDir::create_unique("deck_opts_320x240").unwrap();
    let clock_o = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app_o = StudyApp::open_with_size(dir_opt.path(), clock_o, 320, 240).unwrap();
    app_o.text_scale = TextScale::Large;
    let did = app_o.backend.seed_synthetic_deck("Bio::Genetics", 2).unwrap();
    app_o.open_deck_options_for(did, Activity::DeckSelect).unwrap();
    assert_eq!(DeckOptionsTab::ALL.len(), 7);
    for tab in DeckOptionsTab::ALL {
        if let Some(ui) = app_o.deck_options_ui.as_mut() {
            ui.switch_tab(tab);
        }
        app_o.render_frame();
        if let Some(ui) = app_o.deck_options_ui.as_mut() {
            let last = ui.row_count().saturating_sub(1);
            ui.row_idx = last;
        }
        app_o.render_frame();
    }
    let _ = app_o.close();
    dir_opt.cleanup().unwrap();
}

#[test]
fn rev2_sec12_settings_display_timeout_and_independent_keep_screen_on_persistence() {
    use crate::app::{
        display_timeout_label, media_active_hint_with_screen_on, youtube_player_banner_text,
        DisplaySettingKind, SettingsPage,
    };
    use crate::mpv_ipc::PlaybackDiagState;
    use crate::study_modules_ui::{ActiveMediaSession, MediaEntry};
    use ultrax_ui::theme::{TextScale, ThemeMode};

    let dir = SafeDisposableDir::create_unique("rev2_sec12_settings").unwrap();
    let root = dir.path();

    // 1. Fresh defaults: 5 min timeout, both independent keep-screen-on toggles OFF
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();
    assert_eq!(app.display_timeout_mins, 5);
    assert!(!app.media_lib.keep_screen_on_video);
    assert!(!app.media_lib.player.keep_screen_on);
    assert!(!app.youtube.keep_screen_on_video);
    assert!(!app.youtube.player.keep_screen_on);

    // 2. Settings > Appearance & Display: input count, labels, controls, and scrolling stay in sync
    app.handle_action(AppAction::SwitchActivity(Activity::Settings));
    app.settings_idx = 0;
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.settings_page, SettingsPage::Display);
    let items = app.display_settings_items();
    assert_eq!(items.len(), 6);
    assert_eq!(app.settings_sub_row_count(), items.len());
    assert_eq!(items[5].kind, DisplaySettingKind::DisplayTimeout);
    assert_eq!(items[5].label, "Screen timeout");
    assert_eq!(items[5].value, "5 min");

    for _ in 0..10 {
        app.handle_action(AppAction::NavDown);
    }
    assert_eq!(app.settings_sub_idx, 5);

    // Cycle all options (1, 2, 5, 10, 15, 30 min, Never=0) with Right, then step Left & Confirm
    for expected in [10u16, 15, 30, 0, 1, 2, 5] {
        app.handle_action(AppAction::NavRight);
        assert_eq!(app.display_timeout_mins, expected);
        assert_eq!(
            app.display_settings_items()[5].value,
            display_timeout_label(expected)
        );
    }
    app.handle_action(AppAction::NavLeft);
    assert_eq!(app.display_timeout_mins, 2);
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.display_timeout_mins, 5);
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.display_timeout_mins, 10);
    app.handle_action(AppAction::Confirm);
    assert_eq!(app.display_timeout_mins, 15);
    app.render_frame();

    // 3. Media Y toggles media_lib.keep_screen_on_video independently and shows state in player UI
    app.handle_action(AppAction::SwitchActivity(Activity::Media));
    app.media_lib.active = Some(ActiveMediaSession {
        entry: MediaEntry {
            title: "Cardio Lecture".into(),
            path: root.join("Lectures/Cardio.mp4"),
            kind: "Video",
            size_bytes: 2048,
            transcript_path: None,
        },
        transcript: crate::transcript::TranscriptIndex::default(),
        cue_idx: 0,
        manual_transcript_browse: false,
    });
    assert!(media_active_hint_with_screen_on(false, false, app.media_lib.keep_screen_on_video)
        .contains("Screen On: OFF"));
    let y_media = app.handle_action(AppAction::ToggleActions);
    assert!(y_media.ok);
    assert!(app.media_lib.keep_screen_on_video);
    assert!(app.media_lib.player.keep_screen_on);
    assert!(!app.youtube.keep_screen_on_video);
    assert!(media_active_hint_with_screen_on(false, false, app.media_lib.keep_screen_on_video)
        .contains("Screen On: ON"));
    app.render_frame();
    let _ = app.close();

    // 4. Reopen at compact 320x240 Large: timeout=15, Media ON, YouTube OFF, compact scroll renders cleanly
    let clock2 = Box::new(DeterministicClock::new(1_770_000_200, 100));
    let mut app2 = StudyApp::open_with_size(root, clock2, 320, 240).unwrap();
    assert_eq!(app2.display_timeout_mins, 15);
    assert!(app2.media_lib.keep_screen_on_video);
    assert!(!app2.youtube.keep_screen_on_video);
    app2.text_scale = TextScale::Large;
    app2.handle_action(AppAction::SwitchActivity(Activity::Settings));
    app2.settings_page = SettingsPage::Display;
    app2.settings_sub_idx = 5;
    app2.render_frame();

    // 5. YouTube Y -> Actions item 5 toggles youtube.keep_screen_on_video and shows state in banner
    app2.handle_action(AppAction::SwitchActivity(Activity::YouTube));
    app2.youtube.player.title = "Neuro Lecture".into();
    app2.youtube.player.snapshot.running = true;
    app2.youtube.player.snapshot.diag_state = PlaybackDiagState::Playing;
    assert!(
        youtube_player_banner_text(&app2.youtube.player, app2.youtube.keep_screen_on_video)
            .contains("Screen On: OFF")
    );
    app2.handle_action(AppAction::ToggleActions);
    assert_eq!(app2.overlay, Overlay::YouTubeActions);
    for _ in 0..5 {
        app2.handle_action(AppAction::NavDown);
    }
    assert_eq!(app2.overlay_idx, 5);
    let y_yt = app2.handle_action(AppAction::Confirm);
    assert!(y_yt.ok);
    assert!(app2.youtube.keep_screen_on_video);
    assert!(app2.youtube.player.keep_screen_on);
    assert!(app2.media_lib.keep_screen_on_video);
    assert!(
        youtube_player_banner_text(&app2.youtube.player, app2.youtube.keep_screen_on_video)
            .contains("Screen On: ON")
    );
    app2.render_frame();
    let _ = app2.close();

    // 6. Reopen: both ON persisted; toggle Media OFF -> reopen verifies Media OFF & YouTube still ON
    let clock3 = Box::new(DeterministicClock::new(1_770_000_400, 100));
    let mut app3 = StudyApp::open_with_size(root, clock3, 1024, 768).unwrap();
    assert_eq!(app3.display_timeout_mins, 15);
    assert!(app3.media_lib.keep_screen_on_video);
    assert!(app3.youtube.keep_screen_on_video);
    app3.handle_action(AppAction::SwitchActivity(Activity::Media));
    app3.handle_action(AppAction::ToggleActions);
    assert!(!app3.media_lib.keep_screen_on_video);
    assert!(app3.youtube.keep_screen_on_video);
    let _ = app3.close();

    let clock4 = Box::new(DeterministicClock::new(1_770_000_500, 100));
    let app4 = StudyApp::open_with_size(root, clock4, 1024, 768).unwrap();
    assert!(!app4.media_lib.keep_screen_on_video);
    assert!(app4.youtube.keep_screen_on_video);
    let _ = app4.close();

    // 7. Backward-compatible settings loads
    std::fs::write(
        root.join("settings.json"),
        r#"{"schema_version":1,"theme_mode":"dark"}"#,
    )
    .unwrap();
    let clock5 = Box::new(DeterministicClock::new(1_770_000_600, 100));
    let app5 = StudyApp::open_with_size(root, clock5, 1024, 768).unwrap();
    assert_eq!(app5.theme_mode, ThemeMode::Dark);
    assert_eq!(app5.display_timeout_mins, 5);
    assert!(!app5.media_lib.keep_screen_on_video);
    assert!(!app5.youtube.keep_screen_on_video);
    let _ = app5.close();

    std::fs::write(
        root.join("settings.json"),
        r#"{"schema_version":2,"display_timeout_mins":99,"keep_screen_on_video":true}"#,
    )
    .unwrap();
    let clock6 = Box::new(DeterministicClock::new(1_770_000_700, 100));
    let app6 = StudyApp::open_with_size(root, clock6, 1024, 768).unwrap();
    assert_eq!(app6.display_timeout_mins, 5);
    assert!(app6.media_lib.keep_screen_on_video);
    assert!(app6.youtube.keep_screen_on_video);
    let _ = app6.close();

    dir.cleanup().unwrap();
}

#[test]
fn rev2_sec12_keep_awake_gating_and_idle_power_no_repaints_while_screen_off() {
    use crate::app::DisplayPowerState;
    use crate::mpv_ipc::PlaybackDiagState;
    use crate::study_modules_ui::{ActiveMediaSession, MediaEntry};
    use crate::youtube::YouTubeTab;
    use std::time::{Duration, Instant};

    let dir = SafeDisposableDir::create_unique("rev2_sec12_idle_pwr").unwrap();
    let root = dir.path();
    let sys_root = root.join("fake_sys");
    let bl_dir = sys_root.join("class/backlight/backlight");
    std::fs::create_dir_all(&bl_dir).unwrap();
    std::fs::write(bl_dir.join("max_brightness"), "255").unwrap();
    std::fs::write(bl_dir.join("brightness"), "108").unwrap();

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();
    app.power_sys_root = Some(sys_root.clone());

    // 1. Visible genuinely playing Media video with Media opt-in ON keeps awake
    app.activity = Activity::Media;
    app.overlay = Overlay::None;
    app.media_lib.keep_screen_on_video = true;
    app.media_lib.active = Some(ActiveMediaSession {
        entry: MediaEntry {
            title: "Renal".into(),
            path: root.join("Lectures/Renal.mp4"),
            kind: "Video",
            size_bytes: 1024,
            transcript_path: None,
        },
        transcript: crate::transcript::TranscriptIndex::default(),
        cue_idx: 0,
        manual_transcript_browse: false,
    });
    app.media_lib.player.audio_only = false;
    app.media_lib.player.snapshot.running = true;
    app.media_lib.player.snapshot.vid_enabled = true;
    app.media_lib.player.snapshot.paused = false;
    app.media_lib.player.snapshot.buffering = false;
    app.media_lib.player.snapshot.eof_reached = false;
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Playing;
    assert!(app.should_keep_display_awake());

    app.last_input_at = Instant::now() - Duration::from_secs(600);
    let _ = app.tick_periodic();
    assert_eq!(app.display_state, DisplayPowerState::Active);

    // 2. Overlays, paused, stalled/buffering, starting, EOF, audio-only, background, and OFF toggle NEVER keep awake
    app.overlay = Overlay::QuickControls;
    assert!(!app.should_keep_display_awake(), "overlay must not keep screen awake");
    app.overlay = Overlay::None;

    app.media_lib.player.snapshot.paused = true;
    assert!(!app.should_keep_display_awake(), "paused video must not keep awake");
    app.media_lib.player.snapshot.paused = false;

    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
    assert!(!app.should_keep_display_awake(), "stalled video must not keep awake");
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Starting;
    assert!(!app.should_keep_display_awake(), "starting video must not keep awake");
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Playing;

    app.media_lib.player.snapshot.buffering = true;
    assert!(!app.should_keep_display_awake(), "buffering video must not keep awake");
    app.media_lib.player.snapshot.buffering = false;

    app.media_lib.player.snapshot.eof_reached = true;
    assert!(!app.should_keep_display_awake(), "EOF video must not keep awake");
    app.media_lib.player.snapshot.eof_reached = false;

    app.media_lib.player.audio_only = true;
    assert!(!app.should_keep_display_awake(), "audio-only must not keep awake");
    app.media_lib.player.audio_only = false;

    app.activity = Activity::Home;
    assert!(!app.should_keep_display_awake(), "backgrounded video must not keep awake");

    // YouTube uses its own independent toggle and never keeps awake on Account tab
    app.activity = Activity::YouTube;
    app.youtube.tab = YouTubeTab::Downloads;
    app.youtube.player.audio_only = false;
    app.youtube.player.snapshot.running = true;
    app.youtube.player.snapshot.vid_enabled = true;
    app.youtube.player.snapshot.paused = false;
    app.youtube.player.snapshot.buffering = false;
    app.youtube.player.snapshot.eof_reached = false;
    app.youtube.player.snapshot.diag_state = PlaybackDiagState::Playing;
    assert!(!app.should_keep_display_awake(), "Media toggle must not keep YouTube awake");
    app.youtube.keep_screen_on_video = true;
    app.youtube.tab = YouTubeTab::Account;
    assert!(!app.should_keep_display_awake(), "YouTube Account tab must not keep awake");
    app.youtube.tab = YouTubeTab::Downloads;
    assert!(app.should_keep_display_awake());

    // 3. Stalled video triggers ScreenOff on inactivity -> sysfs receives raw 0 and zero full paints occur while off
    app.youtube.player.snapshot.diag_state = PlaybackDiagState::BufferingOrStalled;
    app.last_input_at = Instant::now() - Duration::from_secs(600);
    assert!(!app.tick_periodic(), "entering ScreenOff must not request frame repaint");
    assert_eq!(app.display_state, DisplayPowerState::ScreenOff);
    assert_eq!(std::fs::read_to_string(bl_dir.join("brightness")).unwrap(), "0");

    let _ = app.fb.take_dirty();
    let renders_before = app.full_frame_renders;
    for _ in 0..5 {
        assert!(!app.tick_periodic(), "ScreenOff ticks must not schedule full repaints");
        app.render_frame();
        assert!(!app.handle_sticks(60, -60, 0, 50), "sticks must be ignored while ScreenOff");
    }
    assert_eq!(
        app.full_frame_renders, renders_before,
        "blackout must not perform repeated full frame paints"
    );
    assert!(app.fb.take_dirty().is_none(), "framebuffer must remain clean while ScreenOff");
    assert!(!app.has_active_hud_timer());
    assert_eq!(app.next_wake_timeout_ms(true), 1000);

    app.media_lib.player.snapshot.running = false;
    app.youtube.player.snapshot.running = false;
    assert_eq!(app.next_wake_timeout_ms(true), 5000);

    // 4. Timeout = Never (0) suppresses inactivity blackout
    app.handle_action_deferred(AppAction::Confirm);
    assert_eq!(app.display_state, DisplayPowerState::Active);
    app.display_timeout_mins = 0;
    app.last_input_at = Instant::now() - Duration::from_secs(7200);
    let _ = app.tick_periodic();
    assert_eq!(app.display_state, DisplayPowerState::Active);

    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn rev2_sec12_inactivity_stops_video_preserves_polling_and_restores_only_foreground_on_wake() {
    use crate::app::DisplayPowerState;
    use crate::mpv_ipc::PlaybackDiagState;
    use crate::study_modules_ui::{ActiveMediaSession, MediaEntry};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    let dir = SafeDisposableDir::create_unique("rev2_sec12_wake_ipc").unwrap();
    let root = dir.path();
    let sys_root = root.join("fake_sys");
    let bl_dir = sys_root.join("class/backlight/backlight");
    std::fs::create_dir_all(&bl_dir).unwrap();
    std::fs::write(bl_dir.join("max_brightness"), "255").unwrap();
    std::fs::write(bl_dir.join("brightness"), "108").unwrap();

    let sock_path = std::env::temp_dir().join(format!(
        "gnosis_rev2_sec12_mock_mpv_{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let vid_state = Arc::new(AtomicBool::new(true));
    let rec_srv = Arc::clone(&recorded);
    let vid_srv = Arc::clone(&vid_state);

    let srv = std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
            let mut writer = match conn.try_clone() {
                Ok(w) => w,
                Err(_) => continue,
            };
            let mut reader = BufReader::new(conn);
            let mut line = String::new();
            let mut stop_server = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim().to_string();
                        if trimmed == "__stop_mock__" {
                            stop_server = true;
                            break;
                        }
                        if trimmed.contains("\"quit\"") {
                            stop_server = true;
                        }
                        rec_srv.lock().unwrap().push(trimmed.clone());
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed) {
                            if let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) {
                                let reply = match rid {
                                    1 => "{\"data\":42.0,\"request_id\":1,\"error\":\"success\"}\n".to_string(),
                                    2 => "{\"data\":180.0,\"request_id\":2,\"error\":\"success\"}\n".to_string(),
                                    3 => "{\"data\":false,\"request_id\":3,\"error\":\"success\"}\n".to_string(),
                                    4 => "{\"data\":1.0,\"request_id\":4,\"error\":\"success\"}\n".to_string(),
                                    5 => format!(
                                        "{{\"data\":{},\"request_id\":5,\"error\":\"success\"}}\n",
                                        if vid_srv.load(Ordering::SeqCst) { "1" } else { "false" }
                                    ),
                                    6 => "{\"data\":0.0,\"request_id\":6,\"error\":\"success\"}\n".to_string(),
                                    7 => "{\"data\":false,\"request_id\":7,\"error\":\"success\"}\n".to_string(),
                                    8 => "{\"data\":false,\"request_id\":8,\"error\":\"success\"}\n".to_string(),
                                    _ => "{\"data\":false,\"request_id\":9,\"error\":\"success\"}\n".to_string(),
                                };
                                let _ = writer.write_all(reply.as_bytes());
                                let _ = writer.flush();
                                if rid >= 9 {
                                    break;
                                }
                                continue;
                            }
                        }
                        if trimmed.contains("\"vid\",\"no\"") {
                            vid_srv.store(false, Ordering::SeqCst);
                        } else if trimmed.contains("\"vid\",\"auto\"") {
                            vid_srv.store(true, Ordering::SeqCst);
                        }
                        let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                        let _ = writer.flush();
                        break;
                    }
                }
            }
            if stop_server {
                break;
            }
        }
    });

    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 1024, 768).unwrap();
    app.power_sys_root = Some(sys_root.clone());
    app.brightness_pct = 65;

    let child = Command::new("sh").args(["-c", "sleep 10"]).spawn().unwrap();
    app.activity = Activity::Media;
    app.media_lib.keep_screen_on_video = false;
    app.media_lib.active = Some(ActiveMediaSession {
        entry: MediaEntry {
            title: "Pulmonary".into(),
            path: root.join("Lectures/Pulmonary.mp4"),
            kind: "Video",
            size_bytes: 4096,
            transcript_path: None,
        },
        transcript: crate::transcript::TranscriptIndex::default(),
        cue_idx: 0,
        manual_transcript_browse: false,
    });
    app.media_lib.player.attach_mock_ipc_for_test(child, sock_path.clone());
    app.media_lib.player.audio_only = false;
    app.media_lib.player.snapshot.running = true;
    app.media_lib.player.snapshot.vid_enabled = true;
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Playing;

    // 1. Inactivity blackout stops video decoding (vid=no), keeps audio running, writes sysfs 0
    app.enter_screen_off();
    assert_eq!(app.display_state, DisplayPowerState::ScreenOff);
    assert_eq!(std::fs::read_to_string(bl_dir.join("brightness")).unwrap(), "0");
    assert!(!app.media_lib.player.snapshot.vid_enabled);
    assert!(app.media_lib.player.snapshot.running);
    assert!(recorded.lock().unwrap().iter().any(|c| c.contains("\"vid\",\"no\"")));

    // 2. Status polling is preserved while ScreenOff without triggering full frame paints
    let renders_before = app.full_frame_renders;
    assert!(!app.tick_periodic());
    assert!((app.media_lib.player.snapshot.time_pos_secs - 42.0).abs() < 0.01);
    assert_eq!(app.full_frame_renders, renders_before);

    // 3. Foreground Media wake consumes wake key (does NOT pause), restores sysfs backlight & vid=auto
    recorded.lock().unwrap().clear();
    let wake = app.handle_action_deferred(AppAction::Confirm);
    assert!(wake.message.contains("Woke"));
    assert_eq!(app.display_state, DisplayPowerState::Active);
    assert_ne!(std::fs::read_to_string(bl_dir.join("brightness")).unwrap(), "0");
    assert!(app.media_lib.player.snapshot.vid_enabled);
    assert!(!app.media_lib.player.snapshot.paused, "wake key must be consumed without pausing");
    {
        let cmds = recorded.lock().unwrap();
        assert!(cmds.iter().any(|c| c.contains("\"vid\",\"auto\"")));
        assert!(!cmds.iter().any(|c| c.contains("\"pause\"")));
    }

    // 4. Wake with overlay open consumes wake key and MUST NOT restore video over overlay
    app.overlay = Overlay::QuickControls;
    app.enter_screen_off();
    recorded.lock().unwrap().clear();
    let wake_ov = app.handle_action_deferred(AppAction::Back);
    assert!(wake_ov.message.contains("Woke"));
    assert_eq!(app.overlay, Overlay::QuickControls, "wake key must not dismiss overlay");
    assert!(!app.media_lib.player.snapshot.vid_enabled);
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"vid\",\"auto\"")));

    // 5. Wake on background activity (Home) restores backlight but MUST NOT restore background video
    app.overlay = Overlay::None;
    app.activity = Activity::Home;
    app.enter_screen_off();
    recorded.lock().unwrap().clear();
    let wake_bg = app.handle_action_deferred(AppAction::NavDown);
    assert!(wake_bg.message.contains("Woke"));
    assert_eq!(app.display_state, DisplayPowerState::Active);
    assert_ne!(std::fs::read_to_string(bl_dir.join("brightness")).unwrap(), "0");
    assert!(!app.media_lib.player.snapshot.vid_enabled);
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"vid\",\"auto\"")));

    // 6. Audio-only Media foreground wake MUST NOT send vid=auto
    app.activity = Activity::Media;
    app.media_lib.player.audio_only = true;
    app.enter_screen_off();
    recorded.lock().unwrap().clear();
    let wake_ao = app.handle_action_deferred(AppAction::Confirm);
    assert!(wake_ao.message.contains("Woke"));
    assert!(!app.media_lib.player.snapshot.vid_enabled);
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"vid\",\"auto\"")));

    // 7. Teardown cleanly (signal mock server before stop() unlinks socket)
    if let Ok(mut s) = UnixStream::connect(&sock_path) {
        let _ = s.write_all(b"__stop_mock__\n");
    }
    let _ = srv.join();
    app.media_lib.player.stop();
    let _ = std::fs::remove_file(&sock_path);
    let _ = app.close();
    dir.cleanup().unwrap();
}

#[test]
fn rev2_sec14_15_active_player_controls_parity_media_and_youtube() {
    use crate::app::PlayerActionKind;
    use crate::mpv_ipc::PlaybackDiagState;
    use crate::study_modules_ui::{ActiveMediaSession, MediaEntry};
    use crate::youtube::YouTubeTab;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct MockPlayerHandle {
        sock_path: std::path::PathBuf,
        recorded: Arc<Mutex<Vec<String>>>,
        srv: Option<std::thread::JoinHandle<()>>,
    }

    impl MockPlayerHandle {
        fn spawn(tag: &str, init_pos: f64, duration: f64) -> (Self, std::process::Child) {
            let sock_path = std::env::temp_dir().join(format!(
                "gnosis_rev2_sec14_15_{tag}_{}.sock",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&sock_path);
            let listener = UnixListener::bind(&sock_path).unwrap();
            let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
            let pos = Arc::new(Mutex::new(init_pos));
            let speed = Arc::new(Mutex::new(1.0f64));
            let paused = Arc::new(AtomicBool::new(false));
            let vid = Arc::new(AtomicBool::new(true));

            let rec_srv = Arc::clone(&recorded);
            let pos_srv = Arc::clone(&pos);
            let spd_srv = Arc::clone(&speed);
            let pau_srv = Arc::clone(&paused);
            let vid_srv = Arc::clone(&vid);

            let srv = std::thread::spawn(move || {
                for conn in listener.incoming().flatten() {
                    let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
                    let Ok(mut writer) = conn.try_clone() else {
                        continue;
                    };
                    let mut reader = BufReader::new(conn);
                    let mut line = String::new();
                    let mut stop_srv = false;
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let trimmed = line.trim().to_string();
                                if trimmed == "__stop_mock__" {
                                    stop_srv = true;
                                    break;
                                }
                                if trimmed.contains("\"quit\"") {
                                    stop_srv = true;
                                }
                                rec_srv.lock().unwrap().push(trimmed.clone());
                                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed) {
                                    if let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) {
                                        let p = *pos_srv.lock().unwrap();
                                        let s = *spd_srv.lock().unwrap();
                                        let pa = pau_srv.load(Ordering::SeqCst);
                                        let vi = vid_srv.load(Ordering::SeqCst);
                                        let reply = match rid {
                                            1 => format!("{{\"data\":{p},\"request_id\":1,\"error\":\"success\"}}\n"),
                                            2 => format!("{{\"data\":{duration},\"request_id\":2,\"error\":\"success\"}}\n"),
                                            3 => format!("{{\"data\":{pa},\"request_id\":3,\"error\":\"success\"}}\n"),
                                            4 => format!("{{\"data\":{s},\"request_id\":4,\"error\":\"success\"}}\n"),
                                            5 => format!(
                                                "{{\"data\":{},\"request_id\":5,\"error\":\"success\"}}\n",
                                                if vi { "1" } else { "false" }
                                            ),
                                            6 => "{\"data\":24.0,\"request_id\":6,\"error\":\"success\"}\n".into(),
                                            7 => "{\"data\":false,\"request_id\":7,\"error\":\"success\"}\n".into(),
                                            8 => "{\"data\":false,\"request_id\":8,\"error\":\"success\"}\n".into(),
                                            _ => "{\"data\":false,\"request_id\":9,\"error\":\"success\"}\n".into(),
                                        };
                                        let _ = writer.write_all(reply.as_bytes());
                                        let _ = writer.flush();
                                        if rid >= 9 {
                                            break;
                                        }
                                        continue;
                                    }
                                    if let Some(cmd) = v.get("command").and_then(|c| c.as_array()) {
                                        let op = cmd.first().and_then(|x| x.as_str()).unwrap_or("");
                                        if op == "seek" {
                                            if let Some(val) = cmd.get(1).and_then(|x| x.as_f64()) {
                                                let mode = cmd.get(2).and_then(|x| x.as_str()).unwrap_or("");
                                                let mut p = pos_srv.lock().unwrap();
                                                if mode.starts_with("absolute") {
                                                    *p = val;
                                                } else {
                                                    *p = (*p + val).max(0.0);
                                                }
                                            }
                                        } else if op == "set_property" {
                                            let prop = cmd.get(1).and_then(|x| x.as_str()).unwrap_or("");
                                            if prop == "pause" {
                                                if let Some(b) = cmd.get(2).and_then(|x| x.as_bool()) {
                                                    pau_srv.store(b, Ordering::SeqCst);
                                                }
                                            } else if prop == "speed" {
                                                if let Some(sp) = cmd.get(2).and_then(|x| x.as_f64()) {
                                                    *spd_srv.lock().unwrap() = sp;
                                                }
                                            } else if prop == "vid" {
                                                let is_no = cmd.get(2).and_then(|x| x.as_str()) == Some("no");
                                                vid_srv.store(!is_no, Ordering::SeqCst);
                                            }
                                        } else if op == "show-text" {
                                            break;
                                        }
                                    }
                                }
                                let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                                let _ = writer.flush();
                                break;
                            }
                        }
                    }
                    if stop_srv {
                        break;
                    }
                }
            });

            let child = Command::new("sh").args(["-c", "sleep 10"]).spawn().unwrap();
            (
                Self {
                    sock_path,
                    recorded,
                    srv: Some(srv),
                },
                child,
            )
        }

        fn shutdown(&mut self) {
            if let Ok(mut s) = UnixStream::connect(&self.sock_path) {
                let _ = s.write_all(b"__stop_mock__\n");
            }
            if let Some(srv) = self.srv.take() {
                let _ = srv.join();
            }
            let _ = std::fs::remove_file(&self.sock_path);
        }
    }

    let dir = SafeDisposableDir::create_unique("rev2_sec14_15_parity").unwrap();
    let root = dir.path();

    for is_youtube in [false, true] {
        let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
        let mut app = StudyApp::open_with_size(root, clock, 640, 480).unwrap();
        let tag = if is_youtube { "yt" } else { "media" };
        // Shared persisted settings root: iteration 1 starts with both false and enables Media;
        // iteration 2 must observe Media persisted as true while YouTube still starts false.
        assert_eq!(
            app.media_lib.keep_screen_on_video, is_youtube,
            "{tag}: unexpected initial media keep_screen_on_video"
        );
        assert!(
            !app.youtube.keep_screen_on_video,
            "{tag}: youtube keep_screen_on_video must start false"
        );
        let (mut mock, child) = MockPlayerHandle::spawn(tag, 50.0, 120.0);

        if is_youtube {
            app.activity = Activity::YouTube;
            app.youtube.tab = YouTubeTab::Downloads;
            app.youtube.player.title = "YT Lecture".into();
            app.youtube.player.attach_mock_ipc_for_test(child, mock.sock_path.clone());
            app.youtube.player.audio_only = false;
            app.youtube.player.snapshot.running = true;
            app.youtube.player.snapshot.vid_enabled = true;
            app.youtube.player.snapshot.time_pos_secs = 50.0;
            app.youtube.player.snapshot.duration_secs = 120.0;
            app.youtube.player.snapshot.speed = 1.0;
            app.youtube.player.snapshot.diag_state = PlaybackDiagState::Playing;
        } else {
            app.activity = Activity::Media;
            app.media_lib.active = Some(ActiveMediaSession {
                entry: MediaEntry {
                    title: "Local Lecture".into(),
                    path: root.join("Lectures/Local.mp4"),
                    kind: "Video",
                    size_bytes: 4096,
                    transcript_path: None,
                },
                transcript: crate::transcript::TranscriptIndex::default(),
                cue_idx: 0,
                manual_transcript_browse: false,
            });
            app.media_lib.player.title = "Local Lecture".into();
            app.media_lib.player.attach_mock_ipc_for_test(child, mock.sock_path.clone());
            app.media_lib.player.audio_only = false;
            app.media_lib.player.snapshot.running = true;
            app.media_lib.player.snapshot.vid_enabled = true;
            app.media_lib.player.snapshot.time_pos_secs = 50.0;
            app.media_lib.player.snapshot.duration_secs = 120.0;
            app.media_lib.player.snapshot.speed = 1.0;
            app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Playing;
        }

        let pos_of = |app: &StudyApp| -> f64 {
            if is_youtube {
                app.youtube.player.snapshot.time_pos_secs
            } else {
                app.media_lib.player.snapshot.time_pos_secs
            }
        };
        let speed_of = |app: &StudyApp| -> f64 {
            if is_youtube {
                app.youtube.player.snapshot.speed
            } else {
                app.media_lib.player.snapshot.speed
            }
        };
        let paused_of = |app: &StudyApp| -> bool {
            if is_youtube {
                app.youtube.player.snapshot.paused
            } else {
                app.media_lib.player.snapshot.paused
            }
        };
        let vid_of = |app: &StudyApp| -> bool {
            if is_youtube {
                app.youtube.player.snapshot.vid_enabled
            } else {
                app.media_lib.player.snapshot.vid_enabled
            }
        };

        // 1. Direct foreground controls (playing): Right +1s, Left -1s, L2 -10s, R2 +10s, L1 -60s (clamp 0), R1 +60s/+60s (clamp < EOF)
        assert!(app.handle_action_deferred(AppAction::NavRight).ok);
        assert!((pos_of(&app) - 51.0).abs() < 0.01, "{tag}: Right must seek +1s");
        assert!((speed_of(&app) - 1.0).abs() < 0.01, "{tag}: Right must NOT change speed");

        assert!(app.handle_action_deferred(AppAction::NavLeft).ok);
        assert!((pos_of(&app) - 50.0).abs() < 0.01, "{tag}: Left must seek -1s");

        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Hard)).ok);
        assert!((pos_of(&app) - 40.0).abs() < 0.01, "{tag}: L2 (Hard) must seek -10s");

        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Good)).ok);
        assert!((pos_of(&app) - 50.0).abs() < 0.01, "{tag}: R2 (Good) must seek +10s");

        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Again)).ok);
        assert!((pos_of(&app) - 0.0).abs() < 0.01, "{tag}: L1 (Again) must seek -60s clamped to 0");
        if is_youtube {
            assert_eq!(app.youtube.tab, YouTubeTab::Downloads, "L1 must not switch YouTube tab while active");
        }

        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Easy)).ok);
        assert!((pos_of(&app) - 60.0).abs() < 0.01, "{tag}: R1 (Easy) must seek +60s");
        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Easy)).ok);
        assert!((pos_of(&app) - 119.0).abs() < 0.01, "{tag}: R1 near end must clamp before EOF (120s)");

        // 2. A toggles pause; seeking works identically while PAUSED without unpausing
        assert!(app.handle_action_deferred(AppAction::Confirm).ok);
        assert!(paused_of(&app), "{tag}: A must pause");
        assert!(app.handle_action_deferred(AppAction::Grade(StudyGrade::Hard)).ok);
        assert!((pos_of(&app) - 109.0).abs() < 0.01, "{tag}: L2 while paused must seek -10s");
        assert!(paused_of(&app), "{tag}: seeking while paused must keep paused");
        assert!(app.handle_action_deferred(AppAction::NavLeft).ok);
        assert!((pos_of(&app) - 108.0).abs() < 0.01, "{tag}: Left while paused must seek -1s");

        // 3. Y opens shared PlayerActions overlay, releases video (vid=no), Speed row is first
        mock.recorded.lock().unwrap().clear();
        let y_open = app.handle_action_deferred(AppAction::ToggleActions);
        assert!(y_open.ok);
        assert_eq!(app.overlay, Overlay::PlayerActions, "{tag}: Y must open shared PlayerActions");
        assert_eq!(app.overlay_idx, 0);
        assert!(!vid_of(&app), "{tag}: opening PlayerActions must release video");
        assert!(!app.should_keep_display_awake(), "{tag}: overlay must never keep screen awake");
        let items = app.player_actions_items();
        assert_eq!(items[0].kind, PlayerActionKind::Speed);
        assert_eq!(items[1].kind, PlayerActionKind::KeepScreenOn);
        assert_eq!(items.last().unwrap().kind, PlayerActionKind::Stop);

        // Speed Left/Right adjust and A step through full 0.5-3.0 list including 1.25x
        assert!(app.handle_action_deferred(AppAction::NavRight).ok);
        assert!((speed_of(&app) - 1.25).abs() < 0.01, "{tag}: Right on Speed must step to 1.25x");
        assert!(app.handle_action_deferred(AppAction::NavLeft).ok);
        assert!((speed_of(&app) - 1.0).abs() < 0.01, "{tag}: Left on Speed must step back to 1.00x");
        for exp in [1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 0.5, 0.75, 1.0] {
            assert!(app.handle_action_deferred(AppAction::Confirm).ok);
            assert!((speed_of(&app) - exp).abs() < 0.01, "{tag}: A on Speed expected {exp}");
        }

        // Keep screen on toggles independently for this player without altering the other module
        app.handle_action_deferred(AppAction::NavDown);
        assert_eq!(items[app.overlay_idx].kind, PlayerActionKind::KeepScreenOn);
        let media_keep_before = app.media_lib.keep_screen_on_video;
        let youtube_keep_before = app.youtube.keep_screen_on_video;
        assert!(app.handle_action_deferred(AppAction::Confirm).ok);
        if is_youtube {
            assert!(app.youtube.keep_screen_on_video);
            assert_eq!(app.youtube.keep_screen_on_video, !youtube_keep_before);
            assert_eq!(
                app.media_lib.keep_screen_on_video, media_keep_before,
                "{tag}: toggling YouTube keep_screen_on must leave Media unchanged"
            );
            assert!(
                app.media_lib.keep_screen_on_video,
                "{tag}: persisted Media keep_screen_on must remain true"
            );
        } else {
            assert!(app.media_lib.keep_screen_on_video);
            assert_eq!(app.media_lib.keep_screen_on_video, !media_keep_before);
            assert_eq!(
                app.youtube.keep_screen_on_video, youtube_keep_before,
                "{tag}: toggling Media keep_screen_on must leave YouTube unchanged"
            );
            assert!(!app.youtube.keep_screen_on_video);
        }

        // Jump ±1, ±10, ±60 via A for missing shoulders
        let expected_jumps = [
            (PlayerActionKind::JumpBack1, 107.0),
            (PlayerActionKind::JumpForward1, 108.0),
            (PlayerActionKind::JumpBack10, 98.0),
            (PlayerActionKind::JumpForward10, 108.0),
            (PlayerActionKind::JumpBack60, 48.0),
            (PlayerActionKind::JumpForward60, 108.0),
        ];
        for (kind, exp_pos) in expected_jumps {
            app.handle_action_deferred(AppAction::NavDown);
            assert_eq!(items[app.overlay_idx].kind, kind);
            assert!(app.handle_action_deferred(AppAction::Confirm).ok);
            assert!(
                (pos_of(&app) - exp_pos).abs() < 0.01,
                "{tag}: overlay {kind:?} expected {exp_pos}, got {}",
                pos_of(&app)
            );
        }
        assert_eq!(app.overlay, Overlay::PlayerActions, "{tag}: jumps keep PlayerActions open");

        // 4. Back closes PlayerActions WITHOUT stopping and restores visible video + OSD summary
        mock.recorded.lock().unwrap().clear();
        let back = app.handle_action_deferred(AppAction::Back);
        assert!(back.ok);
        assert_eq!(app.overlay, Overlay::None);
        assert!(vid_of(&app), "{tag}: Back must restore visible video");
        assert!(paused_of(&app), "{tag}: Back must not stop or unpause");
        if is_youtube {
            assert!(app.youtube.player.is_active());
            let _ = app.youtube.player.poll_clock();
        } else {
            assert!(app.media_lib.player.is_active());
            let _ = app.media_lib.player.poll_clock();
        }
        {
            let cmds = mock.recorded.lock().unwrap();
            assert!(cmds.iter().any(|c| c.contains("\"vid\",\"auto\"")), "{tag}: missing vid=auto");
            assert!(cmds.iter().any(|c| c.contains("\"show-text\"")), "{tag}: missing restored OSD");
        }

        // 5. Reopen PlayerActions -> Stop Playback stops cleanly and closes overlay without restoring video
        assert!(app.handle_action_deferred(AppAction::ToggleActions).ok);
        assert_eq!(app.overlay, Overlay::PlayerActions);
        for _ in 0..items.len() {
            app.handle_action_deferred(AppAction::NavDown);
        }
        assert_eq!(items[app.overlay_idx].kind, PlayerActionKind::Stop);
        let stop_res = app.handle_action_deferred(AppAction::Confirm);
        assert!(stop_res.ok);
        assert_eq!(app.overlay, Overlay::None);
        if is_youtube {
            assert!(!app.youtube.player.is_active());
        } else {
            assert!(!app.media_lib.player.is_active());
            assert!(app.media_lib.active.is_none());
        }

        mock.shutdown();
        let _ = app.close();
    }

    dir.cleanup().unwrap();
}

#[test]
fn rev2_sec14_15_preserves_inactive_audio_only_transcript_background_blackout_grade_safety_and_compact_render() {
    use crate::app::{
        controls_help_lines, media_active_hint, media_active_hint_with_screen_on,
        youtube_player_banner_text, DisplayPowerState, PlayerActionKind,
    };
    use crate::mpv_ipc::PlaybackDiagState;
    use crate::study_modules_ui::{ActiveMediaSession, MediaEntry, MediaTab};
    use crate::youtube::YouTubeTab;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::Command;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use ultrax_ui::theme::TextScale;

    let dir = SafeDisposableDir::create_unique("rev2_sec14_15_guards").unwrap();
    let root = dir.path();

    // 1. Hints & FN Help advertise ±1s, ±10s, ±60s, Y Actions, and 0.5-3x speed; audio-only & transcript omit unavailable actions
    let vid_hint = media_active_hint_with_screen_on(false, false, false);
    for tok in ["Play/Pause", "±1s", "±10s", "±60s", "Y Actions", "Screen On: OFF", "B Stop"] {
        assert!(vid_hint.contains(tok), "video hint missing '{tok}': {vid_hint}");
    }
    let ao_hint = media_active_hint_with_screen_on(false, true, true);
    assert!(ao_hint.contains("±1s") && ao_hint.contains("±60s") && ao_hint.contains("Y Actions"));
    assert!(!ao_hint.contains("Screen On"), "audio-only hint must omit Screen On: {ao_hint}");
    let tr_hint = media_active_hint(true, false);
    assert!(tr_hint.contains("Up/Down Cues") && !tr_hint.contains("Play/Pause") && !tr_hint.contains("Screen On"));

    let help_active = controls_help_lines(true).join("\n");
    for tok in ["-1s / +1s", "-10s / +10s", "-60s / +60s", "0.5-3x", "Play / Pause", "Stop"] {
        assert!(help_active.contains(tok), "active help missing '{tok}': {help_active}");
    }
    let help_general = controls_help_lines(false).join("\n");
    for tok in ["±1s", "±10s", "±60s", "0.5-3x"] {
        assert!(help_general.contains(tok), "general help missing '{tok}': {help_general}");
    }

    // 2. Inactive Media Y toggle & tab switching; Inactive YouTube Y menu & tab switching preserved
    let clock = Box::new(DeterministicClock::new(1_770_000_000, 100));
    let mut app = StudyApp::open_with_size(root, clock, 640, 480).unwrap();

    app.activity = Activity::Media;
    assert_eq!(app.media_lib.tab, MediaTab::Lectures);
    app.handle_action_deferred(AppAction::NavRight);
    assert_ne!(app.media_lib.tab, MediaTab::Lectures, "inactive Media Right switches tab");
    app.handle_action_deferred(AppAction::Grade(StudyGrade::Again));
    assert_eq!(app.media_lib.tab, MediaTab::Lectures, "inactive Media L1 switches tab back");
    let media_y = app.handle_action_deferred(AppAction::ToggleActions);
    assert!(media_y.ok);
    assert_eq!(app.overlay, Overlay::None, "inactive Media Y toggles Screen On without overlay");
    assert!(app.media_lib.keep_screen_on_video);

    app.activity = Activity::YouTube;
    app.youtube.tab = YouTubeTab::Search;
    app.handle_action_deferred(AppAction::Grade(StudyGrade::Easy));
    assert_ne!(app.youtube.tab, YouTubeTab::Search, "inactive YouTube R1 switches tab");
    app.handle_action_deferred(AppAction::ToggleActions);
    assert_eq!(app.overlay, Overlay::YouTubeActions, "inactive YouTube Y opens YouTubeActions");
    app.handle_action_deferred(AppAction::Back);
    assert_eq!(app.overlay, Overlay::None);

    // Audio-only YouTube banner omits Screen On and includes speed
    app.youtube.player.title = "Audio Lecture".into();
    app.youtube.player.audio_only = true;
    app.youtube.player.snapshot.running = true;
    app.youtube.player.snapshot.speed = 1.25;
    app.youtube.player.snapshot.diag_state = PlaybackDiagState::Playing;
    let ao_banner = youtube_player_banner_text(&app.youtube.player, true);
    assert!(ao_banner.contains("1.25x"), "banner should include speed: {ao_banner}");
    assert!(!ao_banner.contains("Screen On"), "audio-only banner must omit Screen On: {ao_banner}");
    app.youtube.player.snapshot.running = false;
    app.youtube.player.audio_only = false;

    // 3. Audio-only PlayerActions omits KeepScreenOn; Background playback preserves Anki grade safety; Blackout consumes wake key
    let sock_path = std::env::temp_dir().join(format!(
        "gnosis_rev2_sec14_15_guard_{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let rec_srv = Arc::clone(&recorded);
    let srv = std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
            let Ok(mut writer) = conn.try_clone() else {
                continue;
            };
            let mut reader = BufReader::new(conn);
            let mut line = String::new();
            let mut stop_srv = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim().to_string();
                        if trimmed == "__stop_mock__" {
                            stop_srv = true;
                            break;
                        }
                        if trimmed.contains("\"quit\"") {
                            stop_srv = true;
                        }
                        rec_srv.lock().unwrap().push(trimmed.clone());
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed) {
                            if let Some(rid) = v.get("request_id").and_then(|r| r.as_u64()) {
                                let reply = format!(
                                    "{{\"data\":{},\"request_id\":{rid},\"error\":\"success\"}}\n",
                                    match rid {
                                        1 => "30.0",
                                        2 => "120.0",
                                        4 => "1.0",
                                        _ => "false",
                                    }
                                );
                                let _ = writer.write_all(reply.as_bytes());
                                let _ = writer.flush();
                                if rid >= 9 {
                                    break;
                                }
                                continue;
                            }
                        }
                        let _ = writer.write_all(b"{\"error\":\"success\"}\n");
                        let _ = writer.flush();
                        break;
                    }
                }
            }
            if stop_srv {
                break;
            }
        }
    });

    let child = Command::new("sh").args(["-c", "sleep 10"]).spawn().unwrap();
    app.activity = Activity::Media;
    app.media_lib.active = Some(ActiveMediaSession {
        entry: MediaEntry {
            title: "Podcast".into(),
            path: root.join("Audio/Pod.mp3"),
            kind: "Audio",
            size_bytes: 1024,
            transcript_path: None,
        },
        transcript: crate::transcript::TranscriptIndex::default(),
        cue_idx: 0,
        manual_transcript_browse: false,
    });
    app.media_lib.player.title = "Podcast".into();
    app.media_lib.player.attach_mock_ipc_for_test(child, sock_path.clone());
    app.media_lib.player.audio_only = true;
    app.media_lib.player.snapshot.running = true;
    app.media_lib.player.snapshot.vid_enabled = false;
    app.media_lib.player.snapshot.diag_state = PlaybackDiagState::Playing;

    // Audio-only PlayerActions omits KeepScreenOn and Back does NOT send vid=auto
    assert!(app.handle_action_deferred(AppAction::ToggleActions).ok);
    assert_eq!(app.overlay, Overlay::PlayerActions);
    let ao_items = app.player_actions_items();
    assert_eq!(ao_items[0].kind, PlayerActionKind::Speed);
    assert!(
        !ao_items.iter().any(|r| r.kind == PlayerActionKind::KeepScreenOn),
        "audio-only PlayerActions must omit unavailable KeepScreenOn"
    );
    recorded.lock().unwrap().clear();
    assert!(app.handle_action_deferred(AppAction::Back).ok);
    assert_eq!(app.overlay, Overlay::None);
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"vid\",\"auto\"")));

    // Blackout consumes seek/actions key without seeking or opening overlay
    app.enter_screen_off();
    assert_eq!(app.display_state, DisplayPowerState::ScreenOff);
    recorded.lock().unwrap().clear();
    let wake = app.handle_action_deferred(AppAction::NavRight);
    assert!(wake.message.contains("Woke"));
    assert_eq!(app.display_state, DisplayPowerState::Active);
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"seek\"")));

    // Background playback during AnkiReview must NOT intercept grading or Y CardActions
    app.backend.seed_synthetic_deck("PlayerBgSafety", 2).unwrap();
    let _ = app.refresh_current_card();
    app.handle_action_deferred(AppAction::SwitchActivity(Activity::AnkiReview));
    assert_eq!(app.activity, Activity::AnkiReview);
    assert!(app.media_lib.player.is_active(), "background audio continues");
    recorded.lock().unwrap().clear();
    let blocked_grade = app.handle_action_deferred(AppAction::Grade(StudyGrade::Good));
    assert!(!blocked_grade.ok, "AnkiReview unrevealed grade must still be blocked");
    assert!(!recorded.lock().unwrap().iter().any(|c| c.contains("\"seek\"")), "AnkiReview must not seek background player");
    app.handle_action_deferred(AppAction::ToggleActions);
    assert_eq!(app.overlay, Overlay::CardActions, "AnkiReview Y must open CardActions, not PlayerActions");
    app.handle_action_deferred(AppAction::Back);

    if let Ok(mut s) = UnixStream::connect(&sock_path) {
        let _ = s.write_all(b"__stop_mock__\n");
    }
    let _ = srv.join();
    app.media_lib.player.stop();
    let _ = std::fs::remove_file(&sock_path);
    let _ = app.close();

    // 4. Compact & portrait rendering of PlayerActions and Help (320x240 through 480x800 portrait & 1024x768)
    for (w, h) in [(320, 240), (480, 320), (480, 800), (640, 480), (1024, 768)] {
        let c = Box::new(DeterministicClock::new(1_770_000_000, 100));
        let mut rapp = StudyApp::open_with_size(root, c, w, h).unwrap();
        rapp.text_scale = TextScale::Large;
        rapp.activity = Activity::YouTube;
        rapp.youtube.player.title = "Compact Render Test".into();
        rapp.youtube.player.audio_only = false;
        rapp.youtube.player.snapshot.running = true;
        rapp.youtube.player.snapshot.time_pos_secs = 75.0;
        rapp.youtube.player.snapshot.duration_secs = 600.0;
        rapp.youtube.player.snapshot.speed = 1.25;
        rapp.overlay = Overlay::PlayerActions;
        rapp.overlay_idx = 0;
        rapp.render_frame();
        rapp.overlay_idx = rapp.player_actions_items().len().saturating_sub(1);
        rapp.render_frame();
        rapp.overlay = Overlay::Help;
        rapp.overlay_idx = 0;
        rapp.render_frame();
        let _ = rapp.close();
    }

    dir.cleanup().unwrap();
}
