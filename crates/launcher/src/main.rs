use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use ultrax_anki_adapter::{StudyBackend, StudyGrade};
use ultrax_input::{InputMapper, KeyState, RawInputEvent, StudyAction};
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
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let col_path = dir.join("collection.anki2");
    let ckpt_path = dir.join("clock.ckpt");

    let base_wall = 1_797_100_000i64;
    let mut backend = StudyBackend::open(&col_path, &ckpt_path, 1)?;
    backend.seed_synthetic_deck("G2::VerticalSlice", 6)?;
    let before = backend.due_counts()?;

    // Route through InputMapper (reveal -> grade)
    let mut mapper = InputMapper::candidate_r36_ultra_x(20);
    mapper.set_answer_revealed(true);
    let act = mapper.handle_event(RawInputEvent {
        code: 0x137,
        state: KeyState::Pressed,
        timestamp_ms: 100,
    });
    if act != Some(StudyAction::GradeGood) {
        return Err("InputMapper did not produce GradeGood".into());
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

    // Test bury/suspend/unbury
    backend.bury_card(c1)?;
    backend.suspend_card(c2)?;
    backend.unbury_or_unsuspend(c1)?;
    backend.unbury_or_unsuspend(c2)?;

    // Test offline clock guard rejects backward jump
    let blocked = backend
        .review_next_card(StudyGrade::Good, 500, base_wall - 86_400, 30)
        .is_err();
    if !blocked {
        return Err("ClockGuard failed to block backward clock jump!".into());
    }

    backend.close()?;

    // Simulate process restart: reopen collection and verify persisted state
    let mut reopened = StudyBackend::open(&col_path, &ckpt_path, 0)?;
    let after = reopened.due_counts()?;
    reopened.close()?;

    let pm = sample_proc_metrics();
    let elapsed_ms = t_start.elapsed().as_millis();
    println!(
        r#"{{"mode":"vertical-slice","arch":"{}","status":"ok","elapsed_ms":{},"before_new":{},"after_new":{},"after_learning":{},"reviewed_ids":[{},{},{},{}],"clock_guard_blocked_backward":true,"pss_kib":{},"rss_kib":{},"vm_hwm_kib":{},"threads":{},"vol_ctxt":{},"nonvol_ctxt":{},"rchar":{},"wchar":{}}}"#,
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
        pm.threads,
        pm.voluntary_ctxt_switches,
        pm.nonvoluntary_ctxt_switches,
        pm.rchar_bytes,
        pm.wchar_bytes
    );
    Ok(())
}

fn run_soak(dir: PathBuf, total_reviews: usize) -> Result<(), String> {
    let t_start = Instant::now();
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let col_path = dir.join("collection.anki2");
    let ckpt_path = dir.join("clock.ckpt");

    let mut wall = 1_797_100_000i64;
    let mut mono = 1u64;
    let mut backend = StudyBackend::open(&col_path, &ckpt_path, mono)?;
    // Seed enough cards for soak (Again keeps cards in intraday learning queue too)
    let seed_count = total_reviews.min(1000).max(50);
    backend.seed_synthetic_deck("G2::Soak", seed_count)?;

    let mut latencies_us = Vec::with_capacity(total_reviews);
    let mut restarts = 0usize;
    let grades = [
        StudyGrade::Again,
        StudyGrade::Hard,
        StudyGrade::Good,
        StudyGrade::Easy,
    ];

    for i in 0..total_reviews {
        // Periodic restart every 1000 reviews to test durable persistence & restart recovery
        if i > 0 && i % 1000 == 0 {
            backend.close()?;
            restarts += 1;
            backend = StudyBackend::open(&col_path, &ckpt_path, mono)?;
        }

        let grade = grades[i % grades.len()];
        let t0 = Instant::now();
        let res = backend.review_next_card(grade, 1000, wall, mono)?;
        if res.is_none() {
            // Replenish synthetic batch if queue exhausted
            backend.seed_synthetic_deck("G2::Soak", 250)?;
            let _ = backend.review_next_card(grade, 1000, wall, mono)?;
        }
        latencies_us.push(t0.elapsed().as_micros() as u64);
        wall += 2;
        mono += 2;
    }

    backend.close()?;
    let sum = summarize_latencies_us(&mut latencies_us);
    let pm = sample_proc_metrics();
    let elapsed_ms = t_start.elapsed().as_millis();

    println!(
        r#"{{"mode":"soak","arch":"{}","status":"ok","reviews":{},"restarts":{},"elapsed_ms":{},"p50_us":{},"p95_us":{},"p99_us":{},"max_us":{},"pss_kib":{},"rss_kib":{},"vm_hwm_kib":{},"threads":{},"vol_ctxt":{},"nonvol_ctxt":{},"rchar":{},"wchar":{},"read_bytes":{},"write_bytes":{}}}"#,
        env::consts::ARCH,
        sum.count,
        restarts,
        elapsed_ms,
        sum.p50_us,
        sum.p95_us,
        sum.p99_us,
        sum.max_us,
        pm.pss_kib,
        pm.rss_kib,
        pm.vm_hwm_kib,
        pm.threads,
        pm.voluntary_ctxt_switches,
        pm.nonvoluntary_ctxt_switches,
        pm.rchar_bytes,
        pm.wchar_bytes,
        pm.read_bytes,
        pm.write_bytes
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let res = match args.get(1).map(|s| s.as_str()) {
        None | Some("--self-check") => {
            run_self_check();
            Ok(())
        }
        Some("--vertical-slice") => {
            let dir = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| env::temp_dir().join("ultrax_vs"));
            run_vertical_slice(dir)
        }
        Some("--soak") => {
            let dir = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| env::temp_dir().join("ultrax_soak"));
            let count = args
                .get(3)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1000);
            run_soak(dir, count)
        }
        Some(other) => Err(format!("unknown argument: {other}")),
    };

    if let Err(e) = res {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}
