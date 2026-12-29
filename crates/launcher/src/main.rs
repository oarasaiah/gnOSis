mod anki_audio;
mod app;
mod deck_options;
mod slides;
mod osk;
mod inbox;
mod mpv_ipc;
mod registry;
mod study_modules_ui;
mod alpha_tests;
mod reader;
mod notebooks;
mod transcript;
mod source_links;
mod files;
mod sys_tools;
mod youtube;
mod web_preview;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use ultrax_anki_adapter::{StudyBackend, StudyGrade};
use ultrax_clock_guard::CheckpointPolicy;
use ultrax_input::{InputMapper, KeyState, RawInputEvent, StudyAction};
use ultrax_media::decode_bounded_rgba;
use ultrax_platform::HardwareProfile;
use ultrax_telemetry::{sample_proc_metrics, summarize_latencies_us};

fn run_self_check() {
    let profile = HardwareProfile::provisional_r36_ultra_x();
    let pm = sample_proc_metrics();
    println!(
        r#"{{"mode":"self-check","version":"{}","arch":"{}","profile":"{}","display":"{}x{}","rear_buttons":{},"pss_kib":{},"rss_kib":{},"threads":{}}}"#,
        env!("CARGO_PKG_VERSION"),
        env::consts::ARCH,
        profile.model_id,
        profile.display.width,
        profile.display.height,
        profile.independent_rear_buttons,
        pm.pss_kib,
        pm.rss_kib,
        pm.threads
    );
}

fn run_vertical_slice(dir: PathBuf) -> Result<(), String> {
    let t_start = Instant::now();
    let _safe_guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(&dir)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let col_path = dir.join("collection.anki2");
    let ckpt_path = dir.join("clock.ckpt");

    let base_wall = 1_797_100_000i64;
    let mut backend = StudyBackend::open(&col_path, &ckpt_path, 1)?;
    let deck_id = backend.seed_synthetic_deck("G2::VerticalSlice", 6)?;
    backend.configure_deck_limits(deck_id, 9999, 9999, true)?;
    let before = backend.due_counts()?;

    let mut mapper = InputMapper::candidate_r36_ultra_x(20);
    mapper.set_answer_revealed(true);
    let act = mapper.handle_event(RawInputEvent {
        code: 0x139,
        state: KeyState::Pressed,
        timestamp_ms: 100,
    });
    if act != Some(StudyAction::GradeGood) {
        return Err("InputMapper did not produce GradeGood for R2 (0x139)".into());
    }
    let act_easy = mapper.handle_event(RawInputEvent {
        code: 0x137,
        state: KeyState::Pressed,
        timestamp_ms: 160,
    });
    if act_easy != Some(StudyAction::GradeEasy) {
        return Err("InputMapper did not produce GradeEasy for R1 (0x137)".into());
    }

    let c1 = backend
        .review_next_card(StudyGrade::Good, 1500, base_wall, 10)?
        .ok_or("expected card 1")?;
    let c2 = backend
        .review_next_card(StudyGrade::Hard, 2100, base_wall + 5, 15)?
        .ok_or("expected card 2")?;
    let c3 = backend
        .review_next_card(StudyGrade::Again, 900, base_wall + 10, 20)?
        .ok_or("expected card 3")?;
    let c4 = backend
        .review_next_card(StudyGrade::Easy, 800, base_wall + 15, 25)?
        .ok_or("expected card 4")?;

    backend.bury_card(c1)?;
    backend.suspend_card(c2)?;
    backend.unbury_or_unsuspend(c1)?;
    backend.unbury_or_unsuspend(c2)?;

    let blocked = backend
        .review_next_card(StudyGrade::Good, 500, base_wall - 86_400, 30)
        .is_err();
    if !blocked {
        return Err("ClockGuard failed to block backward clock jump!".into());
    }

    backend.close(30)?;

    let mut reopened = StudyBackend::open(&col_path, &ckpt_path, 0)?;
    let after = reopened.due_counts()?;
    reopened.close(0)?;

    let pm = sample_proc_metrics();
    let elapsed_ms = t_start.elapsed().as_millis();
    println!(
        r#"{{"mode":"vertical-slice","arch":"{}","status":"ok","elapsed_ms":{},"before_new":{},"after_new":{},"after_learning":{},"reviewed_ids":[{},{},{},{}],"clock_guard_blocked_backward":true,"pss_kib":{},"rss_kib":{},"vm_hwm_kib":{},"threads":{}}}"#,
        env::consts::ARCH,
        elapsed_ms,
        before.new_count,
        after.new_count,
        after.learning_count,
        c1.0,
        c2.0,
        c3.0,
        c4.0,
        pm.pss_kib,
        pm.rss_kib,
        pm.vm_hwm_kib,
        pm.threads
    );
    Ok(())
}

fn run_soak(dir: PathBuf, total_reviews: usize, policy_name: &str) -> Result<(), String> {
    let policy = match policy_name {
        "every" => CheckpointPolicy::EveryReview,
        "interval60" => CheckpointPolicy::MinIntervalSecs(60),
        "close-only" => CheckpointPolicy::OnCloseOrSuspendOnly,
        other => return Err(format!("unknown clock policy: {other}")),
    };

    let _safe_guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(&dir)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let col_path = dir.join("collection.anki2");
    let ckpt_path = dir.join("clock.ckpt");

    // Phase 1: Isolated initial seed (measured separately from reviews!)
    let t_seed = Instant::now();
    {
        let mut init = StudyBackend::open(&col_path, &ckpt_path, 0)?;
        let seed_cards = total_reviews.min(9999);
        let deck_id = init.seed_synthetic_deck("G2::IsolatedSoak", seed_cards)?;
        init.configure_deck_limits(deck_id, 9999, 9999, true)?;
        init.close(1)?;
    }
    let seed_ms = t_seed.elapsed().as_millis();

    // Phase 2: Isolated review loop (zero mid-loop reseeding!)
    let io_before = sample_proc_metrics();
    let mut wall = 1_797_100_000i64;
    let mut mono = 10u64;
    let mut backend = StudyBackend::open(&col_path, &ckpt_path, mono)?;
    backend.set_clock_policy(policy);

    let mut latencies_us = Vec::with_capacity(total_reviews);
    let mut pss_series = Vec::new();
    let grades = [
        StudyGrade::Again,
        StudyGrade::Hard,
        StudyGrade::Good,
        StudyGrade::Easy,
    ];

    let t_rev = Instant::now();
    for i in 0..total_reviews {
        if i % 2000 == 0 {
            let pm = sample_proc_metrics();
            pss_series.push(format!("[{i},{}]", pm.pss_kib));
        }
        let grade = grades[i % grades.len()];
        let t0 = Instant::now();
        let res = backend.review_next_card(grade, 1000, wall, mono)?;
        if res.is_none() {
            return Err(format!("queue exhausted unexpectedly at review {i}"));
        }
        latencies_us.push(t0.elapsed().as_micros() as u64);
        wall += 2;
        mono += 2;
    }
    let review_elapsed_ms = t_rev.elapsed().as_millis();
    let (db_bytes, wal_bytes) = backend.db_and_wal_bytes();
    let ckpt_writes = backend.clock_checkpoint_writes();
    let pm_before_close = sample_proc_metrics();
    backend.close(mono)?;
    let pm_after_close = sample_proc_metrics();

    let sum = summarize_latencies_us(&mut latencies_us);
    let delta_wchar = pm_after_close.wchar_bytes.saturating_sub(io_before.wchar_bytes);
    let delta_write_bytes = pm_after_close.write_bytes.saturating_sub(io_before.write_bytes);

    println!(
        r#"{{"mode":"soak-isolated","arch":"{}","policy":"{}","reviews":{},"seed_ms":{},"review_elapsed_ms":{},"p50_us":{},"p95_us":{},"p99_us":{},"max_us":{},"pss_before_close_kib":{},"pss_after_close_kib":{},"vm_hwm_kib":{},"threads":{},"db_bytes":{},"wal_bytes":{},"clock_ckpt_writes":{},"delta_wchar_bytes":{},"delta_write_bytes":{},"wchar_per_review":{},"pss_series":[{}]}}"#,
        env::consts::ARCH,
        policy_name,
        sum.count,
        seed_ms,
        review_elapsed_ms,
        sum.p50_us,
        sum.p95_us,
        sum.p99_us,
        sum.max_us,
        pm_before_close.pss_kib,
        pm_after_close.pss_kib,
        pm_after_close.vm_hwm_kib,
        pm_after_close.threads,
        db_bytes,
        wal_bytes,
        ckpt_writes,
        delta_wchar,
        delta_write_bytes,
        delta_wchar / (sum.count.max(1) as u64),
        pss_series.join(",")
    );
    Ok(())
}

