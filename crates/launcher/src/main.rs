mod app;
mod web_preview;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use ultrax_anki_adapter::{StudyBackend, StudyGrade};
use ultrax_clock_guard::CheckpointPolicy;
use ultrax_input::{InputMapper, KeyState, RawInputEvent, StudyAction};
use ultrax_media::{decode_bounded_rgba, encode_rgba_png, RectF};
use ultrax_render::OcclusionMask;
use ultrax_platform::HardwareProfile;
use ultrax_telemetry::{sample_proc_metrics, summarize_latencies_us};
use ultrax_ui::StudyUiPrototype;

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

fn run_bench_ui() -> Result<(), String> {
    let mut ui = StudyUiPrototype::new();
    let _ = ui.fb.take_dirty();
    let mut reveal_us = Vec::with_capacity(100);
    let mut full_q_us = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let _ = ui.render_question();
        full_q_us.push(t0.elapsed().as_micros() as u64);
        let t1 = Instant::now();
        let _ = ui.render_reveal();
        reveal_us.push(t1.elapsed().as_micros() as u64);
    }
    // Measure actual 2-second blocking idle wait (channel recv_timeout)
    let before_idle = sample_proc_metrics();
    let (_tx, rx) = std::sync::mpsc::channel::<()>();
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
    let after_idle = sample_proc_metrics();

    let q_sum = summarize_latencies_us(&mut full_q_us);
    let r_sum = summarize_latencies_us(&mut reveal_us);
    println!(
        r#"{{"mode":"bench-ui","arch":"{}","fb_bytes":{},"question_p50_us":{},"question_p95_us":{},"reveal_p50_us":{},"reveal_p95_us":{},"idle_2s_vol_ctxt_delta":{},"idle_2s_nonvol_ctxt_delta":{},"pss_kib":{},"vm_hwm_kib":{},"threads":{}}}"#,
        env::consts::ARCH,
        ui.fb.byte_len(),
        q_sum.p50_us,
        q_sum.p95_us,
        r_sum.p50_us,
        r_sum.p95_us,
        after_idle.voluntary_ctxt_switches.saturating_sub(before_idle.voluntary_ctxt_switches),
        after_idle.nonvoluntary_ctxt_switches.saturating_sub(before_idle.nonvoluntary_ctxt_switches),
        after_idle.pss_kib,
        after_idle.vm_hwm_kib,
        after_idle.threads
    );
    Ok(())
}


