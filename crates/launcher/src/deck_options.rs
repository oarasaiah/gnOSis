//! Full Desktop-Anki Deck Options UI (`Activity::DeckOptions`) for gnOSis.
//! Covers Daily Limits, FSRS-6, Display Order, Burying & Lapses, Audio, Timers & Auto-Advance, and Presets.

use ultrax_anki_adapter::{format_steps, DeckOptionsSnapshot};
use ultrax_ui::theme::{TextScale, ThemePalette, TypeMetrics, TypeRole, RADIUS_MD};
use ultrax_ui::{DirtyRect, Framebuffer, TextAlign, TrueTypeRenderer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckOptionsTab {
    Limits,
    Fsrs,
    Order,
    Bury,
    Audio,
    Timers,
    Presets,
}

impl DeckOptionsTab {
    pub const ALL: [DeckOptionsTab; 7] = [
        DeckOptionsTab::Limits,
        DeckOptionsTab::Fsrs,
        DeckOptionsTab::Order,
        DeckOptionsTab::Bury,
        DeckOptionsTab::Audio,
        DeckOptionsTab::Timers,
        DeckOptionsTab::Presets,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Limits => "Limits",
            Self::Fsrs => "FSRS",
            Self::Order => "Order",
            Self::Bury => "Bury",
            Self::Audio => "Audio",
            Self::Timers => "Timers",
            Self::Presets => "Presets",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub fn prev(self) -> Self {
        let i = self.index();
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn next(self) -> Self {
        let i = self.index();
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeckOptionsEffect {
    None,
    Changed(String),
    OpenStepsOsk { is_relearn: bool, initial: String },
    OptimizeFsrs,
    SwitchPreset(i64),
    SavePreset { apply_to_children: bool },
    UnburyDeck,
    RequestResetDeck,
}

#[derive(Debug, Clone)]
pub struct DeckOptionsUiState {
    pub snap: DeckOptionsSnapshot,
    pub tab: DeckOptionsTab,
    pub row_idx: usize,
    pub dirty: bool,
    pub buried_count: usize,
}

impl DeckOptionsUiState {
    pub fn new(snap: DeckOptionsSnapshot, buried_count: usize) -> Self {
        Self {
            snap,
            tab: DeckOptionsTab::Limits,
            row_idx: 0,
            dirty: false,
            buried_count,
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows().len()
    }

    pub fn switch_tab(&mut self, next: DeckOptionsTab) {
        self.tab = next;
        self.row_idx = 0;
    }

    pub fn nav_up(&mut self) {
        self.row_idx = self.row_idx.saturating_sub(1);
    }

    pub fn nav_down(&mut self) {
        let max = self.row_count().saturating_sub(1);
        self.row_idx = (self.row_idx + 1).min(max);
    }

    /// Adjusts the focused setting with Left (-1) or Right (+1).
    pub fn adjust(&mut self, dir: i32) -> DeckOptionsEffect {
        let s = &mut self.snap;
        match (self.tab, self.row_idx) {
            // Limits
            (DeckOptionsTab::Limits, 0) => {
                s.new_per_day = step_u32(s.new_per_day, dir, 5, 0, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Preset new/day: {}", s.new_per_day))
            }
            (DeckOptionsTab::Limits, 1) => {
                s.reviews_per_day = step_u32(s.reviews_per_day, dir, 25, 0, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Preset reviews/day: {}", s.reviews_per_day))
            }
            (DeckOptionsTab::Limits, 2) => {
                s.deck_new_limit = step_opt_u32(s.deck_new_limit, dir, 5, 20, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Deck new/day: {}", fmt_opt_u32(s.deck_new_limit)))
            }
            (DeckOptionsTab::Limits, 3) => {
                s.deck_review_limit = step_opt_u32(s.deck_review_limit, dir, 25, 200, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Deck reviews/day: {}", fmt_opt_u32(s.deck_review_limit)))
            }
            (DeckOptionsTab::Limits, 4) => {
                s.today_new_limit = step_opt_u32(s.today_new_limit, dir, 5, 20, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Today new/day: {}", fmt_opt_u32(s.today_new_limit)))
            }
            (DeckOptionsTab::Limits, 5) => {
                s.today_review_limit = step_opt_u32(s.today_review_limit, dir, 25, 200, 9999);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Today reviews/day: {}", fmt_opt_u32(s.today_review_limit)))
            }
            (DeckOptionsTab::Limits, 6) => {
                s.new_cards_ignore_review_limit = !s.new_cards_ignore_review_limit;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("New ignore review limit: {}", on_off(s.new_cards_ignore_review_limit)))
            }
            (DeckOptionsTab::Limits, 7) => {
                s.apply_all_parent_limits = !s.apply_all_parent_limits;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Limits start from top: {}", on_off(s.apply_all_parent_limits)))
            }

            // FSRS
            (DeckOptionsTab::Fsrs, 0) => {
                s.fsrs_enabled = !s.fsrs_enabled;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("FSRS: {}", on_off(s.fsrs_enabled)))
            }
            (DeckOptionsTab::Fsrs, 1) => {
                let next = ((s.desired_retention * 100.0).round() as i32 + dir).clamp(70, 97);
                s.desired_retention = (next as f32) / 100.0;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Desired retention: {:.0}%", s.desired_retention * 100.0))
            }
            (DeckOptionsTab::Fsrs, 2) => {
                const IVLS: [u32; 9] = [30, 60, 90, 180, 365, 730, 1825, 3650, 36500];
                let pos = IVLS.iter().position(|&v| v >= s.maximum_review_interval).unwrap_or(IVLS.len() - 1);
                let next = (pos as i32 + dir).clamp(0, (IVLS.len() - 1) as i32) as usize;
                s.maximum_review_interval = IVLS[next];
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Max interval: {} d", s.maximum_review_interval))
            }
            (DeckOptionsTab::Fsrs, 3) => {
                let next = ((s.historical_retention * 100.0).round() as i32 + dir).clamp(70, 97);
                s.historical_retention = (next as f32) / 100.0;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Historical retention: {:.0}%", s.historical_retention * 100.0))
            }
            (DeckOptionsTab::Fsrs, 4) => {
                s.fsrs_reschedule = !s.fsrs_reschedule;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Reschedule on save: {}", on_off(s.fsrs_reschedule)))
            }
            (DeckOptionsTab::Fsrs, 7..=13) => {
                let day = self.row_idx - 7;
                let cur = s.easy_days_percentages[day];
                let idx = if cur < 0.25 { 0i32 } else if cur < 0.75 { 1 } else { 2 };
                let next = (idx + dir).rem_euclid(3);
                s.easy_days_percentages[day] = match next {
                    0 => 0.0,
                    1 => 0.5,
                    _ => 1.0,
                };
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Easy day {}: {}", day_name(day), easy_day_label(s.easy_days_percentages[day])))
            }

            // Display Order
            (DeckOptionsTab::Order, 0) => {
                const GATHER: [i32; 6] = [0, 5, 1, 2, 3, 4];
                let pos = GATHER.iter().position(|&v| v == s.new_card_gather_priority).unwrap_or(0);
                s.new_card_gather_priority = GATHER[(pos as i32 + dir).rem_euclid(GATHER.len() as i32) as usize];
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Gather order: {}", gather_label(s.new_card_gather_priority)))
            }
            (DeckOptionsTab::Order, 1) => {
                s.new_card_sort_order = (s.new_card_sort_order + dir).rem_euclid(5);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("New sort: {}", new_sort_label(s.new_card_sort_order)))
            }
            (DeckOptionsTab::Order, 2) => {
                s.new_mix = (s.new_mix + dir).rem_euclid(3);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("New/review order: {}", mix_label(s.new_mix)))
            }
            (DeckOptionsTab::Order, 3) => {
                s.interday_learning_mix = (s.interday_learning_mix + dir).rem_euclid(3);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Interday learn/rev: {}", mix_label(s.interday_learning_mix)))
            }
            (DeckOptionsTab::Order, 4) => {
                const REV: [i32; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 11, 12, 8, 9, 10];
                let pos = REV.iter().position(|&v| v == s.review_order).unwrap_or(0);
                s.review_order = REV[(pos as i32 + dir).rem_euclid(REV.len() as i32) as usize];
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Review sort: {}", review_order_label(s.review_order)))
            }

            // Bury & Lapses
            (DeckOptionsTab::Bury, 0) => {
                s.bury_new = !s.bury_new;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Bury new siblings: {}", on_off(s.bury_new)))
            }
            (DeckOptionsTab::Bury, 1) => {
                s.bury_reviews = !s.bury_reviews;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Bury review siblings: {}", on_off(s.bury_reviews)))
            }
            (DeckOptionsTab::Bury, 2) => {
                s.bury_interday_learning = !s.bury_interday_learning;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Bury interday learning: {}", on_off(s.bury_interday_learning)))
            }
            (DeckOptionsTab::Bury, 5) => {
                s.new_card_insert_order = if s.new_card_insert_order == 0 { 1 } else { 0 };
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Insertion order: {}", if s.new_card_insert_order == 0 { "Sequential" } else { "Random" }))
            }
            (DeckOptionsTab::Bury, 6) => {
                s.leech_threshold = step_u32(s.leech_threshold, dir, 1, 2, 30);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Leech threshold: {}", s.leech_threshold))
            }
            (DeckOptionsTab::Bury, 7) => {
                s.leech_action = if s.leech_action == 0 { 1 } else { 0 };
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Leech action: {}", if s.leech_action == 0 { "Suspend card" } else { "Tag only" }))
            }

            // Audio
            (DeckOptionsTab::Audio, 0) => {
                s.disable_autoplay = !s.disable_autoplay;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Autoplay audio: {}", on_off(!s.disable_autoplay)))
            }
            (DeckOptionsTab::Audio, 1) => {
                s.skip_question_when_replaying_answer = !s.skip_question_when_replaying_answer;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Skip Q on replay: {}", on_off(s.skip_question_when_replaying_answer)))
            }

            // Timers
            (DeckOptionsTab::Timers, 0) => {
                s.cap_answer_time_to_secs = step_u32(s.cap_answer_time_to_secs, dir, 10, 10, 3600);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Max answer time: {}s", s.cap_answer_time_to_secs))
            }
            (DeckOptionsTab::Timers, 1) => {
                s.show_timer = !s.show_timer;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Show timer: {}", on_off(s.show_timer)))
            }
            (DeckOptionsTab::Timers, 2) => {
                s.stop_timer_on_answer = !s.stop_timer_on_answer;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Stop timer on answer: {}", on_off(s.stop_timer_on_answer)))
            }
            (DeckOptionsTab::Timers, 3) => {
                let next = (s.seconds_to_show_question.round() as i32 + dir * 2).clamp(0, 120);
                s.seconds_to_show_question = next as f32;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Auto-advance Q: {}", fmt_secs(s.seconds_to_show_question)))
            }
            (DeckOptionsTab::Timers, 4) => {
                s.question_action = if s.question_action == 0 { 1 } else { 0 };
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Q action: {}", q_action_label(s.question_action)))
            }
            (DeckOptionsTab::Timers, 5) => {
                let next = (s.seconds_to_show_answer.round() as i32 + dir * 2).clamp(0, 120);
                s.seconds_to_show_answer = next as f32;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Auto-advance A: {}", fmt_secs(s.seconds_to_show_answer)))
            }
            (DeckOptionsTab::Timers, 6) => {
                s.answer_action = (s.answer_action + dir).rem_euclid(5);
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("A action: {}", a_action_label(s.answer_action)))
            }
            (DeckOptionsTab::Timers, 7) => {
                s.wait_for_audio = !s.wait_for_audio;
                self.dirty = true;
                DeckOptionsEffect::Changed(format!("Wait for audio: {}", on_off(s.wait_for_audio)))
            }

            // Presets
            (DeckOptionsTab::Presets, 0) if s.all_presets.len() > 1 => {
                let pos = s.all_presets.iter().position(|(id, _, _)| *id == s.preset_id).unwrap_or(0);
                let next = (pos as i32 + dir).rem_euclid(s.all_presets.len() as i32) as usize;
                DeckOptionsEffect::SwitchPreset(s.all_presets[next].0)
            }
            _ => DeckOptionsEffect::None,
        }
    }

    pub fn confirm(&mut self) -> DeckOptionsEffect {
        match (self.tab, self.row_idx) {
            (DeckOptionsTab::Fsrs, 5) => DeckOptionsEffect::OptimizeFsrs,
            (DeckOptionsTab::Fsrs, 6) => {
                self.snap.fsrs_params.clear();
                self.dirty = true;
                DeckOptionsEffect::Changed("FSRS parameters reset to defaults".into())
            }
            (DeckOptionsTab::Bury, 3) => DeckOptionsEffect::OpenStepsOsk {
                is_relearn: false,
                initial: format_steps(&self.snap.learn_steps),
            },
            (DeckOptionsTab::Bury, 4) => DeckOptionsEffect::OpenStepsOsk {
                is_relearn: true,
                initial: format_steps(&self.snap.relearn_steps),
            },
            (DeckOptionsTab::Presets, 1) => DeckOptionsEffect::SavePreset { apply_to_children: false },
            (DeckOptionsTab::Presets, 2) => DeckOptionsEffect::SavePreset { apply_to_children: true },
            (DeckOptionsTab::Presets, 3) => DeckOptionsEffect::UnburyDeck,
            (DeckOptionsTab::Presets, 4) => DeckOptionsEffect::RequestResetDeck,
            _ => self.adjust(1),
        }
    }

    pub fn rows(&self) -> Vec<(String, String)> {
        let s = &self.snap;
        match self.tab {
            DeckOptionsTab::Limits => vec![
                ("New cards / day (preset)".into(), s.new_per_day.to_string()),
                ("Max reviews / day (preset)".into(), s.reviews_per_day.to_string()),
                ("New cards / day (this deck)".into(), fmt_opt_u32(s.deck_new_limit)),
                ("Max reviews / day (this deck)".into(), fmt_opt_u32(s.deck_review_limit)),
                ("New cards / day (today only)".into(), fmt_opt_u32(s.today_new_limit)),
                ("Max reviews / day (today only)".into(), fmt_opt_u32(s.today_review_limit)),
                ("New cards ignore review limit".into(), on_off(s.new_cards_ignore_review_limit).into()),
                ("Limits start from top".into(), on_off(s.apply_all_parent_limits).into()),
            ],
            DeckOptionsTab::Fsrs => {
                let mut v = vec![
                    ("Enable FSRS".into(), on_off(s.fsrs_enabled).into()),
                    ("Desired retention".into(), format!("{:.0}%", s.desired_retention * 100.0)),
                    ("Maximum interval".into(), format!("{} days", s.maximum_review_interval)),
                    ("Historical retention".into(), format!("{:.0}%", s.historical_retention * 100.0)),
                    ("Reschedule cards on save".into(), on_off(s.fsrs_reschedule).into()),
                    ("Optimize FSRS parameters".into(), if s.days_since_last_fsrs_optimize > 0 { format!("Run ({}d ago)", s.days_since_last_fsrs_optimize) } else { "Run optimizer >".into() }),
                    ("Reset FSRS parameters".into(), if s.fsrs_params.is_empty() { "Defaults".into() } else { format!("{} weights >", s.fsrs_params.len()) }),
                ];
                for d in 0..7 {
                    v.push((format!("Easy day: {}", day_name(d)), easy_day_label(s.easy_days_percentages[d]).into()));
                }
                v
            }
            DeckOptionsTab::Order => vec![
                ("New card gather order".into(), gather_label(s.new_card_gather_priority).into()),
                ("New card sort order".into(), new_sort_label(s.new_card_sort_order).into()),
                ("New / review order".into(), mix_label(s.new_mix).into()),
                ("Interday learning / review".into(), mix_label(s.interday_learning_mix).into()),
                ("Review sort order".into(), review_order_label(s.review_order).into()),
            ],
            DeckOptionsTab::Bury => vec![
                ("Bury new siblings".into(), on_off(s.bury_new).into()),
                ("Bury review siblings".into(), on_off(s.bury_reviews).into()),
                ("Bury interday learning siblings".into(), on_off(s.bury_interday_learning).into()),
                ("Learning steps".into(), format!("{} >", format_steps(&s.learn_steps))),
                ("Relearning steps".into(), format!("{} >", format_steps(&s.relearn_steps))),
                ("Insertion order".into(), if s.new_card_insert_order == 0 { "Sequential" } else { "Random" }.into()),
                ("Leech threshold".into(), format!("{} lapses", s.leech_threshold)),
                ("Leech action".into(), if s.leech_action == 0 { "Suspend card" } else { "Tag only" }.into()),
            ],
            DeckOptionsTab::Audio => vec![
                ("Autoplay card audio".into(), on_off(!s.disable_autoplay).into()),
                ("Skip question when replaying answer".into(), on_off(s.skip_question_when_replaying_answer).into()),
            ],
            DeckOptionsTab::Timers => vec![
                ("Maximum answer seconds".into(), format!("{}s", s.cap_answer_time_to_secs)),
                ("Show answer timer".into(), on_off(s.show_timer).into()),
                ("Stop timer on answer".into(), on_off(s.stop_timer_on_answer).into()),
                ("Auto-advance: show question".into(), fmt_secs(s.seconds_to_show_question)),
                ("Auto-advance: question action".into(), q_action_label(s.question_action).into()),
                ("Auto-advance: show answer".into(), fmt_secs(s.seconds_to_show_answer)),
                ("Auto-advance: answer action".into(), a_action_label(s.answer_action).into()),
                ("Auto-advance: wait for audio".into(), on_off(s.wait_for_audio).into()),
            ],
            DeckOptionsTab::Presets => vec![
                ("Active preset".into(), format!("{} ({} decks)", s.preset_name, s.preset_use_count)),
                ("Save changes to preset".into(), if self.dirty { "Unsaved *" } else { "Saved" }.into()),
                ("Save & apply to all subdecks".into(), "Apply >".into()),
                ("Unbury buried cards in deck".into(), format!("{} buried >", self.buried_count)),
                ("Reset deck progress".into(), "Reset >".into()),
            ],
        }
    }

    pub fn render(
        &self,
        fb: &mut Framebuffer,
        tt: &mut TrueTypeRenderer,
        pal: &ThemePalette,
        text_scale: TextScale,
    ) {
        let w = fb.width();
        let h = fb.height();
        let compact = w < 640 || h < 520;
        let m = if compact {
            if w <= 360 { 8u32 } else { 16u32 }
        } else {
            48u32
        };
        let avail_w = w.saturating_sub(m.saturating_mul(2)).max(1);
        let hd = TypeMetrics::for_role(TypeRole::Heading, text_scale);
        let rw = TypeMetrics::for_role(TypeRole::Row, text_scale);
        let mt = TypeMetrics::for_role(TypeRole::Meta, text_scale);

        let title_y = if compact { 30u32 } else { 52u32 };
        let title_px = if compact {
            (hd.px * 0.48).clamp(14.0, 20.0)
        } else {
            hd.px * 0.85
        };
        let title_lh = (title_px * 1.25).ceil();
        let save_px = if compact {
            (mt.px * 0.72).clamp(11.0, 16.0)
        } else {
            mt.px
        };
        let save_lh = (save_px * 1.25).ceil();
        let save_w = if compact {
            (avail_w / 4).clamp(48, 88).min(avail_w)
        } else {
            132u32.min(avail_w / 3).max(1)
        };
        let title_w = avail_w.saturating_sub(save_w.saturating_add(8)).max(1);
        let save_x = m.saturating_add(avail_w.saturating_sub(save_w));
        let save_y = title_y.saturating_add(if compact { 2 } else { 10 });

        let title = format!("Deck Options · {}", crate::app::normalize_deck_name_display(&self.snap.deck_name));
        let _ = tt.draw_text_single_line(
            fb,
            m as i32,
            title_y as i32,
            title_w as f32,
            title_px,
            title_lh,
            600,
            TextAlign::Left,
            &title,
            pal.text_primary,
            title_y.saturating_sub(4) as i32,
            title_y.saturating_add(title_lh as u32).saturating_add(6).min(h) as i32,
        );
        let save_lbl = if self.dirty { "Unsaved" } else { "Saved" };
        let _ = tt.draw_text_single_line(
            fb,
            save_x as i32,
            save_y as i32,
            save_w as f32,
            save_px,
            save_lh,
            600,
            TextAlign::Right,
            save_lbl,
            if self.dirty { pal.accent_solid } else { pal.text_secondary },
            save_y.saturating_sub(4) as i32,
            save_y.saturating_add(save_lh as u32).saturating_add(6).min(h) as i32,
        );

        // 7-tab strip (L1 / R1 to switch) — safe width math across 320x240..1280x720
        let tab_y = if compact { 56u32 } else { 108u32 };
        let tab_h = if compact { 24u32 } else { 40u32 };
        let gap = if compact {
            if w <= 360 { 2u32 } else { 4u32 }
        } else {
            8u32
        };
        let tab_count = DeckOptionsTab::ALL.len() as u32;
        let total_gaps = gap.saturating_mul(tab_count.saturating_sub(1));
        let tab_w = (avail_w.saturating_sub(total_gaps) / tab_count).max(1);
        let tab_px = if compact {
            (mt.px * 0.56).clamp(10.0, 14.0)
        } else {
            mt.px * 0.92
        };
        let tab_lh = (tab_px * 1.2).ceil();
        let tab_pad = if tab_w >= 16 {
            if compact { 2u32 } else { 4u32 }
        } else {
            0u32
        };
        let tab_text_y = tab_y.saturating_add(tab_h.saturating_sub(tab_lh as u32) / 2);
        for (i, t) in DeckOptionsTab::ALL.iter().enumerate() {
            let x = m.saturating_add((i as u32).saturating_mul(tab_w.saturating_add(gap)));
            let active = *t == self.tab;
            let rect = DirtyRect { x, y: tab_y, w: tab_w, h: tab_h };
            fb.fill_rounded_rect(rect, RADIUS_MD, if active { pal.accent_solid } else { pal.bg_surface });
            let fg = if active { [255, 255, 255, 255] } else { pal.text_secondary };
            let _ = tt.draw_text_single_line(
                fb,
                x.saturating_add(tab_pad) as i32,
                tab_text_y as i32,
                tab_w.saturating_sub(tab_pad.saturating_mul(2)).max(1) as f32,
                tab_px,
                tab_lh,
                if active { 600 } else { 400 },
                TextAlign::Center,
                t.label(),
                fg,
                tab_y as i32,
                tab_y.saturating_add(tab_h).min(h) as i32,
            );
        }

        // Scrollable rows (up to 8 visible; clamp focused index so focus is always visible)
        let rows = self.rows();
        let clamped_idx = if rows.is_empty() { 0 } else { self.row_idx.min(rows.len() - 1) };
        let row_y0 = tab_y
            .saturating_add(tab_h)
            .saturating_add(if compact { 6 } else { 18 });
        let footer_h = if compact { 22u32 } else { 46u32 };
        let row_h = if compact {
            if h <= 280 { 30u32 } else { 44u32 }
        } else {
            60u32
        };
        let row_gap = if compact { 4u32 } else { 6u32 };
        let row_step = row_h.saturating_add(row_gap);
        let rows_avail_h = h.saturating_sub(row_y0.saturating_add(footer_h));
        let max_vis = (rows_avail_h / row_step.max(1)).clamp(1, 8) as usize;
        let start = if clamped_idx >= max_vis { clamped_idx + 1 - max_vis } else { 0 };

        let pad_x = if compact { 8u32 } else { 20u32 };
        let col_gap = if compact { 8u32 } else { 16u32 };
        let inner_w = avail_w.saturating_sub(pad_x.saturating_mul(2)).max(1);
        let val_w = if compact {
            (inner_w.saturating_mul(42) / 100).max(1)
        } else {
            290u32.min(inner_w / 2).max(1)
        };
        let lbl_w = inner_w.saturating_sub(val_w.saturating_add(col_gap)).max(1);
        let lbl_x = m.saturating_add(pad_x);
        let val_x = m.saturating_add(avail_w.saturating_sub(pad_x.saturating_add(val_w)));
        let lbl_px = if compact {
            (rw.px * 0.56).clamp(11.0, 17.0)
        } else {
            rw.px * 0.92
        };
        let lbl_lh = (lbl_px * 1.25).ceil();
        let val_px = if compact {
            (mt.px * 0.65).clamp(11.0, 16.0)
        } else {
            mt.px
        };
        let val_lh = (val_px * 1.25).ceil();

        let mut y = row_y0;
        for i in start..(start + max_vis).min(rows.len()) {
            let (label, value) = &rows[i];
            let focused = i == clamped_idx;
            let is_destructive = self.tab == DeckOptionsTab::Presets && i == 4;
            let rect = DirtyRect { x: m, y, w: avail_w, h: row_h };
            fb.fill_rounded_rect(rect, RADIUS_MD, if focused { pal.focus_fill } else { pal.bg_canvas });
            if focused {
                fb.stroke_rounded_rect_inset(rect, RADIUS_MD, 2.0, pal.focus_ring);
            } else {
                fb.draw_hline(m, y.saturating_add(row_h.saturating_sub(1)), avail_w, pal.border_subtle);
            }
            let lbl_col = if is_destructive { pal.status_error } else { pal.text_primary };
            let val_col = if is_destructive {
                pal.status_error
            } else if focused {
                pal.accent_solid
            } else {
                pal.text_secondary
            };
            let lbl_ty = y.saturating_add(row_h.saturating_sub(lbl_lh as u32) / 2);
            let val_ty = y.saturating_add(row_h.saturating_sub(val_lh as u32) / 2);
            let clip_y1 = y.saturating_add(row_h).min(h) as i32;
            let _ = tt.draw_text_single_line(
                fb,
                lbl_x as i32,
                lbl_ty as i32,
                lbl_w as f32,
                lbl_px,
                lbl_lh,
                400,
                TextAlign::Left,
                label,
                lbl_col,
                y as i32,
                clip_y1,
            );
            let _ = tt.draw_text_single_line(
                fb,
                val_x as i32,
                val_ty as i32,
                val_w as f32,
                val_px,
                val_lh,
                600,
                TextAlign::Right,
                value,
                val_col,
                y as i32,
                clip_y1,
            );
            y = y.saturating_add(row_step);
        }

        // Footer legend
        let footer_px = if compact {
            (mt.px * 0.58).clamp(10.0, 14.0)
        } else {
            mt.px * 0.9
        };
        let footer_lh = (footer_px * 1.25).ceil();
        let footer_top = h.saturating_sub(footer_h);
        let footer_y = footer_top.saturating_add(footer_h.saturating_sub(footer_lh as u32) / 2);
        let footer_txt = if w < 540 {
            "[L1/R1] Tab · [</>] Adj · [A] Edit · [B] Save"
        } else {
            "[L1/R1] Switch tab   [Left/Right] Adjust   [A] Edit / Run   [B] Save & Back"
        };
        let _ = tt.draw_text_single_line(
            fb,
            m as i32,
            footer_y as i32,
            avail_w as f32,
            footer_px,
            footer_lh,
            400,
            TextAlign::Center,
            footer_txt,
            pal.text_secondary,
            footer_top as i32,
            h as i32,
        );
    }
}

fn on_off(b: bool) -> &'static str {
    if b { "On" } else { "Off" }
}

fn step_u32(cur: u32, dir: i32, step: u32, min: u32, max: u32) -> u32 {
    if dir >= 0 {
        cur.saturating_add(step).min(max)
    } else {
        cur.saturating_sub(step).max(min)
    }
}

fn step_opt_u32(cur: Option<u32>, dir: i32, step: u32, default_val: u32, max: u32) -> Option<u32> {
    match cur {
        None => {
            if dir > 0 { Some(default_val) } else { None }
        }
        Some(v) => {
            if dir < 0 && v <= step {
                None
            } else {
                Some(step_u32(v, dir, step, 0, max))
            }
        }
    }
}

fn fmt_opt_u32(v: Option<u32>) -> String {
    match v {
        None => "Inherit".into(),
        Some(n) => n.to_string(),
    }
}

fn fmt_secs(s: f32) -> String {
    if s <= 0.01 { "Off".into() } else { format!("{}s", s.round() as u32) }
}

fn day_name(d: usize) -> &'static str {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][d % 7]
}

fn easy_day_label(v: f32) -> &'static str {
    if v < 0.25 { "Minimum" } else if v < 0.75 { "Reduced" } else { "Normal" }
}

fn gather_label(v: i32) -> &'static str {
    match v {
        0 => "Deck",
        5 => "Deck, random notes",
        1 => "Ascending position",
        2 => "Descending position",
        3 => "Random notes",
        4 => "Random cards",
        _ => "Deck",
    }
}

fn new_sort_label(v: i32) -> &'static str {
    match v {
        0 => "Card type, then gather",
        1 => "Order gathered",
        2 => "Card type, then random",
        3 => "Random note, then type",
        4 => "Random",
        _ => "Order gathered",
    }
}

fn mix_label(v: i32) -> &'static str {
    match v {
        0 => "Mix with reviews",
        1 => "Show after reviews",
        2 => "Show before reviews",
        _ => "Mix with reviews",
    }
}

fn review_order_label(v: i32) -> &'static str {
    match v {
        0 => "Due date, then random",
        1 => "Due date, then deck",
        2 => "Deck, then due date",
        3 => "Ascending intervals",
        4 => "Descending intervals",
        5 => "Ascending ease",
        6 => "Descending ease",
        7 => "Ascending retrievability",
        11 => "Descending retrievability",
        12 => "Relative overdueness",
        8 => "Random",
        9 => "Order added",
        10 => "Reverse order added",
        _ => "Due date, then random",
    }
}

fn q_action_label(v: i32) -> &'static str {
    if v == 0 { "Show answer" } else { "Show reminder" }
}

fn a_action_label(v: i32) -> &'static str {
    match v {
        0 => "Bury card",
        1 => "Answer Again",
        2 => "Answer Good",
        3 => "Answer Hard",
        _ => "Show reminder",
    }
}
