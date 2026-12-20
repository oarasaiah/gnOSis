//! Single unified backend-driven Multi-Activity Study OS shell shared by handheld,
//! TTY, minifb GUI, localhost browser preview, and E2E verification (R02-R07, R14, R18, R23, R26).

use std::path::{Path, PathBuf};
use std::time::Instant;

use ultrax_anki_adapter::{DeckId, DueCounts, PresentedCard, StudyBackend, StudyClock, StudyGrade};
use ultrax_platform::{LinuxPlatform, Platform};
use ultrax_shared_study::BoundedByteCache;
use ultrax_telemetry::{sample_system_telemetry, SystemTelemetrySnapshot};
use ultrax_ui::{DirtyRect, Framebuffer, TrueTypeRenderer};

/// Multi-activity shell screens (extensible for future PdfSlides & AudioTranscripts modules).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    AnkiReview,
    DeckSelect,
    Stats,
    PowerHud,
    Settings,
}

impl Activity {
    pub fn label(self) -> &'static str {
        match self {
            Activity::AnkiReview => "AnkiReview",
            Activity::DeckSelect => "DeckSelect",
            Activity::Stats => "Stats",
            Activity::PowerHud => "PowerHud",
            Activity::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    SwitchActivity(Activity),
    NavUp,
    NavDown,
    Confirm,
    Reveal,
    Grade(StudyGrade),
    Undo,
    Flag(u32),
    Suspend,
    Bury,
    ScrollUp,
    ScrollDown,
    PanLeft,
    PanRight,
    ToggleZoom,
    ToggleHints,
    NextDeck,
}

#[derive(Debug, Clone)]
pub struct ActionOutcome {
    pub ok: bool,
    pub message: String,
    pub latency_us: u64,
    pub active_card_id: Option<i64>,
    pub revealed: bool,
}

pub struct StudyApp {
    pub activity: Activity,
    pub backend: StudyBackend,
    pub clock: Box<dyn StudyClock>,
    pub platform: LinuxPlatform,
    pub media_dir: PathBuf,
    pub decks: Vec<(DeckId, String)>,
    pub selected_deck_idx: usize,
    pub current_card: Option<PresentedCard>,
    pub cached_due: DueCounts,
    pub cached_doc: Option<ultrax_render::LayoutDocument>,
    pub media_cache: BoundedByteCache<(u32, u32, Vec<u8>)>,
    pub revealed: bool,
    pub scroll_y: i32,
    pub pan_x: i32,
    pub zoom: f32,
    pub hints_expanded: bool,
    pub status_msg: String,
    pub last_action_us: u64,
    pub latencies_us: Vec<u64>,
    pub review_start: Instant,
    pub last_telemetry: SystemTelemetrySnapshot,
    pub fb: Framebuffer,
    pub tt: TrueTypeRenderer,
}

impl StudyApp {
    /// Opens a real or disposable Anki collection at default 1024x768 without ever auto-seeding it.
    pub fn open(col_dir: &Path, clock: Box<dyn StudyClock>) -> Result<Self, String> {
        Self::open_with_size(col_dir, clock, 1024, 768)
    }

    /// Opens a real or disposable Anki collection sized to any Linux SBC framebuffer `(width, height)`.
    pub fn open_with_size(
        col_dir: &Path,
        clock: Box<dyn StudyClock>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let col_path = col_dir.join("collection.anki2");
        let ckpt_path = col_dir.join("clock.ckpt");
        let media_dir = col_dir.join("collection.media");
        let platform = LinuxPlatform::detect();
        let mut backend = StudyBackend::open_with_wall_hint(
            &col_path,
            &ckpt_path,
            clock.mono_secs(),
            Some(clock.wall_unix_secs()),
        )?;
        let decks = backend.list_decks().unwrap_or_default();
        let current_card = backend.peek_current_card()?;
        let cached_due = backend.due_counts().unwrap_or(DueCounts {
            new_count: 0,
            learning_count: 0,
            review_count: 0,
        });
        let status_msg = match &current_card {
            Some(c) => format!("Loaded deck '{}' — Card #{}", c.deck_name, c.card_id.0),
            None => "Collection open — no due cards in current deck".to_string(),
        };
        let mut app = Self {
            activity: Activity::AnkiReview,
            backend,
            clock,
            platform,
            media_dir,
            decks,
            selected_deck_idx: 0,
            current_card,
            cached_due,
            cached_doc: None,
            media_cache: BoundedByteCache::new(16 * 1024 * 1024),
            revealed: false,
            scroll_y: 0,
            pan_x: 0,
            zoom: 1.0,
            hints_expanded: false,
            status_msg,
            last_action_us: 0,
            latencies_us: Vec::new(),
            review_start: Instant::now(),
            last_telemetry: sample_system_telemetry(),
            fb: Framebuffer::with_size(width, height),
            tt: TrueTypeRenderer::load_default(),
        };
        app.rebuild_cached_doc();
        app.render_frame();
        Ok(app)
    }