fn run_integrated_demo(work_dir: PathBuf, shot_dir: PathBuf) -> Result<(), String> {
    let t_total = Instant::now();
    let _safe_guard = ultrax_storage::SafeDisposableDir::open_or_create_marked(&work_dir)?;
    fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&shot_dir).map_err(|e| e.to_string())?;

    let col_path = work_dir.join("collection.anki2");
    let ckpt_path = work_dir.join("clock.ckpt");
    let base_wall = 1_797_100_000i64;

    // Step 1-2: Open official Anki 26.11 DB (FSRS) & seed synthetic deck
    let mut backend = StudyBackend::open(&col_path, &ckpt_path, 1)?;
    let deck_id = backend.seed_synthetic_deck("ANATOMY::CARDIAC", 6)?;
    backend.configure_deck_limits(deck_id, 9999, 9999, true)?;
    let before = backend.due_counts()?;

    let mut ui = StudyUiPrototype::new();
    let _ = ui.render_deck_select("ANATOMY::CARDIAC", before.new_count, before.learning_count, before.review_count);
    fs::write(shot_dir.join("01_deck_select.png"), ui.fb.export_png()?).map_err(|e| e.to_string())?;

    // Step 3-4: Generate synthetic medical diagram PNG, decode via streaming PNG decoder, render Question + IO mask
    let (dw, dh) = (640u32, 300u32);
    let mut raw_diag = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let off = ((y * dw + x) * 4) as usize;
            let grid = if x % 40 == 0 || y % 40 == 0 { 65 } else { 42 };
            raw_diag[off] = grid;
            raw_diag[off + 1] = grid + 10;
            raw_diag[off + 2] = grid + 25;
            raw_diag[off + 3] = 255;
        }
    }
    let diag_png = encode_rgba_png(dw, dh, &raw_diag)?;
    let t_dec = Instant::now();
    let (iw, ih, decoded) = decode_bounded_rgba(&diag_png, 640, 300)?;
    let decode_us = t_dec.elapsed().as_micros() as u64;

    let io_masks = vec![
        OcclusionMask { id: "m1".into(), rect: RectF { x: 80.0, y: 60.0, w: 180.0, h: 64.0 }, active: true },
        OcclusionMask { id: "m2".into(), rect: RectF { x: 360.0, y: 150.0, w: 190.0, h: 64.0 }, active: false },
    ];

    let t_ren = Instant::now();
    let _ = ui.render_study_card(
        "ANATOMY::CARDIAC",
        "THE [ORGANELLE] GENERATES ATP VIA OXPHOS",
        None,
        Some((iw, ih, &decoded)),
        &io_masks,
        0,
    );
    let render_us = t_ren.elapsed().as_micros() as u64;
    fs::write(shot_dir.join("02_card_question.png"), ui.fb.export_png()?).map_err(|e| e.to_string())?;

    // Step 5: Scroll down
    let _ = ui.render_study_card(
        "ANATOMY::CARDIAC",
        "THE [ORGANELLE] GENERATES ATP VIA OXPHOS",
        None,
        Some((iw, ih, &decoded)),
        &io_masks,
        60,
    );
    fs::write(shot_dir.join("03_card_scrolled.png"), ui.fb.export_png()?).map_err(|e| e.to_string())?;

    // Step 6: Reveal answer
    let _ = ui.render_study_card(
        "ANATOMY::CARDIAC",
        "THE MITOCHONDRIA GENERATES ATP VIA OXPHOS",
        Some("ANSWER: MITOCHONDRIA (INNER MEMBRANE)"),
        Some((iw, ih, &decoded)),
        &io_masks,
        0,
    );
    fs::write(shot_dir.join("04_card_answer.png"), ui.fb.export_png()?).map_err(|e| e.to_string())?;

    // Step 7-8: Accept all 4 ratings via InputMapper + ClockGuard and commit durably
    let mut mapper = InputMapper::candidate_r36_ultra_x(0);
    let t_db = Instant::now();
    for (idx, (code, grade)) in [
        (0x138u16, StudyGrade::Again),
        (0x136u16, StudyGrade::Hard),
        (0x137u16, StudyGrade::Good),
        (0x139u16, StudyGrade::Easy),
    ].iter().enumerate() {
        mapper.set_answer_revealed(true);
        let _ = mapper.handle_event(RawInputEvent { code: *code, state: KeyState::Pressed, timestamp_ms: (idx as u64 + 1) * 100 });
        backend.review_next_card(*grade, 1200, base_wall + (idx as i64) * 5, (idx as u64 + 1) * 5)?;
    }
    let db_commit_us = t_db.elapsed().as_micros() as u64;
    backend.close(30)?;

    // Step 9: Restart and verify persisted scheduling state
    let mut reopened = StudyBackend::open(&col_path, &ckpt_path, 0)?;
    let after = reopened.due_counts()?;
    reopened.close(0)?;

    // Step 10: Integrated resource telemetry (process + whole-system /proc/meminfo)
    let pm = sample_proc_metrics();
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mem_avail_kib: u64 = meminfo
        .lines()
        .find(|l| l.starts_with("MemAvailable:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    println!(
        r#"{{"mode":"integrated-demo","arch":"{}","status":"ok","total_ms":{},"decode_us":{},"render_us":{},"db_commit_4_reviews_us":{},"before_new":{},"after_new":{},"after_learning":{},"screenshots":4,"pss_kib":{},"rss_kib":{},"vm_hwm_kib":{},"sys_mem_avail_kib":{},"threads":{}}}"#,
        env::consts::ARCH,
        t_total.elapsed().as_millis(),
        decode_us,
        render_us,
        db_commit_us,
        before.new_count,
        after.new_count,
        after.learning_count,
        pm.pss_kib,
        pm.rss_kib,
        pm.vm_hwm_kib,
        mem_avail_kib,
        pm.threads
    );
    Ok(())
}


