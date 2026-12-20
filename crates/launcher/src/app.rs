//! Single unified backend-driven study application shared by handheld, TTY, minifb GUI,
//! localhost browser preview, and E2E verification (R02-R07, R18, R23, R26).

use std::path::{Path, PathBuf};
use std::time::Instant;

use ultrax_anki_adapter::{DueCounts, PresentedCard, StudyBackend, StudyClock, StudyGrade};
use ultrax_ui::{DirtyRect, Framebuffer, TrueTypeRenderer, SCREEN_H, SCREEN_W};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    Reveal,
    Grade(StudyGrade),
    Undo,
    Flag(u32),
    Suspend,
    Bury,
    ScrollUp,
    ScrollDown,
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
    pub backend: StudyBackend,
    pub clock: Box<dyn StudyClock>,
    pub media_dir: PathBuf,
    pub current_card: Option<PresentedCard>,
    pub revealed: bool,
    pub scroll_y: i32,
    pub zoom: f32,
    pub hints_expanded: bool,
    pub status_msg: String,
    pub last_action_us: u64,
    pub latencies_us: Vec<u64>,
    pub review_start: Instant,
    pub fb: Framebuffer,
    pub tt: TrueTypeRenderer,
}

impl StudyApp {
    /// Opens a real or disposable Anki collection without ever auto-seeding it.
    pub fn open(col_dir: &Path, clock: Box<dyn StudyClock>) -> Result<Self, String> {
        let col_path = col_dir.join("collection.anki2");
        let ckpt_path = col_dir.join("clock.ckpt");
        let media_dir = col_dir.join("collection.media");
        let mut backend = StudyBackend::open_with_wall_hint(&col_path, &ckpt_path, clock.mono_secs(), Some(clock.wall_unix_secs()))?;
        let current_card = backend.peek_current_card()?;
        let status_msg = match &current_card {
            Some(c) => format!("Loaded deck '{}' — Card #{}", c.deck_name, c.card_id.0),
            None => "Collection open — no due cards in current deck".to_string(),
        };
        let mut app = Self {
            backend,
            clock,
            media_dir,
            current_card,
            revealed: false,
            scroll_y: 0,
            zoom: 1.0,
            hints_expanded: false,
            status_msg,
            last_action_us: 0,
            latencies_us: Vec::new(),
            review_start: Instant::now(),
            fb: Framebuffer::new(),
            tt: TrueTypeRenderer::load_default(),
        };
        app.render_frame();
        Ok(app)
    }

    pub fn due_counts(&mut self) -> DueCounts {
        self.backend.due_counts().unwrap_or(DueCounts {
            new_count: 0,
            learning_count: 0,
            review_count: 0,
        })
    }

    pub fn refresh_current_card(&mut self) -> Result<(), String> {
        self.current_card = self.backend.peek_current_card()?;
        self.revealed = false;
        self.scroll_y = 0;
        self.hints_expanded = false;
        self.review_start = Instant::now();
        Ok(())
    }