    fn rebuild_cached_doc(&mut self) {
        self.cached_doc = self.current_card.as_ref().map(|card| {
            let html = if self.revealed {
                &card.answer_html
            } else {
                &card.question_html
            };
            ultrax_render::parse_html_document(html, &card.css, self.hints_expanded)
        });
    }

    pub fn refresh_current_card(&mut self) -> Result<(), String> {
        self.current_card = self.backend.peek_current_card()?;
        self.cached_due = self.backend.due_counts().unwrap_or(DueCounts {
            new_count: 0,
            learning_count: 0,
            review_count: 0,
        });
        self.revealed = false;
        self.scroll_y = 0;
        self.pan_x = 0;
        self.hints_expanded = false;
        self.review_start = Instant::now();
        self.rebuild_cached_doc();
        Ok(())
    }

    pub fn handle_action(&mut self, action: AppAction) -> ActionOutcome {
        let t0 = Instant::now();
        let res: Result<String, String> = (|| match action {
            AppAction::SwitchActivity(act) => {
                self.activity = act;
                if act == Activity::DeckSelect {
                    self.decks = self.backend.list_decks().unwrap_or_default();
                } else if act == Activity::PowerHud {
                    self.last_telemetry = sample_system_telemetry();
                }
                Ok(format!("Switched to {}", act.label()))
            }
            AppAction::NavUp => {
                if self.activity == Activity::DeckSelect && !self.decks.is_empty() {
                    self.selected_deck_idx = self.selected_deck_idx.saturating_sub(1);
                    Ok(format!("Deck cursor -> {}", self.decks[self.selected_deck_idx].1))
                } else {
                    self.scroll_y = (self.scroll_y - 60).max(0);
                    Ok(format!("Scroll y = {}", self.scroll_y))
                }
            }
            AppAction::NavDown => {
                if self.activity == Activity::DeckSelect && !self.decks.is_empty() {
                    self.selected_deck_idx = (self.selected_deck_idx + 1).min(self.decks.len() - 1);
                    Ok(format!("Deck cursor -> {}", self.decks[self.selected_deck_idx].1))
                } else {
                    self.scroll_y += 60;
                    Ok(format!("Scroll y = {}", self.scroll_y))
                }
            }
            AppAction::Confirm => {
                if self.activity == Activity::DeckSelect {
                    if let Some((did, name)) = self.decks.get(self.selected_deck_idx).cloned() {
                        self.backend.select_deck(did)?;
                        self.refresh_current_card()?;
                        self.activity = Activity::AnkiReview;
                        Ok(format!("Selected deck '{name}'"))
                    } else {
                        Err("No decks available".into())
                    }
                } else {
                    self.handle_reveal_inner()
                }
            }
            AppAction::Reveal => self.handle_reveal_inner(),
            AppAction::Grade(g) => {
                if !self.revealed {
                    Err("Blocked: reveal answer before grading".into())
                } else if let Some(card) = self.current_card.clone() {
                    let ms = self.review_start.elapsed().as_millis().clamp(100, 600_000) as u32;
                    let cid = self.backend.grade_presented_card(&card, g, ms, self.clock.as_ref())?;
                    self.refresh_current_card()?;
                    Ok(format!("Graded exact card #{} ({g:?}) — persisted", cid.0))
                } else {
                    Err("No active card to grade".into())
                }
            }
            AppAction::Undo => match self.backend.undo() {
                Ok(true) => {
                    self.refresh_current_card()?;
                    Ok("Undo succeeded — previous card restored".into())
                }
                Ok(false) => Err("Nothing to undo".into()),
                Err(e) => Err(e),
            },
            AppAction::Flag(f) => {
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.set_flag(cid, f)?;
                    Ok(format!("Flagged card #{} with flag {f}", cid.0))
                } else {
                    Err("No active card to flag".into())
                }
            }
            AppAction::Suspend => {
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.suspend_card(cid)?;
                    self.refresh_current_card()?;
                    Ok(format!("Suspended card #{}", cid.0))
                } else {
                    Err("No active card to suspend".into())
                }
            }
            AppAction::Bury => {
                if let Some(card) = &self.current_card {
                    let cid = card.card_id;
                    self.backend.bury_card(cid)?;
                    self.refresh_current_card()?;
                    Ok(format!("Buried card #{}", cid.0))
                } else {
                    Err("No active card to bury".into())
                }
            }
            AppAction::ScrollUp => {
                self.scroll_y = (self.scroll_y - 60).max(0);
                Ok(format!("Scroll y = {}", self.scroll_y))
            }
            AppAction::ScrollDown => {
                self.scroll_y += 60;
                Ok(format!("Scroll y = {}", self.scroll_y))
            }
            AppAction::PanLeft => {
                self.pan_x = (self.pan_x - 60).max(0);
                Ok(format!("Pan x = {}", self.pan_x))
            }
            AppAction::PanRight => {
                self.pan_x = (self.pan_x + 60).min(600);
                Ok(format!("Pan x = {}", self.pan_x))
            }
            AppAction::ToggleZoom => {
                self.zoom = if self.zoom < 1.2 {
                    1.35
                } else if self.zoom < 1.6 {
                    1.75
                } else {
                    1.0
                };
                Ok(format!("Zoom = {:.2}x", self.zoom))
            }
            AppAction::ToggleHints => {
                self.hints_expanded = !self.hints_expanded;
                self.rebuild_cached_doc();
                Ok(format!("Hints expanded = {}", self.hints_expanded))
            }
            AppAction::NextDeck => {
                self.decks = self.backend.list_decks()?;
                if self.decks.is_empty() {
                    Err("No decks found".into())
                } else {
                    let cur_id = self.current_card.as_ref().map(|c| c.deck_id);
                    let next_idx = cur_id
                        .and_then(|id| self.decks.iter().position(|(d, _)| *d == id))
                        .map(|i| (i + 1) % self.decks.len())
                        .unwrap_or(0);
                    let (did, name) = self.decks[next_idx].clone();
                    self.selected_deck_idx = next_idx;
                    self.backend.select_deck(did)?;
                    self.refresh_current_card()?;
                    self.activity = Activity::AnkiReview;
                    Ok(format!("Selected deck '{name}'"))
                }
            }
        })();