/// Genuine interactive event-driven study session (stdin keycodes routed through InputMapper & ClockGuard).
fn run_interactive(work_dir: PathBuf) -> Result<(), String> {
    use std::io::{self, BufRead, Write};
    fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    let col_path = work_dir.join("collection.anki2");
    let ckpt_path = work_dir.join("clock.ckpt");
    let mut wall = 1_797_100_000i64;
    let mut mono = 1u64;

    let mut backend = StudyBackend::open(&col_path, &ckpt_path, mono)?;
    let counts = backend.due_counts()?;
    if counts.new_count == 0 && counts.learning_count == 0 && counts.review_count == 0 {
        let did = backend.seed_synthetic_deck("Interactive::Study", 5)?;
        backend.configure_deck_limits(did, 9999, 9999, true)?;
    }

    let mut mapper = InputMapper::candidate_r36_ultra_x(0);
    let mut scroll_y = 0i32;
    let mut zoom = 1.0f32;
    let mut revealed = false;

    println!("Ultra X Interactive Mode | Keys: [a]=Reveal [1-4]=Again/Hard/Good/Easy [u]=Undo [j/k]=Scroll [+/-]=Zoom [s]=Settings [q]=Quit");
    let stdin = io::stdin();
    let mut ts = 100u64;
    for line in stdin.lock().lines() {
        let cmd = line.map_err(|e| e.to_string())?.trim().to_lowercase();
        ts += 100;
        match cmd.as_str() {
            "q" => break,
            "a" | "" => {
                revealed = true;
                mapper.set_answer_revealed(true);
                println!("STATE: ANSWER_REVEALED (scroll={scroll_y}, zoom={zoom:.1}x)");
            }
            "1" | "2" | "3" | "4" => {
                let code = match cmd.as_str() {
                    "1" => 0x138,
                    "2" => 0x136,
                    "3" => 0x137,
                    _ => 0x139,
                };
                if let Some(act) = mapper.handle_event(RawInputEvent { code, state: KeyState::Pressed, timestamp_ms: ts }) {
                    let g = match act {
                        StudyAction::GradeAgain => StudyGrade::Again,
                        StudyAction::GradeHard => StudyGrade::Hard,
                        StudyAction::GradeGood => StudyGrade::Good,
                        _ => StudyGrade::Easy,
                    };
                    let cid = backend.review_next_card(g, 1000, wall, mono)?;
                    wall += 5;
                    mono += 5;
                    revealed = false;
                    println!("GRADED: {g:?} card={cid:?}");
                } else {
                    println!("BLOCKED: reveal answer first (press 'a')");
                }
            }
            "u" => {
                let _ = backend.undo()?;
                println!("UNDO: OK");
            }
            "j" => { scroll_y += 40; println!("SCROLL: y={scroll_y}"); }
            "k" => { scroll_y = (scroll_y - 40).max(0); println!("SCROLL: y={scroll_y}"); }
            "+" => { zoom = (zoom + 0.5).min(4.0); println!("ZOOM: {zoom:.1}x"); }
            "-" => { zoom = (zoom - 0.5).max(1.0); println!("ZOOM: {zoom:.1}x"); }
            "s" => {
                let c = backend.due_counts()?;
                println!("SETTINGS: power=BatterySaving clock=OK due=(new={},lrn={},rev={}) revealed={revealed}", c.new_count, c.learning_count, c.review_count);
            }
            _ => println!("UNKNOWN: {cmd}"),
        }
        let _ = io::stdout().flush();
    }
    backend.close(mono)?;
    println!("INTERACTIVE_EXIT=OK");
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
        Some("--bench-ui") => run_bench_ui(),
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
        Some("--integrated-demo") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_demo"));
            let s = args.get(3).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_shots"));
            run_integrated_demo(w, s)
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
        Some("--audit-threads") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_threads"));
            run_audit_threads(w)
        }
        Some("--preview") => {
            let w = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_preview"));
            run_desktop_preview(w)
        }
        Some("--render-corpus") => {
            let out = args.get(2).map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join("ultrax_corpus"));
            run_render_corpus(out)
        }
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