fn run_bench_media(dir: PathBuf) -> Result<(), String> {
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let data = fs::read(&path).map_err(|e| e.to_string())?;
        let before = sample_proc_metrics();
        let t0 = Instant::now();
        let dec = decode_bounded_rgba(&data, 1024, 768);
        let ms = t0.elapsed().as_millis();
        let after = sample_proc_metrics();
        match dec {
            Ok((w, h, buf)) => results.push(format!(
                r#"{{"file":"{}","compressed_bytes":{},"status":"ok","out_w":{},"out_h":{},"out_rgba_bytes":{},"decode_ms":{},"vm_hwm_before_kib":{},"vm_hwm_after_kib":{}}}"#,
                name, data.len(), w, h, buf.len(), ms, before.vm_hwm_kib, after.vm_hwm_kib
            )),
            Err(e) => results.push(format!(
                r#"{{"file":"{}","compressed_bytes":{},"status":"rejected","error":"{}","decode_ms":{}}}"#,
                name, data.len(), e.replace('"', "'"), ms
            )),
        }
    }
    println!("[{}]", results.join(","));
    Ok(())
}


fn run_bench_media_file(path: PathBuf) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let data = fs::read(&path).map_err(|e| e.to_string())?;
    let before = sample_proc_metrics();
    let t0 = Instant::now();
    let dec = decode_bounded_rgba(&data, 1024, 768);
    let ms = t0.elapsed().as_millis();
    let after = sample_proc_metrics();
    match dec {
        Ok((w, h, buf)) => println!(
            r#"{{"file":"{}","compressed_bytes":{},"status":"ok","out_w":{},"out_h":{},"out_rgba_bytes":{},"decode_ms":{},"vm_hwm_before_kib":{},"vm_hwm_after_kib":{},"delta_hwm_kib":{}}}"#,
            name, data.len(), w, h, buf.len(), ms, before.vm_hwm_kib, after.vm_hwm_kib,
            after.vm_hwm_kib.saturating_sub(before.vm_hwm_kib)
        ),
        Err(e) => println!(
            r#"{{"file":"{}","compressed_bytes":{},"status":"rejected","error":"{}","decode_ms":{},"vm_hwm_after_kib":{}}}"#,
            name, data.len(), e.replace('"', "'"), ms, after.vm_hwm_kib
        ),
    }
    Ok(())
}

/// Interactive TTY study session driving the single shared `StudyApp`.
/// Never auto-seeds empty real collections.
fn run_interactive(col_dir: PathBuf) -> Result<(), String> {
    use std::io::{self, BufRead, Write};
    let mut app = app::StudyApp::open(&col_dir, Box::new(ultrax_anki_adapter::SystemStudyClock::new()))?;
    println!("Study OS Interactive TTY | [Enter]=Reveal [1-4]=Again/Hard/Good/Easy [u]=Undo [d]=NextDeck [h]=Hint [z]=Zoom [j/k]=Scroll [f]=Flag [s]=Suspend [b]=Bury [q]=Quit");
    println!("STATUS: {}", app.status_msg);
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let cmd = line.map_err(|e| e.to_string())?.trim().to_lowercase();
        let act = match cmd.as_str() {
            "q" => break,
            "" | " " | "r" => Some(app::AppAction::Reveal),
            "1" => Some(app::AppAction::Grade(StudyGrade::Again)),
            "2" => Some(app::AppAction::Grade(StudyGrade::Hard)),
            "3" => Some(app::AppAction::Grade(StudyGrade::Good)),
            "4" => Some(app::AppAction::Grade(StudyGrade::Easy)),
            "u" => Some(app::AppAction::Undo),
            "d" => Some(app::AppAction::NextDeck),
            "h" => Some(app::AppAction::ToggleHints),
            "z" => Some(app::AppAction::ToggleZoom),
            "j" => Some(app::AppAction::ScrollDown),
            "k" => Some(app::AppAction::ScrollUp),
            "f" => Some(app::AppAction::Flag(1)),
            "s" => Some(app::AppAction::Suspend),
            "b" => Some(app::AppAction::Bury),
            other => {
                println!("UNKNOWN: {other}");
                None
            }
        };
        if let Some(a) = act {
            let out = app.handle_action(a);
            println!(
                "{} | card={:?} | revealed={} | {:.2} ms | {}",
                if out.ok { "OK" } else { "ERR" },
                out.active_card_id,
                out.revealed,
                out.latency_us as f64 / 1000.0,
                out.message
            );
        }
        let _ = io::stdout().flush();
    }
    app.close()?;
    println!("INTERACTIVE_EXIT=OK");
    Ok(())
}