        let (ok, message) = match res {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        };
        self.status_msg = message.clone();
        self.render_frame();
        let latency_us = t0.elapsed().as_micros() as u64;
        self.last_action_us = latency_us;
        self.latencies_us.push(latency_us);
        if self.latencies_us.len() > 256 {
            self.latencies_us.remove(0);
        }
        ActionOutcome {
            ok,
            message,
            latency_us,
            active_card_id: self.current_card.as_ref().map(|c| c.card_id.0),
            revealed: self.revealed,
        }
    }

    fn handle_reveal_inner(&mut self) -> Result<String, String> {
        if self.current_card.is_some() {
            self.revealed = true;
            self.rebuild_cached_doc();
            Ok("Answer revealed — ready to grade (1-4)".into())
        } else {
            Err("No active card to reveal".into())
        }
    }

    pub fn render_frame(&mut self) {
        let w = self.fb.width();
        let h = self.fb.height();
        self.fb.fill_rect(DirtyRect::full(w, h), [18, 22, 28, 255]);
        // Header bar
        self.fb.fill_rect(DirtyRect { x: 0, y: 0, w, h: 48 }, [28, 34, 46, 255]);
        let hdr = match (self.activity, &self.current_card) {
            (Activity::AnkiReview, Some(c)) => format!(
                "[Review] {}  |  Card #{}  |  New:{} Lrn:{} Rev:{}  |  Zoom:{:.1}x",
                c.deck_name,
                c.card_id.0,
                self.cached_due.new_count,
                self.cached_due.learning_count,
                self.cached_due.review_count,
                self.zoom
            ),
            (Activity::AnkiReview, None) => format!(
                "[Review] All Due Cards Complete (New:{} Lrn:{} Rev:{})",
                self.cached_due.new_count, self.cached_due.learning_count, self.cached_due.review_count
            ),
            (other, _) => format!("Study OS  |  {}  |  {}", other.label(), self.platform.profile().model_id),
        };
        let _ = self.tt.draw_text_into(&mut self.fb, 20, 12, (w - 40) as f32, 18.0, &hdr, [140, 215, 255, 255]);

        let vp_top = 48i32;
        let vp_bot = (h.saturating_sub(52)) as i32;

        match self.activity {
            Activity::AnkiReview => {
                if let Some(doc) = &self.cached_doc {
                    self.fb.render_layout_document(
                        doc,
                        &self.media_dir,
                        &mut self.media_cache,
                        self.scroll_y,
                        self.pan_x,
                        self.zoom,
                        &mut self.tt,
                        vp_top,
                        vp_bot,
                    );
                } else {
                    let _ = self.tt.draw_text_into(
                        &mut self.fb,
                        28,
                        120,
                        (w - 56) as f32,
                        24.0,
                        "No due cards remaining in this deck.",
                        [130, 235, 165, 255],
                    );
                }
            }
            Activity::DeckSelect => {
                let mut y = 72i32;
                let _ = self.tt.draw_text_into(&mut self.fb, 28, y, (w - 56) as f32, 22.0, "Select Study Deck (Up/Down + Enter)", [230, 240, 250, 255]);
                y += 40;
                for (i, (_, name)) in self.decks.iter().enumerate() {
                    let bg = if i == self.selected_deck_idx { [46, 78, 118, 255] } else { [26, 32, 42, 255] };
                    self.fb.fill_rect(DirtyRect { x: 28, y: y as u32, w: w - 56, h: 40 }, bg);
                    let _ = self.tt.draw_text_into(&mut self.fb, 40, y + 8, (w - 80) as f32, 18.0, name, [240, 246, 252, 255]);
                    y += 48;
                }
            }
            Activity::Stats => {
                let st = self.backend.study_stats().ok();
                let (p50, p95, p99) = self.latency_percentiles_us();
                let lines = if let Some(s) = st {
                    vec![
                        format!("Total Notes:    {}", s.total_notes),
                        format!("Total Cards:    {}", s.total_cards),
                        format!("Total Revlogs:  {}", s.total_revlogs),
                        format!("Due Queue:      New={}  Learning={}  Review={}", s.due.new_count, s.due.learning_count, s.due.review_count),
                        format!("Action Latency: p50={:.2}ms  p95={:.2}ms  p99={:.2}ms", p50 as f64 / 1000.0, p95 as f64 / 1000.0, p99 as f64 / 1000.0),
                        format!("Media Cache:    {} KiB / {} KiB ({} items)", self.media_cache.used_bytes() / 1024, self.media_cache.max_bytes() / 1024, self.media_cache.len()),
                    ]
                } else {
                    vec!["Unable to read collection stats".to_string()]
                };
                let mut y = 76i32;
                for line in lines {
                    let dh = self.tt.draw_text_into(&mut self.fb, 28, y, (w - 56) as f32, 20.0, &line, [225, 236, 248, 255]);
                    y += dh + 12;
                }
            }
            Activity::PowerHud => {
                let t = &self.last_telemetry;
                let lines = vec![
                    format!("Process RAM:   PSS={:.2} MiB  RSS={:.2} MiB  VmHWM={:.2} MiB", t.proc.pss_kib as f64 / 1024.0, t.proc.rss_kib as f64 / 1024.0, t.proc.vm_hwm_kib as f64 / 1024.0),
                    format!("System RAM:    Avail={:.1} MiB / Total={:.1} MiB  SwapFree={:.1} MiB", t.mem_available_kib as f64 / 1024.0, t.mem_total_kib as f64 / 1024.0, t.swap_free_kib as f64 / 1024.0),
                    format!("Threads/Wake:  {} threads  VolCtxt={}  NonVolCtxt={}", t.proc.threads, t.proc.voluntary_ctxt_switches, t.proc.nonvoluntary_ctxt_switches),
                    format!("CPU Governor:  {}  Freqs(kHz)={:?}", t.cpu_governor.as_deref().unwrap_or("n/a"), t.cpu_freqs_khz),
                    format!("Battery/Power: {}% ({})  Power={:?} mW  AC={:?}", t.battery_capacity_pct.unwrap_or(-1), t.battery_status.as_deref().unwrap_or("n/a"), t.battery_power_mw, t.external_power_online),
                    format!("Display/WiFi:  Backlight={:?}/{:?}  Wi-Fi={}", t.backlight_brightness, t.backlight_max_brightness, t.wifi_operstate.as_deref().unwrap_or("n/a")),
                ];
                let mut y = 76i32;
                for line in lines {
                    let dh = self.tt.draw_text_into(&mut self.fb, 28, y, (w - 56) as f32, 18.0, &line, [170, 235, 200, 255]);
                    y += dh + 12;
                }
            }
            Activity::Settings => {
                let p = self.platform.profile();
                let lines = vec![
                    format!("Board Model:     {}", p.model_id),
                    format!("Display Spec:    {}x{} @ {}Hz", p.display.width, p.display.height, p.display.nominal_hz),
                    format!("Hardware RTC:    {}", p.has_verified_hw_rtc),
                    format!("Power Profile:   {:?}", self.platform.active_power_profile()),
                    format!("Text/Image Zoom: {:.2}x", self.zoom),
                    format!("Planned Modules: PDF Slides, Lecture Audio/JSON Transcripts, Offline NotebookLM, yt-dlp"),
                ];
                let mut y = 76i32;
                for line in lines {
                    let dh = self.tt.draw_text_into(&mut self.fb, 28, y, (w - 56) as f32, 18.0, &line, [220, 230, 242, 255]);
                    y += dh + 12;
                }
            }
        }

        // Footer bar
        self.fb.fill_rect(DirtyRect { x: 0, y: h - 52, w, h: 52 }, [28, 34, 46, 255]);
        let controls = if self.activity == Activity::AnkiReview && self.revealed {
            "[1] Again  [2] Hard  [3] Good  [4] Easy  [U] Undo  [H] Hint  [Z] Zoom  [J/K] Scroll"
        } else {
            "[Space] Reveal  [U] Undo  [H] Hint  [Z] Zoom  [J/K] Scroll  [D] Deck  [F1-F5] Views"
        };
        let _ = self.tt.draw_text_into(&mut self.fb, 20, (h - 46) as i32, (w - 40) as f32, 15.0, controls, [210, 220, 232, 255]);
        let _ = self.tt.draw_text_into(&mut self.fb, 20, (h - 24) as i32, (w - 40) as f32, 13.0, &self.status_msg, [155, 175, 195, 255]);
    }

    pub fn latency_percentiles_us(&self) -> (u64, u64, u64) {
        if self.latencies_us.is_empty() {
            return (0, 0, 0);
        }
        let mut s = self.latencies_us.clone();
        s.sort_unstable();
        (
            s[s.len() / 2],
            s[(s.len() * 95) / 100],
            s[(s.len() * 99) / 100],
        )
    }

    pub fn close(self) -> Result<(), String> {
        let mono = self.clock.mono_secs();
        self.backend.close(mono)
    }
}

/// Sums voluntary & nonvoluntary context switches across ALL threads in `/proc/self/task/*/status`.
pub fn sample_all_threads_ctxt_switches() -> (usize, u64, u64) {
    let m = ultrax_telemetry::sample_proc_metrics();
    (
        m.threads as usize,
        m.voluntary_ctxt_switches,
        m.nonvoluntary_ctxt_switches,
    )
}