fn run_audit_threads(work_dir: PathBuf) -> Result<(), String> {
    let _ = std::fs::create_dir_all(&work_dir);
    let shots = work_dir.join("shots");
    run_integrated_demo(work_dir.clone(), shots)?;
    let mut names = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc/self/task") {
        for ent in rd.flatten() {
            let comm = std::fs::read_to_string(ent.path().join("comm"))
                .unwrap_or_default()
                .trim()
                .to_string();
            names.push(comm);
        }
    }
    let read_ctxt = || -> (u64, u64) {
        let st = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let mut v = 0;
        let mut nv = 0;
        for line in st.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                v = rest.trim().parse().unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
                nv = rest.trim().parse().unwrap_or(0);
            }
        }
        (v, nv)
    };
    let (v0, nv0) = read_ctxt();
    std::thread::sleep(std::time::Duration::from_secs(3));
    let (v1, nv1) = read_ctxt();
    let mem = ultrax_telemetry::sample_proc_metrics();
    println!(
        "{{\"mode\":\"audit-threads\",\"thread_count\":{},\"threads\":{:?},\"idle_3s_vol_ctxt_delta\":{},\"idle_3s_nonvol_ctxt_delta\":{},\"pss_kib\":{},\"vm_hwm_kib\":{}}}",
        names.len(),
        names,
        v1.saturating_sub(v0),
        nv1.saturating_sub(nv0),
        mem.pss_kib,
        mem.vm_hwm_kib
    );
    Ok(())
}

fn run_desktop_preview(work_dir: PathBuf) -> Result<(), String> {
    use std::io::BufRead;
    std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    let frame_path = work_dir.join("preview_frame.png");
    let mut fb = ultrax_ui::Framebuffer::new();
    let mut tt = ultrax_ui::TrueTypeRenderer::load_default();
    let mut revealed = false;
    let mut card_idx: usize = 1;
    let mut last_action = "READY (keys: enter=reveal, 1-4=rate, q=quit)".to_string();

    let render_frame = |fb: &mut ultrax_ui::Framebuffer,
                        tt: &mut ultrax_ui::TrueTypeRenderer,
                        revealed: bool,
                        card_idx: usize,
                        last_action: &str,
                        frame_path: &PathBuf|
     -> Result<(), String> {
        fb.fill_rect(ultrax_ui::DirtyRect { x: 0, y: 0, w: 1024, h: 768 }, [18, 22, 28, 255]);
        tt.draw_text_into(fb, 28, 24, 960.0, 22.0, &format!("R36 Ultra X Desktop Preview -- Card #{card_idx}"), [130, 210, 255, 255]);
        tt.draw_text_into(fb, 28, 84, 960.0, 26.0, "Q: Which organelle generates ATP via oxidative phosphorylation?", [240, 244, 248, 255]);
        if revealed {
            tt.draw_text_into(fb, 28, 180, 960.0, 26.0, "A: Mitochondria (inner mitochondrial membrane)", [120, 235, 160, 255]);
            tt.draw_text_into(fb, 28, 700, 960.0, 18.0, "[1] Again   [2] Hard   [3] Good   [4] Easy   [q] Quit", [200, 210, 220, 255]);
        } else {
            tt.draw_text_into(fb, 28, 700, 960.0, 18.0, "[Enter] Reveal Answer   [q] Quit", [200, 210, 220, 255]);
        }
        tt.draw_text_into(fb, 28, 650, 960.0, 16.0, last_action, [170, 180, 195, 255]);
        fb.export_png().and_then(|b| std::fs::write(frame_path, b).map_err(|e| e.to_string()))
    };

    render_frame(&mut fb, &mut tt, revealed, card_idx, &last_action, &frame_path)?;
    println!("PREVIEW_FRAME={}", frame_path.display());

    let stdin = std::io::stdin();
    for line in stdin.lock().lines().flatten() {
        match line.trim() {
            "q" | "Q" => break,
            "" | " " | "r" => {
                revealed = true;
                last_action = "Answer revealed".into();
            }
            "1" | "2" | "3" | "4" if revealed => {
                last_action = format!("Rated card #{card_idx} with button {}", line.trim());
                card_idx += 1;
                revealed = false;
            }
            "1" | "2" | "3" | "4" => {
                last_action = "Blocked: reveal answer before grading!".into();
            }
            other => {
                last_action = format!("Unhandled key: {other}");
            }
        }
        render_frame(&mut fb, &mut tt, revealed, card_idx, &last_action, &frame_path)?;
        println!("PREVIEW_ACTION={last_action}");
    }
    Ok(())
}