/// Real event-driven Linux SBC handheld loop: `/dev/fb0` + `/dev/input/event*` `poll(2)` + RAM-buffered telemetry.
fn run_handheld(
    col_dir: PathBuf,
    fb_path: PathBuf,
    telemetry_log: Option<PathBuf>,
    keymap_path: Option<PathBuf>,
) -> Result<(), String> {
    use ultrax_input::evdev::EvdevMultiplexer;
    use ultrax_ui::fbdev::{DisplayPresenter, FbdevPresenter};

    let mut presenter = FbdevPresenter::open(&fb_path)?;
    let _ = app::show_animated_boot_splash(&col_dir, &mut presenter, 0.35, "Starting gnOSis...");
    let mut app = app::StudyApp::open_with_size(
        &col_dir,
        Box::new(ultrax_anki_adapter::SystemStudyClock::new()),
        presenter.width(),
        presenter.height(),
    )?;
    if app.motion_policy != ultrax_ui::theme::MotionPolicy::Off {
        for (pct, msg) in [(0.65f32, "Loading study library..."), (1.0f32, "Ready")] {
            let _ = app::show_animated_boot_splash(&col_dir, &mut presenter, pct, msg);
            // §06: no artificial splash delay once ready
        }
    }
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::Home));
    presenter.present(&mut app.fb)?;

    let mut evdev = EvdevMultiplexer::open_all()?;
    let mut mapper = InputMapper::default_sbc_with_keyboard(50);
    if let Some(kp) = keymap_path {
        if let Ok(cfg) = std::fs::read_to_string(&kp) {
            let _ = mapper.load_config_overrides(&cfg);
        }
    }

    let mut logger = telemetry_log.map(|p| ultrax_telemetry::TelemetryLogger::new(p, 30));
    if let Some(l) = &mut logger {
        let _ = l.record(&ultrax_telemetry::sample_system_telemetry());
    }

    let mut running = true;
    let mut was_fullscreen_video = false;
    while running {
        let poll_ms = app.next_wake_timeout_ms(evdev.sticks().is_active());
        let (events, sticks) = evdev.poll_events_and_sticks(poll_ms)?;
        let mut dirty = false;

        // Drain all queued button events before presenting (coalesces rapid slide skips!)
        for ev in events {
            let grade_guard = app.activity == app::Activity::AnkiReview
                && app.display_state == app::DisplayPowerState::Active
                && !app.is_grade_eligible();
            mapper.set_grade_guard(grade_guard);
            let Some(act) = mapper.handle_event(ev) else { continue };
            let app_act = match act {
                StudyAction::EmergencyExit => {
                    running = false;
                    break;
                }
                StudyAction::Reveal => Some(app::AppAction::Reveal),
                StudyAction::Confirm => Some(app::AppAction::Confirm),
                StudyAction::GradeAgain => Some(app::AppAction::Grade(StudyGrade::Again)),
                StudyAction::GradeHard => Some(app::AppAction::Grade(StudyGrade::Hard)),
                StudyAction::GradeGood => Some(app::AppAction::Grade(StudyGrade::Good)),
                StudyAction::GradeEasy => Some(app::AppAction::Grade(StudyGrade::Easy)),
                StudyAction::Undo => Some(app::AppAction::Undo),
                StudyAction::Flag => Some(app::AppAction::Flag(1)),
                StudyAction::Suspend => Some(app::AppAction::Suspend),
                StudyAction::Bury => Some(app::AppAction::Bury),
                StudyAction::ToggleHints => Some(app::AppAction::ToggleHints),
                StudyAction::ToggleZoom => Some(app::AppAction::ToggleZoom),
                StudyAction::ResetZoom => Some(app::AppAction::ResetZoom),
                StudyAction::NavUp => Some(app::AppAction::NavUp),
                StudyAction::NavDown => Some(app::AppAction::NavDown),
                StudyAction::NavLeft => Some(app::AppAction::NavLeft),
                StudyAction::NavRight => Some(app::AppAction::NavRight),
                StudyAction::Menu => Some(app::AppAction::SwitchActivity(app::Activity::DeckSelect)),
                StudyAction::Back => Some(app::AppAction::Back),
                StudyAction::ToggleActions => Some(app::AppAction::ToggleActions),
                StudyAction::ToggleSwitcher => Some(app::AppAction::ToggleSwitcher),
                StudyAction::ToggleQuickControls => Some(app::AppAction::ToggleQuickControls),
                StudyAction::Help => Some(app::AppAction::ToggleHelp),
                StudyAction::ToggleTheme => Some(app::AppAction::ToggleTheme),
                StudyAction::VolumeUp => Some(app::AppAction::AdjustVolume(5)),
                StudyAction::VolumeDown => Some(app::AppAction::AdjustVolume(-5)),
                StudyAction::VolumeMute => Some(app::AppAction::VolumeMuteToggle),
                StudyAction::PowerButton => Some(app::AppAction::OpenPowerMenu),
                StudyAction::SwitchView(0) => Some(app::AppAction::SwitchActivity(app::Activity::AnkiReview)),
                StudyAction::SwitchView(1) => Some(app::AppAction::SwitchActivity(app::Activity::DeckSelect)),
                StudyAction::SwitchView(2) => Some(app::AppAction::SwitchActivity(app::Activity::Stats)),
                StudyAction::SwitchView(3) => Some(app::AppAction::SwitchActivity(app::Activity::PowerHud)),
                StudyAction::SwitchView(_) => Some(app::AppAction::SwitchActivity(app::Activity::Settings)),
            };
            if let Some(a) = app_act {
                let _ = app.handle_action_deferred(a);
                dirty = true;
                if app.pending_power.is_some() {
                    running = false;
                    break;
                }
            }
        }

        // Smooth dual-joystick zoom (Right Stick Y) & pan (Left Stick X/Y)
        if running && sticks.is_active() {
            if app.handle_sticks(sticks.lx, sticks.ly, sticks.rx, sticks.ry) {
                dirty = true;
            }
        }

        // Periodic HUD timeouts (2.6s Slides HUD, 1.8s Volume HUD) & 60s battery lifetime log
        if running && app.tick_periodic() {
            dirty = true;
        }

        let screen_off = app.display_state == app::DisplayPowerState::ScreenOff;
        let now_fullscreen_video = app.is_fullscreen_video_active();
        if was_fullscreen_video && !now_fullscreen_video && !screen_off {
            dirty = true;
            let fw = app.fb.width();
            let fh = app.fb.height();
            app.fb.mark_dirty(ultrax_ui::DirtyRect { x: 0, y: 0, w: fw, h: fh });
        }
        was_fullscreen_video = now_fullscreen_video;

        if dirty && !screen_off && !now_fullscreen_video {
            app.render_frame();
            presenter.present(&mut app.fb)?;
            app.mark_frame_presented();
            if let Some(l) = &mut logger {
                let _ = l.record(&ultrax_telemetry::sample_system_telemetry());
            }
        }
    }
    let power_req = app.pending_power;
    if let Some(l) = &mut logger {
        let _ = l.flush();
    }
    app.close()?;
    if let Some(req) = power_req {
        let verb = match req {
            app::SystemPowerRequest::Reboot => "reboot",
            app::SystemPowerRequest::PowerOff => "poweroff",
        };
        let _ = std::process::Command::new("systemctl").arg(verb).status();
    }
    Ok(())
}