    pub fn handle_action(&mut self, action: AppAction) -> ActionOutcome {
        let t0 = Instant::now();
        let res: Result<String, String> = (|| match action {
            AppAction::Reveal => {
                if self.current_card.is_some() {
                    self.revealed = true;
                    Ok("Answer revealed — ready to grade (1-4)".into())
                } else {
                    Err("No active card to reveal".into())
                }
            }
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
                    Ok(format!("Set flag {f} on card #{}", cid.0))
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
                self.scroll_y = (self.scroll_y - 80).max(0);
                Ok(format!("Scrolled up (y={})", self.scroll_y))
            }
            AppAction::ScrollDown => {
                self.scroll_y = (self.scroll_y + 80).min(1200);
                Ok(format!("Scrolled down (y={})", self.scroll_y))
            }
            AppAction::ToggleZoom => {
                self.zoom = if self.zoom < 1.25 { 1.4 } else { 1.0 };
                Ok(format!("Zoom set to {:.1}x", self.zoom))
            }
            AppAction::ToggleHints => {
                self.hints_expanded = !self.hints_expanded;
                Ok(format!("Hints expanded = {}", self.hints_expanded))
            }
            AppAction::NextDeck => {
                let decks = self.backend.list_decks()?;
                if decks.is_empty() {
                    Err("No decks found".into())
                } else {
                    let cur_id = self.current_card.as_ref().map(|c| c.deck_id);
                    let next_idx = cur_id
                        .and_then(|id| decks.iter().position(|(d, _)| *d == id))
                        .map(|i| (i + 1) % decks.len())
                        .unwrap_or(0);
                    let (did, name) = &decks[next_idx];
                    self.backend.select_deck(*did)?;
                    self.refresh_current_card()?;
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

    pub fn render_frame(&mut self) {
        let bg = [18, 22, 28, 255];
        self.fb.fill_rect(DirtyRect { x: 0, y: 0, w: SCREEN_W, h: SCREEN_H }, bg);
        // Header bar
        self.fb.fill_rect(DirtyRect { x: 0, y: 0, w: SCREEN_W, h: 48 }, [28, 34, 46, 255]);
        let due = self.due_counts();
        let hdr = match &self.current_card {
            Some(c) => format!(
                "{}  |  Card #{}  |  New:{} Lrn:{} Rev:{}  |  Zoom:{:.1}x",
                c.deck_name, c.card_id.0, due.new_count, due.learning_count, due.review_count, self.zoom
            ),
            None => format!("R36 Ultra X Study OS  |  All Due Cards Complete (New:{} Lrn:{} Rev:{})", due.new_count, due.learning_count, due.review_count),
        };
        self.tt.draw_text_into(&mut self.fb, 20, 12, 980.0, 18.0, &hdr, [140, 215, 255, 255]);

        // Card body rendered through real ultrax-render LayoutDocument pipeline
        if let Some(card) = &self.current_card {
            let html = if self.revealed {
                &card.answer_html
            } else {
                &card.question_html
            };
            let doc = ultrax_render::parse_html_document(html, &card.css, self.hints_expanded);
            self.fb.render_layout_document(&doc, &self.media_dir, self.scroll_y, self.zoom, &mut self.tt);
        } else {
            self.tt.draw_text_into(&mut self.fb, 28, 120, 960.0, 24.0, "No due cards remaining in this deck.", [130, 235, 165, 255]);
        }

        // Footer bar
        self.fb.fill_rect(DirtyRect { x: 0, y: SCREEN_H - 52, w: SCREEN_W, h: 52 }, [28, 34, 46, 255]);
        let controls = if self.revealed {
            "[1] Again   [2] Hard   [3] Good   [4] Easy   [U] Undo   [H] Hint   [Z] Zoom   [J/K] Scroll"
        } else {
            "[Space/Enter] Reveal Answer   [U] Undo   [H] Hint   [Z] Zoom   [J/K] Scroll   [F] Flag"
        };
        self.tt.draw_text_into(&mut self.fb, 20, (SCREEN_H - 46) as i32, 980.0, 15.0, controls, [210, 220, 232, 255]);
        self.tt.draw_text_into(&mut self.fb, 20, (SCREEN_H - 24) as i32, 980.0, 13.0, &self.status_msg, [155, 175, 195, 255]);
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
    let mut threads = 0usize;
    let mut vol = 0u64;
    let mut nonvol = 0u64;
    if let Ok(rd) = std::fs::read_dir("/proc/self/task") {
        for ent in rd.flatten() {
            threads += 1;
            if let Ok(st) = std::fs::read_to_string(ent.path().join("status")) {
                for line in st.lines() {
                    if let Some(r) = line.strip_prefix("voluntary_ctxt_switches:") {
                        vol = vol.saturating_add(r.trim().parse().unwrap_or(0));
                    } else if let Some(r) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
                        nonvol = nonvol.saturating_add(r.trim().parse().unwrap_or(0));
                    }
                }
            }
        }
    }
    (threads, vol, nonvol)
}