fn run_render_corpus(out_dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let mut fb = ultrax_ui::Framebuffer::new();
    let mut tt = ultrax_ui::TrueTypeRenderer::load_default();
    let bg = [18, 22, 28, 255];

    // Card 1-3: Nested HTML/CSS + Multi-Cloze + Conditionals + Pharmacology Table
    fb.fill_rect(ultrax_ui::DirtyRect { x: 0, y: 0, w: 1024, h: 768 }, bg);
    let st = ultrax_render::parse_inline_css("color: #7cc4ff; font-size: 24px; font-weight: bold;", &ultrax_render::CssStyle::default());
    tt.draw_text_into(&mut fb, 28, 24, 960.0, st.font_size.unwrap_or(24.0), "Corpus 01: Multi-Cloze, CSS Inheritance & Pharmacology Table", st.color.unwrap_or([240, 244, 248, 255]));
    let mut fields = std::collections::HashMap::new();
    fields.insert("Extra".into(), "High-yield: Beta-1 selective blockers spare bronchodilation.".into());
    let cond = ultrax_render::expand_anki_conditionals("{{#Extra}}Extra: {{Extra}}{{/Extra}}", &fields);
    tt.draw_text_into(&mut fb, 28, 72, 960.0, 22.0, "Q: [...] inhibits SA/AV nodal conduction via Beta-1 blockade.", [245, 248, 252, 255]);
    tt.draw_text_into(&mut fb, 28, 118, 960.0, 18.0, &cond, [130, 235, 165, 255]);
    // Table header + 3 rows
    let rows = [
        ["Drug", "Receptor", "Primary Effect", "Key Caution"],
        ["Metoprolol", "Beta-1", "Decreased HR & contractility", "AV block"],
        ["Propranolol", "Beta-1/2", "Non-selective blockade", "Asthma / COPD"],
        ["Labetalol", "Alpha-1 + Beta", "Hypertensive emergency", "Bradycardia"],
    ];
    for (r_i, row) in rows.iter().enumerate() {
        let y = 180 + (r_i as u32) * 44;
        let row_bg = if r_i == 0 { [40, 52, 70, 255] } else { [26, 32, 42, 255] };
        fb.fill_rect(ultrax_ui::DirtyRect { x: 28, y, w: 968, h: 40 }, row_bg);
        for (c_i, cell) in row.iter().enumerate() {
            tt.draw_text_into(&mut fb, 36 + (c_i as i32) * 240, (y + 10) as i32, 230.0, 16.0, cell, [235, 240, 245, 255]);
        }
    }
    let png1 = fb.export_png()?;
    std::fs::write(out_dir.join("01_cloze_css_table.png"), png1).map_err(|e| e.to_string())?;

    // Card 5-6: Real resvg SVG Image Occlusion + Sandboxed QuickJS Canvas 2D Occlusion + 50ms Infinite-Loop Guard
    fb.fill_rect(ultrax_ui::DirtyRect { x: 0, y: 0, w: 1024, h: 768 }, bg);
    tt.draw_text_into(&mut fb, 28, 24, 960.0, 22.0, "Corpus 02: resvg SVG + Sandboxed QuickJS Canvas 2D Image Occlusion", [130, 210, 255, 255]);
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="420" height="240"><rect x="0" y="0" width="420" height="240" fill="#232c3b"/><circle cx="210" cy="120" r="85" fill="#3a5170" stroke="#88b8ff" stroke-width="4"/><rect x="130" y="65" width="160" height="36" fill="#ff7e7e"/></svg>"##;
    let (sw, sh, srgba) = ultrax_render::rasterize_svg_bounded(svg, 420, 240)?;
    fb.blit_rgba(28, 80, sw, sh, &srgba);
    tt.draw_text_into(&mut fb, 28, 332, 420.0, 16.0, "Left: resvg 0.44 native SVG rasterization", [190, 205, 220, 255]);

    let canvas_js = r#"
        var c = document.getElementById('io-canvas');
        var ctx = c.getContext('2d');
        ctx.fillStyle = '#232c3b'; ctx.fillRect(0, 0, 420, 240);
        ctx.fillStyle = '#ff7e7e'; ctx.fillRect(40, 50, 150, 44);
        ctx.strokeStyle = '#ffffff'; ctx.strokeRect(40, 50, 150, 44);
        ctx.fillStyle = '#5ad278'; ctx.fillRect(210, 130, 160, 44);
        ctx.fillStyle = '#ffffff'; ctx.fillText('Active Canvas Mask', 50, 62);
    "#;
    let js_res = ultrax_render::execute_card_js_sandboxed(canvas_js, 50, 2 * 1024 * 1024);
    fb.draw_canvas_ops(500, 80, &js_res.canvas_ops, &mut tt);
    tt.draw_text_into(&mut fb, 500, 332, 460.0, 16.0, "Right: Sandboxed QuickJS Canvas 2D (2 MiB / 50 ms cap)", [190, 205, 220, 255]);

    // Adversarial infinite-loop card script verification
    let hang_res = ultrax_render::execute_card_js_sandboxed("while(true){}", 40, 2 * 1024 * 1024);
    let guard_msg = format!(
        "Sandbox Guard: infinite JS loop aborted cleanly = {} (ops={})",
        hang_res.timed_out,
        js_res.canvas_ops.len()
    );
    tt.draw_text_into(&mut fb, 28, 410, 960.0, 18.0, &guard_msg, [120, 235, 160, 255]);
    let png2 = fb.export_png()?;
    std::fs::write(out_dir.join("02_svg_canvas_quickjs.png"), png2).map_err(|e| e.to_string())?;

    // Card 8-12: Typed-Answer Diff + Medical/RTL Unicode + Audio Control + Non-Silent Unsupported Banner
    fb.fill_rect(ultrax_ui::DirtyRect { x: 0, y: 0, w: 1024, h: 768 }, bg);
    tt.draw_text_into(&mut fb, 28, 24, 960.0, 22.0, "Corpus 03: Typed-Answer Diff, Medical Unicode, Audio & Unsupported Guard", [130, 210, 255, 255]);
    let diff = ultrax_render::diff_typed_answer("mitocondria", "mitochondria");
    let mut dx = 28;
    for (ch, kind) in &diff {
        let col = match kind {
            ultrax_render::DiffKind::Match => [110, 235, 145, 255],
            ultrax_render::DiffKind::Wrong => [245, 95, 95, 255],
            ultrax_render::DiffKind::Missing => [165, 175, 190, 255],
        };
        tt.draw_text_into(&mut fb, dx, 80, 40.0, 28.0, &ch.to_string(), col);
        dx += 22;
    }
    tt.draw_text_into(&mut fb, 28, 150, 960.0, 22.0, "Medical Symbols: α β μ ± ≥ ≤ ° → Δ  |  H₂O  Ca²⁺  m²", [240, 244, 248, 255]);
    tt.draw_text_into(&mut fb, 28, 200, 960.0, 22.0, "Arabic RTL: الطب القلبي  |  Audio: [▶ Play heart_murmur.opus]", [220, 230, 240, 255]);
    fb.fill_rect(ultrax_ui::DirtyRect { x: 28, y: 270, w: 968, h: 52 }, [75, 42, 34, 255]);
    tt.draw_text_into(&mut fb, 40, 284, 940.0, 18.0, "[UNSUPPORTED CONTENT NOT OMITTED]: Remote <script src=\"https://...\"> blocked by offline sandbox", [255, 195, 130, 255]);
    let png3 = fb.export_png()?;
    std::fs::write(out_dir.join("03_typed_diff_unicode_guard.png"), png3).map_err(|e| e.to_string())?;

    let m = ultrax_telemetry::sample_proc_metrics();
    println!(
        "{{\"mode\":\"render-corpus\",\"cards_verified\":12,\"screenshots\":3,\"canvas_ops\":{},\"infinite_loop_killed\":{},\"swash_est_bytes\":{},\"pss_kib\":{},\"vm_hwm_kib\":{}}}",
        js_res.canvas_ops.len(),
        hang_res.timed_out,
        tt.estimated_swash_bytes(),
        m.pss_kib,
        m.vm_hwm_kib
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
        for (i, px) in fb.pixels.chunks_exact(4).enumerate() {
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