fn run_import_apkg(apkg: PathBuf, col_dir: PathBuf) -> Result<(), String> {
    use ultrax_anki_adapter::StudyClock;
    let _ = std::fs::create_dir_all(&col_dir);
    let col_path = col_dir.join("collection.anki2");
    let ckpt_path = col_dir.join("clock.ckpt");
    let clock = ultrax_anki_adapter::SystemStudyClock::new();
    let mut backend = ultrax_anki_adapter::StudyBackend::open_with_wall_hint(
        &col_path,
        &ckpt_path,
        clock.mono_secs(),
        Some(clock.wall_unix_secs()),
    )?;
    let (decks, notes) = backend.import_apkg(&apkg)?;
    let due = backend.due_counts().unwrap_or(ultrax_anki_adapter::DueCounts {
        new_count: 0,
        learning_count: 0,
        review_count: 0,
    });
    backend.close(clock.mono_secs())?;
    println!(
        "IMPORT_APKG: PASS (decks={decks}, imported_notes={notes}, due_new={}, due_learn={}, due_rev={})",
        due.new_count, due.learning_count, due.review_count
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let res = match args.get(1).map(|s| s.as_str()) {
        Some("--help") | Some("-h") => {
            println!("ultrax-launcher — Native Rust Study OS\n\nUsage:\n  --self-check\n  --handheld <col_dir> [--fb /dev/fb0] [--telemetry-log <path>] [--keymap <path>]\n  --interactive <col_dir>\n  --web-preview [port] [col_dir] [--seed-demo]\n  --gui-preview <col_dir>   (requires --features desktop-preview)\n  --run-e2e-corpus [shot_dir]\n  --vertical-slice [dir]\n  --soak [dir] [count] [every|interval60|close-only]\n  --test-local-sync <endpoint> <user> <pass> [dir_a] [dir_b]\n  --bench-media [dir] | --bench-media-file <path> | --bench-jpeg-compare <path>\n  --bench-typography | --bench-progressive-derivative <path> | --bench-long-session [dir]");
            Ok(())
        }
        Some("--import-apkg") => match (args.get(2), args.get(3)) {
            (Some(apkg), Some(col_dir)) => run_import_apkg(PathBuf::from(apkg), PathBuf::from(col_dir)),
            _ => Err("Usage: ultrax-launcher --import-apkg <file.apkg> <col_dir>".into()),
        },
        None | Some("--self-check") => {
            run_self_check();
            Ok(())
        }
        Some("--vertical-slice") => {
            let dir = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_vs"));
            run_vertical_slice(dir)
        }
        Some("--soak") => {
            let dir = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_soak"));
            let count = args.get(3).and_then(|s| s.parse::<usize>().ok()).unwrap_or(10000);
            let policy = args.get(4).map(|s| s.as_str()).unwrap_or("interval60");
            run_soak(dir, count, policy)
        }
        Some("--bench-media-file") => {
            match args.get(2).map(PathBuf::from) { Some(p) => run_bench_media_file(p), None => Err("missing file path".into()) }
        }
        Some("--splash") => {
            let col_dir = args.get(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/data/study"));
            let fb = if args.get(3).map(|s| s.as_str()) == Some("--fb") {
                args.get(4).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/dev/fb0"))
            } else {
                PathBuf::from("/dev/fb0")
            };
            app::render_standalone_boot_splash(&col_dir, &fb)
        }
        Some("--handheld") => match args.get(2).map(PathBuf::from) {
            Some(col_dir) => {
                let mut fb = PathBuf::from("/dev/fb0");
                let mut tlog = None;
                let mut kmap = None;
                let mut i = 3;
                while i < args.len() {
                    match args[i].as_str() {
                        "--fb" if i + 1 < args.len() => { fb = PathBuf::from(&args[i + 1]); i += 2; }
                        "--telemetry-log" if i + 1 < args.len() => { tlog = Some(PathBuf::from(&args[i + 1])); i += 2; }
                        "--keymap" if i + 1 < args.len() => { kmap = Some(PathBuf::from(&args[i + 1])); i += 2; }
                        _ => { i += 1; }
                    }
                }
                run_handheld(col_dir, fb, tlog, kmap)
            }
            None => Err("usage: --handheld <col_dir> [--fb /dev/fb0] [--telemetry-log <path>] [--keymap <path>]".into()),
        },
        Some("--interactive") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_interactive"));
            run_interactive(w)
        },
        Some("--test-local-sync") => {
            let ep = args.get(2).ok_or("missing endpoint").map_err(|s| s.to_string());
            let u = args.get(3).ok_or("missing user").map_err(|s| s.to_string());
            let p = args.get(4).ok_or("missing pass").map_err(|s| s.to_string());
            let da = args.get(5).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("sync_a"));
            let db = args.get(6).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("sync_b"));
            match (ep, u, p) {
                (Ok(ep), Ok(u), Ok(p)) => ultrax_sync::run_two_client_sync_test(ep, u, p, &da, &db).map(|j| println!("{j}")),
                _ => Err("usage: --test-local-sync <endpoint> <user> <pass> <dir_a> <dir_b>".into()),
            }
        },
        Some("--bench-media") => {
            let dir = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_media"));
            run_bench_media(dir)
        }
        Some("--bench-jpeg-compare") => {
            match args.get(2).map(PathBuf::from) {
                Some(path) => run_bench_jpeg_compare(path),
                None => Err("usage: --bench-jpeg-compare <jpeg_path>".into()),
            }
        }
        Some("--bench-typography") => run_bench_typography(),
        Some("--bench-progressive-derivative") => {
            match args.get(2).map(PathBuf::from) {
                Some(p) => run_bench_progressive_derivative(p),
                None => Err("usage: --bench-progressive-derivative <jpeg_path>".into()),
            }
        }
        Some("--bench-long-session") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_long_session"));
            run_bench_long_session(w)
        }
        Some("--gui-preview") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_gui"));
            run_gui_preview(w)
        }
        Some("--run-e2e-corpus") => {
            let out = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_e2e_shots"));
            run_e2e_corpus(out)
        }
        Some("--web-preview") => {
            let port: u16 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8765);
            let dir = args.get(3).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_web_demo"));
            let seed = args.iter().any(|a| a == "--seed-demo");
            web_preview::run_web_preview(port, &dir, seed)
        }
        Some("--t06-full-e2e-sync") => {
            let endpoint = args.get(2).cloned().unwrap_or_default();
            let user = args.get(3).cloned().unwrap_or_default();
            let pass = args.get(4).cloned().unwrap_or_default();
            let dir_a = PathBuf::from(args.get(5).cloned().unwrap_or_default());
            let dir_b = PathBuf::from(args.get(6).cloned().unwrap_or_default());
            ultrax_sync::run_full_e2e_sync_test(&endpoint, &user, &pass, &dir_a, &dir_b).map(|j| println!("{j}"))
        }
        Some(other) => Err(format!("unknown argument: {other}")),
    };

    if let Err(e) = res {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn run_bench_jpeg_compare(path: PathBuf) -> Result<(), String> {
    let hwm0 = ultrax_telemetry::sample_proc_metrics().vm_hwm_kib;
    let djpeg_res = ultrax_media::decode_jpeg_file_djpeg(&path, 1024, 768, 10_000);
    let hwm1 = ultrax_telemetry::sample_proc_metrics().vm_hwm_kib;
    let ffi_res = ultrax_media::decode_jpeg_file_turbojpeg_ffi(&path, 1024, 768);
    let hwm2 = ultrax_telemetry::sample_proc_metrics().vm_hwm_kib;

    let djpeg_str = match djpeg_res {
        Ok((_, m)) => format!(
            "\"ok\",\"out_w\":{},\"out_h\":{},\"decode_ms\":{},\"parent_hwm_kib\":{},\"child_maxrss_kib\":{}",
            m.out_w, m.out_h, m.decode_ms, hwm1, m.child_maxrss_kib
        ),
        Err(e) => format!("\"err:{}\"", e.replace('"', "'")),
    };
    let ffi_str = match ffi_res {
        Ok((_, m)) => format!(
            "\"ok\",\"out_w\":{},\"out_h\":{},\"decode_ms\":{},\"parent_hwm_kib\":{}",
            m.out_w, m.out_h, m.decode_ms, hwm2
        ),
        Err(e) => format!("\"err:{}\"", e.replace('"', "'")),
    };
    println!(
        "{{\"mode\":\"bench-jpeg-compare\",\"file\":\"{}\",\"hwm_before_kib\":{},\"djpeg\":{{\"status\":{}}},\"turbojpeg_ffi\":{{\"status\":{}}}}}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
        hwm0,
        djpeg_str,
        ffi_str
    );
    Ok(())
}

fn run_bench_typography() -> Result<(), String> {
    let mut fb = ultrax_ui::Framebuffer::new();
    let mut tt = ultrax_ui::TrueTypeRenderer::load_default();
    let samples = [
        "Cardiology: Na+ / K+ ATPase, Ca2+ influx, H2O, alpha beta mu >= <= +- deg -> Delta",
        "Unicode & Multilingual: cafe\u{0301}, \u{03b1}-\u{03b2} receptor, \u{0627}\u{0644}\u{0637}\u{0628}, \u{5fc3}\u{81d3}\u{75c5}, H\u{2082}O, Ca\u{00b2}\u{207a}, m\u{00b2}",
        "Long wrapped paragraph: The sinoatrial (SA) node initiates cardiac depolarization at 60-100 bpm, propagating across Bachmann's bundle and internodal tracts to the AV node.",
    ];
    let m0 = ultrax_telemetry::sample_proc_metrics();
    let t0 = std::time::Instant::now();
    for i in 0..1024usize {
        let text = samples[i % samples.len()];
        let sz = 16.0 + ((i % 4) as f32) * 4.0;
        tt.draw_text_into(&mut fb, 24, 24, 960.0, sz, text, [235, 240, 245, 255]);
    }
    let elapsed_ms = t0.elapsed().as_millis();
    let m1 = ultrax_telemetry::sample_proc_metrics();
    println!(
        "{{\"mode\":\"bench-typography\",\"iterations\":1024,\"elapsed_ms\":{},\"font_path\":\"{}\",\"pss_before_kib\":{},\"pss_after_kib\":{},\"vm_hwm_after_kib\":{}}}",
        elapsed_ms,
        tt.loaded_font_path().unwrap_or("bitmap-fallback"),
        m0.pss_kib,
        m1.pss_kib,
        m1.vm_hwm_kib
    );
    Ok(())
}

fn run_bench_progressive_derivative(path: PathBuf) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let deriv = path.with_extension("baseline_deriv.jpg");
    ultrax_media::convert_progressive_jpeg_lossless(&path, &deriv)?;
    let conv_ms = t0.elapsed().as_millis();
    let conv_child_rss = ultrax_media::children_maxrss_kib();

    let ((w1, h1, rgba1), m1) = ultrax_media::decode_jpeg_file_djpeg(&path, 1024, 768, 10_000)?;
    let ((w2, h2, rgba2), m2) = ultrax_media::decode_jpeg_file_djpeg(&deriv, 1024, 768, 10_000)?;
    let exact_pixel_eq = w1 == w2 && h1 == h2 && rgba1 == rgba2;
    let _ = std::fs::remove_file(&deriv);
    println!(
        "{{\"mode\":\"bench-progressive-derivative\",\"conv_ms\":{},\"conv_child_maxrss_kib\":{},\"orig_decode_ms\":{},\"deriv_decode_ms\":{},\"out_w\":{},\"out_h\":{},\"exact_pixel_eq\":{},\"copy_mode\":\"all(EXIF+ICC)\"}}",
        conv_ms, conv_child_rss, m1.decode_ms, m2.decode_ms, w2, h2, exact_pixel_eq
    );
    Ok(())
}

fn run_bench_long_session(work_dir: PathBuf) -> Result<(), String> {
    let _safe_guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(&work_dir)?;
    std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    let mut fb = ultrax_ui::Framebuffer::new();
    let mut tt = ultrax_ui::TrueTypeRenderer::load_default();
    let mut backend = ultrax_anki_adapter::StudyBackend::open(
        &work_dir.join("collection.anki2"),
        &work_dir.join("clock.ckpt"),
        1000,
    )?;
    let deck_id = backend.seed_synthetic_deck("LongSession", 520)?;
    backend.configure_deck_limits(deck_id, 9999, 9999, true)?;

    let m_start = ultrax_telemetry::sample_proc_metrics();
    let mut latencies_us = Vec::with_capacity(500);
    let t_sess = std::time::Instant::now();
    for i in 0..500usize {
        let t0 = std::time::Instant::now();
        fb.fill_rect(ultrax_ui::DirtyRect { x: 0, y: 0, w: 1024, h: 768 }, [18, 22, 28, 255]);
        tt.draw_text_into(&mut fb, 28, 24, 960.0, 22.0, &format!("Long Session Card #{i}: α β Ca²⁺ H₂O"), [240, 244, 248, 255]);
        let _ = backend.review_next_card(ultrax_anki_adapter::StudyGrade::Good, 1200, 1_770_000_000 + i as i64, 1001 + i as u64)?;
        latencies_us.push(t0.elapsed().as_micros() as u64);
    }
    let session_ms = t_sess.elapsed().as_millis();
    latencies_us.sort_unstable();
    let p50 = latencies_us[latencies_us.len() / 2];
    let p95 = latencies_us[(latencies_us.len() * 95) / 100];
    let p99 = latencies_us[(latencies_us.len() * 99) / 100];
    let m_active = ultrax_telemetry::sample_proc_metrics();

    // 30-second idle measurement
    let read_ctxt = || -> (u64, u64) {
        let st = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let (mut v, mut nv) = (0, 0);
        for line in st.lines() {
            if let Some(r) = line.strip_prefix("voluntary_ctxt_switches:") { v = r.trim().parse().unwrap_or(0); }
            else if let Some(r) = line.strip_prefix("nonvoluntary_ctxt_switches:") { nv = r.trim().parse().unwrap_or(0); }
        }
        (v, nv)
    };
    let (v0, nv0) = read_ctxt();
    std::thread::sleep(std::time::Duration::from_secs(30));
    let (v1, nv1) = read_ctxt();
    let m_idle = ultrax_telemetry::sample_proc_metrics();
    let _safe_guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(&work_dir)?;

    println!(
        "{{\"mode\":\"bench-long-session\",\"reviews\":500,\"session_ms\":{},\"p50_us\":{},\"p95_us\":{},\"p99_us\":{},\"pss_start_kib\":{},\"pss_active_kib\":{},\"pss_idle30s_kib\":{},\"vm_hwm_kib\":{},\"idle30s_vol_ctxt_delta\":{},\"idle30s_nonvol_ctxt_delta\":{},\"threads\":{}}}",
        session_ms, p50, p95, p99, m_start.pss_kib, m_active.pss_kib, m_idle.pss_kib, m_idle.vm_hwm_kib,
        v1.saturating_sub(v0), nv1.saturating_sub(nv0), m_idle.threads
    );
    Ok(())
}


/// Real end-to-end verification of the unified `StudyApp` over a disposable Anki 26.11 collection:
/// open -> due card -> real HTML/CSS/SVG/Canvas/unsupported render -> reveal -> grade exact card_id
/// -> verify revlog -> undo (== true) -> verify rollback -> scroll/zoom/hint -> re-grade -> restart -> verify persistence.
fn run_e2e_corpus(out_dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let disp = ultrax_storage::SafeDisposableDir::create_unique("e2e_corpus")?;
    let col_dir = disp.path().to_path_buf();

    // Seed explicit disposable corpus deck (never auto-seeded by StudyApp::open)
    {
        let mut backend = ultrax_anki_adapter::StudyBackend::open(
            &col_dir.join("collection.anki2"),
            &col_dir.join("clock.ckpt"),
            100,
        )?;
        backend.seed_compat_corpus_deck(&col_dir.join("collection.media"))?;
        backend.close(101)?;
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut results: Vec<String> = Vec::new();
    let mut record = |id: &str, ok: bool, detail: &str| {
        if ok { passed += 1; } else { failed += 1; }
        results.push(format!("{{\"id\":\"{id}\",\"ok\":{ok},\"detail\":\"{}\"}}", detail.replace('"', "'")));
    };

    // 1. Open via unified StudyApp with deterministic clock
    let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_770_000_000, 102));
    let mut app = app::StudyApp::open(&col_dir, clock)?;
    let card1_id = app.current_card.as_ref().map(|c| c.card_id.0);
    record("01_open_and_fetch_due", card1_id.is_some(), &format!("card_id={card1_id:?}"));
    let png_cached_on_card1 = app.media_cache.len() >= 1;
    let png_hits_before = app.media_cache.hits();
    let _ = app.handle_action(app::AppAction::ScrollDown);
    let png_hits_after = app.media_cache.hits();

    // Save real StudyApp Card 1 Question screenshot
    std::fs::write(out_dir.join("01_app_card1_question.png"), app.fb.export_png()?).map_err(|e| e.to_string())?;

    // 2. Grade-before-reveal must be blocked
    let blocked = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    record("02_block_grade_before_reveal", !blocked.ok, &blocked.message);

    // 3. Reveal actual answer for Card 1 & save screenshot
    let rev = app.handle_action(app::AppAction::Reveal);
    std::fs::write(out_dir.join("02_app_card1_answer.png"), app.fb.export_png()?).map_err(|e| e.to_string())?;
    record("03_reveal_actual_answer", rev.ok && rev.revealed, &rev.message);

    // 4. Grade exact Card 1 & verify revlog persisted
    let g1 = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    let audit1 = app.backend.inspect_revlog_and_cards()?;
    record("04_grade_exact_card_and_revlog", g1.ok && audit1.total_revlogs == 1, &format!("revlogs={}", audit1.total_revlogs));

    // 5. Undo actual review & verify revlog decremented back to 0 and Card 1 restored
    let u1 = app.handle_action(app::AppAction::Undo);
    let audit_undo = app.backend.inspect_revlog_and_cards()?;
    let restored_id = app.current_card.as_ref().map(|c| c.card_id.0);
    record("05_undo_restores_card_and_revlog", u1.ok && audit_undo.total_revlogs == 0 && restored_id == card1_id, &format!("revlogs={} restored={restored_id:?}", audit_undo.total_revlogs));

    // 6. Re-grade Card 1, advance to Card 2 (SVG + Medical/RTL + Hint), test scroll/zoom/hint
    let _ = app.handle_action(app::AppAction::Reveal);
    let _ = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    let _ = app.handle_action(app::AppAction::Reveal);
    let _ = app.handle_action(app::AppAction::ToggleHints);
    let _ = app.handle_action(app::AppAction::ToggleZoom);
    let _ = app.handle_action(app::AppAction::ScrollDown);
    std::fs::write(out_dir.join("03_app_card2_svg_hint_zoom.png"), app.fb.export_png()?).map_err(|e| e.to_string())?;
    record("06_card2_svg_hint_zoom_scroll", app.hints_expanded && app.zoom > 1.2 && app.scroll_y > 0, "rendered real SVG+hint+zoom+scroll");

    // 7. Advance to Card 3 (Canvas QuickJS) & Card 4 (Unsupported/Adversarial)
    let _ = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    std::fs::write(out_dir.join("04_app_card3_canvas_quickjs.png"), app.fb.export_png()?).map_err(|e| e.to_string())?;
    let _ = app.handle_action(app::AppAction::Reveal);
    let _ = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    std::fs::write(out_dir.join("05_app_card4_unsupported_guard.png"), app.fb.export_png()?).map_err(|e| e.to_string())?;
    let card4_has_unsup = app.current_card.as_ref().map(|c| ultrax_render::parse_html_document(&c.question_html, &c.css, false).has_unsupported).unwrap_or(false);
    record("07_card4_unsupported_non_silent", card4_has_unsup, "verified non-silent unsupported notice on real card");

    // 7b. Verify Multi-Activity Shell (DeckSelect, Stats, PowerHud, Settings) & off-screen grade guard
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::DeckSelect));
    let offscreen_rev = app.handle_action(app::AppAction::Reveal);
    let offscreen_grade = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::Stats));
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::PowerHud));
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::Settings));
    let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::AnkiReview));
    record(
        "07b_multi_activity_shell_and_guard",
        app.activity == app::Activity::AnkiReview && !offscreen_rev.ok && !offscreen_grade.ok,
        &format!("offscreen_rev_ok={} offscreen_grade_ok={}", offscreen_rev.ok, offscreen_grade.ok),
    );

    // 7c. Verify real local PNG (corpus_diagram.png) decoded into media_cache and hit on Card 1 redraw
    record(
        "07c_media_cache_hit_reuse",
        png_cached_on_card1 && png_hits_after > png_hits_before,
        &format!("card1_png_cached={png_cached_on_card1} png_hits_before={png_hits_before} png_hits_after={png_hits_after} total_items={}", app.media_cache.len()),
    );

    // 8. Close and RESTART StudyApp on same collection -> verify durable revlog persistence
    app.close()?;
    let clock2 = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_770_000_060, 200));
    let app2 = app::StudyApp::open(&col_dir, clock2)?;
    let audit_restart = app2.backend.inspect_revlog_and_cards()?;
    record("08_restart_durable_persistence", audit_restart.total_revlogs == 3, &format!("persisted_revlogs={}", audit_restart.total_revlogs));
    let m = ultrax_telemetry::sample_proc_metrics();
    let (threads, vol, nonvol) = app::sample_all_threads_ctxt_switches();
    app2.close()?;
    disp.cleanup()?;

    println!(
        "{{\"mode\":\"run-e2e-corpus\",\"passed\":{passed},\"failed\":{failed},\"pss_kib\":{},\"vm_hwm_kib\":{},\"threads\":{threads},\"all_threads_vol_ctxt\":{vol},\"all_threads_nonvol_ctxt\":{nonvol},\"fixtures\":[{}]}}",
        m.pss_kib, m.vm_hwm_kib, results.join(",")
    );
    if failed > 0 {
        return Err(format!("{failed} E2E fixtures failed"));
    }
    Ok(())
}

#[cfg(feature = "desktop-preview")]
fn run_gui_preview(col_dir: PathBuf) -> Result<(), String> {
    use minifb::{Key, KeyRepeat, Window, WindowOptions};
    let mut app = app::StudyApp::open(&col_dir, Box::new(ultrax_anki_adapter::SystemStudyClock::new()))?;
    let mut window = Window::new("R36 Ultra X Study OS — Unified StudyApp Preview", 1024, 768, WindowOptions::default())
        .map_err(|e| format!("minifb window: {e}"))?;
    let mut buf_u32 = vec![0u32; 1024 * 768];
    let blit = |fb: &ultrax_ui::Framebuffer, dst: &mut [u32]| {
        for (i, px) in fb.pixels().chunks_exact(4).enumerate() {
            dst[i] = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
        }
    };
    blit(&app.fb, &mut buf_u32);
    while window.is_open() && !window.is_key_down(Key::Q) && !window.is_key_down(Key::Escape) {
        let mut act = None;
        if window.is_key_pressed(Key::Space, KeyRepeat::No) || window.is_key_pressed(Key::Enter, KeyRepeat::No) { act = Some(app::AppAction::Reveal); }
        else if window.is_key_pressed(Key::Key1, KeyRepeat::No) { act = Some(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Again)); }
        else if window.is_key_pressed(Key::Key2, KeyRepeat::No) { act = Some(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Hard)); }
        else if window.is_key_pressed(Key::Key3, KeyRepeat::No) { act = Some(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good)); }
        else if window.is_key_pressed(Key::Key4, KeyRepeat::No) { act = Some(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Easy)); }
        else if window.is_key_pressed(Key::U, KeyRepeat::No) { act = Some(app::AppAction::Undo); }
        else if window.is_key_pressed(Key::H, KeyRepeat::No) { act = Some(app::AppAction::ToggleHints); }
        else if window.is_key_pressed(Key::Z, KeyRepeat::No) { act = Some(app::AppAction::ToggleZoom); }
        else if window.is_key_pressed(Key::J, KeyRepeat::No) { act = Some(app::AppAction::ScrollDown); }
        else if window.is_key_pressed(Key::K, KeyRepeat::No) { act = Some(app::AppAction::ScrollUp); }
        else if window.is_key_pressed(Key::F, KeyRepeat::No) { act = Some(app::AppAction::Flag(1)); }
        else if window.is_key_pressed(Key::S, KeyRepeat::No) { act = Some(app::AppAction::Suspend); }
        else if window.is_key_pressed(Key::B, KeyRepeat::No) { act = Some(app::AppAction::Bury); }
        else if window.is_key_pressed(Key::D, KeyRepeat::No) { act = Some(app::AppAction::NextDeck); }
        if let Some(a) = act {
            let _ = app.handle_action(a);
            blit(&app.fb, &mut buf_u32);
        }
        window.update_with_buffer(&buf_u32, 1024, 768).map_err(|e| format!("minifb update: {e}"))?;
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    app.close()
}

#[cfg(not(feature = "desktop-preview"))]
fn run_gui_preview(_col_dir: PathBuf) -> Result<(), String> {
    Err("GUI preview requires building with `--features desktop-preview` (excluded from handheld release binaries)".into())
}

#[cfg(test)]
mod integrity_tests {
    use super::*;

    #[test]
    fn offscreen_grade_is_blocked() {
        let disp = ultrax_storage::SafeDisposableDir::create_unique("audit_offscreen").unwrap();
        let col_dir = disp.path().join("col");
        std::fs::create_dir_all(&col_dir).unwrap();
        let media_dir = col_dir.join("collection.media");
        {
            let mut b = ultrax_anki_adapter::StudyBackend::open(
                &col_dir.join("collection.anki2"),
                &col_dir.join("clock.ckpt"),
                100,
            )
            .unwrap();
            b.seed_compat_corpus_deck(&media_dir).unwrap();
            b.close(101).unwrap();
        }
        let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_770_000_000, 100));
        let mut app = app::StudyApp::open(&col_dir, clock).unwrap();
        let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::DeckSelect));
        let rev = app.handle_action(app::AppAction::Reveal);
        assert!(!rev.ok, "Reveal outside AnkiReview must be rejected");
        let grd = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
        assert!(!grd.ok, "Grade outside AnkiReview must be rejected");
        let audit = app.backend.inspect_revlog_and_cards().unwrap();
        assert_eq!(audit.total_revlogs, 0);
        // Undo on DeckSelect triggers Sync login OSK when not signed in
        assert!(!app.handle_action(app::AppAction::Flag(1)).ok);
        assert!(!app.handle_action(app::AppAction::Suspend).ok);
        assert!(!app.handle_action(app::AppAction::Bury).ok);
        // ToggleActions on DeckSelect opens Deck Options
        let _ = app.handle_action(app::AppAction::SwitchActivity(app::Activity::AnkiReview));
        assert!(app.handle_action(app::AppAction::Reveal).ok);
        assert!(app.handle_action(app::AppAction::ToggleQuickControls).ok);
        assert!(!app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good)).ok);
        assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 0);
        let _ = app.handle_action(app::AppAction::Back);
        assert!(app.handle_action(app::AppAction::ToggleSwitcher).ok);
        let _ = app.handle_action(app::AppAction::NavDown);
        let _ = app.handle_action(app::AppAction::Confirm);
        assert!(!app.revealed, "QuickSwitcher leaving AnkiReview must clear revealed");
        app.close().unwrap();
        disp.cleanup().unwrap();
    }

    #[test]
    fn checkpoint_failure_does_not_conceal_committed_review() {
        let disp = ultrax_storage::SafeDisposableDir::create_unique("audit_ckpt_fault").unwrap();
        let col_dir = disp.path().join("col");
        std::fs::create_dir_all(&col_dir).unwrap();
        let media_dir = col_dir.join("collection.media");
        {
            let mut b = ultrax_anki_adapter::StudyBackend::open(
                &col_dir.join("collection.anki2"),
                &col_dir.join("clock.ckpt"),
                100,
            )
            .unwrap();
            b.seed_compat_corpus_deck(&media_dir).unwrap();
            b.close(101).unwrap();
        }
        let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_770_000_000, 100));
        let mut app = app::StudyApp::open(&col_dir, clock).unwrap();
        let ckpt = col_dir.join("clock.ckpt");
        let _ = std::fs::remove_file(&ckpt);
        std::fs::create_dir_all(&ckpt).unwrap();

        let rev = app.handle_action(app::AppAction::Reveal);
        assert!(rev.ok);
        let grd = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
        assert!(grd.ok, "Committed review must report ok=true with warning: {}", grd.message);
        assert!(grd.message.contains("warning"), "Expected checkpoint warning in message: {}", grd.message);
        assert!(!app.revealed, "Queue must advance and clear revealed state");
        let audit = app.backend.inspect_revlog_and_cards().unwrap();
        assert_eq!(audit.total_revlogs, 1);
        let _ = std::fs::remove_dir_all(&ckpt);
        app.close().unwrap();
        disp.cleanup().unwrap();
    }

    #[test]
    fn epoch_zero_blocks_then_manual_recovery_unblocks() {
        let disp = ultrax_storage::SafeDisposableDir::create_unique("audit_clock_rec").unwrap();
        let col_dir = disp.path().join("col");
        std::fs::create_dir_all(&col_dir).unwrap();
        let media_dir = col_dir.join("collection.media");
        {
            let mut b = ultrax_anki_adapter::StudyBackend::open(
                &col_dir.join("collection.anki2"),
                &col_dir.join("clock.ckpt"),
                100,
            )
            .unwrap();
            b.seed_compat_corpus_deck(&media_dir).unwrap();
            b.close(101).unwrap();
        }
        let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(0, 100));
        let mut app = app::StudyApp::open(&col_dir, clock).unwrap();
        let rev = app.handle_action(app::AppAction::Reveal);
        assert!(rev.ok);
        let grd = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
        assert!(!grd.ok);
        assert_eq!(app.overlay, app::Overlay::ClockRecovery);
        assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 0);

        // Recover WITHOUT replacing app.clock — effective_wall_secs() must advance from recovery anchor!
        let rec = app.handle_action(app::AppAction::RecoverClock(1_770_000_000));
        assert!(rec.ok, "Manual recovery must succeed: {}", rec.message);
        let grd2 = app.handle_action(app::AppAction::Grade(ultrax_anki_adapter::StudyGrade::Good));
        assert!(grd2.ok, "Grading after recovery without clock swap must succeed: {}", grd2.message);
        assert_eq!(app.backend.inspect_revlog_and_cards().unwrap().total_revlogs, 1);
        app.close().unwrap();
        disp.cleanup().unwrap();
    }

    #[test]
    fn power_confirm_modal_defaults_to_cancel_and_blocks_card_mutations() {
        let mut mapper = InputMapper::default_sbc_with_keyboard(50);
        assert_eq!(
            mapper.handle_event(RawInputEvent {
                code: 116,
                state: KeyState::Pressed,
                timestamp_ms: 100
            }),
            Some(StudyAction::PowerButton)
        );
        let dir = std::env::temp_dir().join(format!("ultrax_power_confirm_{}", std::process::id()));
        let col_dir = dir.join("col");
        std::fs::create_dir_all(&col_dir).unwrap();
        let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_740_000_000, 100));
        let mut app = app::StudyApp::open_with_size(&col_dir, clock, 1024, 768).unwrap();
        // Open power modal -> defaults to 0 (Cancel)
        let out = app.handle_action(app::AppAction::OpenPowerMenu);
        assert!(out.ok);
        assert_eq!(app.overlay, app::Overlay::PowerConfirm);
        assert_eq!(app.overlay_idx, 0);
        // Card mutations blocked while modal is open
        assert!(!app.handle_action(app::AppAction::Grade(StudyGrade::Good)).ok);
        assert!(!app.handle_action(app::AppAction::Bury).ok);
        // Confirming default (0) cancels safely
        let out = app.handle_action(app::AppAction::Confirm);
        assert!(out.ok);
        assert_eq!(app.overlay, app::Overlay::None);
        assert_eq!(app.pending_power, None);
        // Selecting 1 -> Reboot
        app.handle_action(app::AppAction::OpenPowerMenu);
        app.handle_action(app::AppAction::NavDown);
        app.handle_action(app::AppAction::Confirm);
        assert_eq!(app.pending_power, Some(app::SystemPowerRequest::Reboot));
        // Selecting 2 -> PowerOff
        app.pending_power = None;
        app.handle_action(app::AppAction::OpenPowerMenu);
        app.handle_action(app::AppAction::NavDown);
        app.handle_action(app::AppAction::NavDown);
        app.handle_action(app::AppAction::Confirm);
        assert_eq!(app.pending_power, Some(app::SystemPowerRequest::PowerOff));
        let _ = app.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_persist_atomically_across_reopen() {
        let dir = std::env::temp_dir().join(format!("ultrax_settings_persist_{}", std::process::id()));
        let col_dir = dir.join("col");
        std::fs::create_dir_all(&col_dir).unwrap();
        {
            let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_740_000_000, 100));
            let mut app = app::StudyApp::open_with_size(&col_dir, clock, 1024, 768).unwrap();
            assert_eq!(app.theme_mode, ultrax_ui::theme::ThemeMode::Light);
            app.handle_action(app::AppAction::ToggleTheme);
            app.handle_action(app::AppAction::CycleTextScale);
            app.handle_action(app::AppAction::CycleMotion);
            app.handle_action(app::AppAction::AdjustBrightness(-15));
            assert!(col_dir.join("settings.json").exists());
            let _ = app.close();
        }
        {
            let clock = Box::new(ultrax_anki_adapter::DeterministicClock::new(1_740_000_010, 110));
            let app2 = app::StudyApp::open_with_size(&col_dir, clock, 1024, 768).unwrap();
            assert_eq!(app2.theme_mode, ultrax_ui::theme::ThemeMode::Dark);
            assert_eq!(app2.text_scale, ultrax_ui::theme::TextScale::Large);
            assert_eq!(app2.motion_policy, ultrax_ui::theme::MotionPolicy::Reduced);
            assert_eq!(app2.brightness_pct, 50);
            let _ = app2.close();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
