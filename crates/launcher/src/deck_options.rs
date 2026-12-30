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

pub const DIRTY_PRESET_SWITCH_MSG: &str =
    "Unsaved edits: use 'Save changes to preset' first";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeckOptionsEffect {
    None,
    Changed(String),
    Blocked(String),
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
                if self.dirty {
                    return DeckOptionsEffect::Blocked(DIRTY_PRESET_SWITCH_MSG.into());
                }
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

    fn focused_action_kind(&self) -> RowActionKind {
        match (self.tab, self.row_idx) {
            (DeckOptionsTab::Fsrs, 5) => RowActionKind::OptimizeFsrs,
            (DeckOptionsTab::Fsrs, 6) => RowActionKind::ResetFsrs,
            (DeckOptionsTab::Bury, 3) | (DeckOptionsTab::Bury, 4) => RowActionKind::EditSteps,
            (DeckOptionsTab::Presets, 0) => {
                if self.snap.all_presets.len() <= 1 {
                    RowActionKind::SinglePreset
                } else if self.dirty {
                    RowActionKind::SwitchPresetDirty
                } else {
                    RowActionKind::SwitchPreset
                }
            }
            (DeckOptionsTab::Presets, 1) => RowActionKind::SavePreset,
            (DeckOptionsTab::Presets, 2) => RowActionKind::ApplySubdecks,
            (DeckOptionsTab::Presets, 3) => RowActionKind::UnburyDeck,
            (DeckOptionsTab::Presets, 4) => RowActionKind::ResetDeckConfirm,
            _ => RowActionKind::Adjust,
        }
    }

    pub fn footer_text(&self, tt: &mut TrueTypeRenderer, max_w: f32, px: f32) -> &'static str {
        fit_footer_text(tt, max_w, px, footer_candidates(self.focused_action_kind(), self.dirty))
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
        let dm = DeckOptionsMetrics::compute(w, h, text_scale);
        let save_lbl = if self.dirty { "Unsaved" } else { "Saved" };
        let save_w = (tt.measure_text_width(dm.save_px, 600, save_lbl).ceil() as u32 + 4)
            .min(dm.avail_w / 3)
            .max(1);
        let title_w = dm.avail_w.saturating_sub(save_w.saturating_add(8)).max(1);
        let save_x = dm.m.saturating_add(dm.avail_w.saturating_sub(save_w));
        let save_y = dm.title_y.saturating_add(if dm.compact { 2 } else { 10 });

        let title = format!("Deck Options · {}", crate::app::normalize_deck_name_display(&self.snap.deck_name));
        let _ = tt.draw_text_single_line(
            fb,
            dm.m as i32,
            dm.title_y as i32,
            title_w as f32,
            dm.title_px,
            dm.title_lh,
            600,
            TextAlign::Left,
            &title,
            pal.text_primary,
            dm.title_y.saturating_sub(4) as i32,
            dm.title_y.saturating_add(dm.title_lh as u32).saturating_add(6).min(h) as i32,
        );
        let _ = tt.draw_text_single_line(
            fb,
            save_x as i32,
            save_y as i32,
            save_w as f32,
            dm.save_px,
            dm.save_lh,
            600,
            TextAlign::Right,
            save_lbl,
            if self.dirty { pal.accent_solid } else { pal.text_secondary },
            save_y.saturating_sub(4) as i32,
            save_y.saturating_add(dm.save_lh as u32).saturating_add(6).min(h) as i32,
        );

        // Tab strip (L1 / R1) — full labels or measured single-tab pager on narrow screens
        let tab_text_y = dm.tab_y.saturating_add(dm.tab_h.saturating_sub(dm.tab_lh as u32) / 2);
        let tab_clip_b = dm.tab_y.saturating_add(dm.tab_h).min(h) as i32;
        let label_widths: Vec<u32> = DeckOptionsTab::ALL
            .iter()
            .map(|t| tt.measure_text_width(dm.tab_px, 600, t.label()).ceil() as u32 + 2)
            .collect();
        let side_w = tt
            .measure_text_width(dm.tab_px, 600, "L1")
            .max(tt.measure_text_width(dm.tab_px, 600, "R1"))
            .ceil() as u32
            + dm.tab_pad.saturating_mul(2)
            + 2;
        match plan_tab_strip(dm.avail_w, dm.tab_gap, dm.tab_pad, side_w, &label_widths) {
            TabStripPlan::All(slots) => {
                for (i, &(dx, tw)) in slots.iter().enumerate() {
                    let t = DeckOptionsTab::ALL[i];
                    let active = t == self.tab;
                    let (bg, fg) = tab_colors(pal, active);
                    let rect = DirtyRect { x: dm.m.saturating_add(dx), y: dm.tab_y, w: tw, h: dm.tab_h };
                    fb.fill_rounded_rect(rect, RADIUS_MD, bg);
                    let _ = tt.draw_text_single_line(
                        fb,
                        rect.x.saturating_add(dm.tab_pad) as i32,
                        tab_text_y as i32,
                        tw.saturating_sub(dm.tab_pad.saturating_mul(2)).max(1) as f32,
                        dm.tab_px,
                        dm.tab_lh,
                        if active { 600 } else { 400 },
                        TextAlign::Center,
                        t.label(),
                        fg,
                        dm.tab_y as i32,
                        tab_clip_b,
                    );
                }
            }
            TabStripPlan::Single { left_w, center_x, center_w, right_x, right_w } => {
                let (inact_bg, inact_fg) = tab_colors(pal, false);
                let (act_bg, act_fg) = tab_colors(pal, true);
                for (px_x, px_w, cap) in [(dm.m, left_w, "L1"), (dm.m.saturating_add(right_x), right_w, "R1")] {
                    let r = DirtyRect { x: px_x, y: dm.tab_y, w: px_w, h: dm.tab_h };
                    fb.fill_rounded_rect(r, RADIUS_MD, inact_bg);
                    let _ = tt.draw_text_single_line(
                        fb,
                        r.x as i32,
                        tab_text_y as i32,
                        r.w as f32,
                        dm.tab_px,
                        dm.tab_lh,
                        600,
                        TextAlign::Center,
                        cap,
                        inact_fg,
                        dm.tab_y as i32,
                        tab_clip_b,
                    );
                }
                let center_r = DirtyRect { x: dm.m.saturating_add(center_x), y: dm.tab_y, w: center_w, h: dm.tab_h };
                fb.fill_rounded_rect(center_r, RADIUS_MD, act_bg);
                let inner_w = center_w.saturating_sub(dm.tab_pad.saturating_mul(2)).max(1) as f32;
                let with_idx = pager_tab_label(self.tab);
                let title_txt = if tt.measure_text_width(dm.tab_px, 600, &with_idx) <= inner_w {
                    with_idx.as_str()
                } else {
                    self.tab.label()
                };
                let _ = tt.draw_text_single_line(
                    fb,
                    center_r.x.saturating_add(dm.tab_pad) as i32,
                    tab_text_y as i32,
                    inner_w,
                    dm.tab_px,
                    dm.tab_lh,
                    600,
                    TextAlign::Center,
                    title_txt,
                    act_fg,
                    dm.tab_y as i32,
                    tab_clip_b,
                );
            }
        }

        // Scrollable rows (focused row expands when label + value overflow one line; never overlaps footer)
        let rows = self.rows();
        let clamped_idx = if rows.is_empty() { 0 } else { self.row_idx.min(rows.len() - 1) };
        let focused_plan = rows
            .get(clamped_idx)
            .map(|(label, value)| plan_focused_row(tt, label, value, &dm));
        let focused_h = focused_plan.as_ref().map(|p| p.height).unwrap_or(dm.row_h);
        let (start, end) = compute_row_window(
            rows.len(),
            clamped_idx,
            dm.rows_avail_h,
            focused_h,
            dm.row_h,
            dm.row_gap,
        );

        let lbl_x = dm.m.saturating_add(dm.pad_x);
        let mut y = dm.row_y0;
        for i in start..end {
            let (label, value) = &rows[i];
            let focused = i == clamped_idx;
            let cur_h = if focused { focused_h } else { dm.row_h };
            if y.saturating_add(cur_h) > dm.rows_bottom {
                break;
            }
            let is_destructive = self.tab == DeckOptionsTab::Presets && i == 4;
            let rect = DirtyRect { x: dm.m, y, w: dm.avail_w, h: cur_h };
            fb.fill_rounded_rect(rect, RADIUS_MD, if focused { pal.focus_fill } else { pal.bg_canvas });
            if focused {
                fb.stroke_rounded_rect_inset(rect, RADIUS_MD, 2.0, pal.focus_ring);
            } else {
                fb.draw_hline(dm.m, y.saturating_add(cur_h.saturating_sub(1)), dm.avail_w, pal.border_subtle);
            }
            let lbl_col = if is_destructive { pal.status_error } else { pal.text_primary };
            let val_col = if is_destructive {
                pal.status_error
            } else if focused {
                pal.accent_solid
            } else {
                pal.text_secondary
            };
            let clip_y1 = y.saturating_add(cur_h).min(dm.rows_bottom) as i32;
            if let Some(plan) = focused_plan.as_ref().filter(|p| focused && p.stacked) {
                let lbl_lh_u = dm.lbl_lh as u32;
                let val_lh_u = dm.val_lh as u32;
                let block_h = (plan.label_lines.len() as u32)
                    .saturating_mul(lbl_lh_u)
                    .saturating_add(2)
                    .saturating_add(val_lh_u);
                let mut ly = y.saturating_add(cur_h.saturating_sub(block_h) / 2);
                for line in &plan.label_lines {
                    let _ = tt.draw_text_single_line(
                        fb,
                        lbl_x as i32,
                        ly as i32,
                        dm.inner_w as f32,
                        dm.lbl_px,
                        dm.lbl_lh,
                        400,
                        TextAlign::Left,
                        line,
                        lbl_col,
                        y as i32,
                        clip_y1,
                    );
                    ly = ly.saturating_add(lbl_lh_u);
                }
                let val_ty = ly.saturating_add(2);
                let _ = tt.draw_text_single_line(
                    fb,
                    lbl_x as i32,
                    val_ty as i32,
                    dm.inner_w as f32,
                    dm.val_px,
                    dm.val_lh,
                    600,
                    TextAlign::Right,
                    value,
                    val_col,
                    y as i32,
                    clip_y1,
                );
            } else {
                let lbl_need = tt.measure_text_width(dm.lbl_px, 400, label).ceil() as u32 + 1;
                let val_need = tt.measure_text_width(dm.val_px, 600, value).ceil() as u32 + 1;
                let (lbl_w, val_w) =
                    plan_row_columns(dm.inner_w, dm.col_gap, lbl_need, val_need, dm.default_max_val);
                let val_x = dm.m.saturating_add(dm.avail_w.saturating_sub(dm.pad_x.saturating_add(val_w)));
                let lbl_ty = y.saturating_add(cur_h.saturating_sub(dm.lbl_lh as u32) / 2);
                let val_ty = y.saturating_add(cur_h.saturating_sub(dm.val_lh as u32) / 2);
                let _ = tt.draw_text_single_line(
                    fb,
                    lbl_x as i32,
                    lbl_ty as i32,
                    lbl_w as f32,
                    dm.lbl_px,
                    dm.lbl_lh,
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
                    dm.val_px,
                    dm.val_lh,
                    600,
                    TextAlign::Right,
                    value,
                    val_col,
                    y as i32,
                    clip_y1,
                );
            }
            y = y.saturating_add(cur_h).saturating_add(dm.row_gap);
        }

        // Footer legend (contextual & measured so [A]/[B] stay truthful and unobstructed)
        let footer_y = dm.footer_top.saturating_add(dm.footer_h.saturating_sub(dm.footer_lh as u32) / 2);
        let footer_txt = self.footer_text(tt, dm.avail_w as f32, dm.footer_px);
        let _ = tt.draw_text_single_line(
            fb,
            dm.m as i32,
            footer_y as i32,
            dm.avail_w as f32,
            dm.footer_px,
            dm.footer_lh,
            400,
            TextAlign::Center,
            footer_txt,
            pal.text_secondary,
            dm.footer_top as i32,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowActionKind {
    Adjust,
    EditSteps,
    OptimizeFsrs,
    ResetFsrs,
    SwitchPreset,
    SwitchPresetDirty,
    SinglePreset,
    SavePreset,
    ApplySubdecks,
    UnburyDeck,
    ResetDeckConfirm,
}

fn footer_candidates(kind: RowActionKind, dirty: bool) -> &'static [&'static str] {
    match (kind, dirty) {
        (RowActionKind::Adjust, false) => &[
            "[L1/R1] Switch tab   [Left/Right] Adjust   [A] Edit   [B] Back",
            "[L1/R1] Tab · [</>] Adj · [A] Edit · [B] Back",
            "L1/R1 Tab · </> Adj · A Edit · B Back",
            "</> Adj · A Edit · B Back",
        ],
        (RowActionKind::Adjust, true) => &[
            "[L1/R1] Switch tab   [Left/Right] Adjust   [A] Edit   [B] Save & Back",
            "[L1/R1] Tab · [</>] Adj · [A] Edit · [B] Save",
            "L1/R1 Tab · </> Adj · A Edit · B Save",
            "</> Adj · A Edit · B Save",
        ],
        (RowActionKind::EditSteps, false) => &[
            "[L1/R1] Switch tab   [A] Edit steps   [B] Back",
            "[L1/R1] Tab · [A] Edit steps · [B] Back",
            "L1/R1 Tab · A Edit steps · B Back",
            "A Edit steps · B Back",
        ],
        (RowActionKind::EditSteps, true) => &[
            "[L1/R1] Switch tab   [A] Edit steps   [B] Save & Back",
            "[L1/R1] Tab · [A] Edit steps · [B] Save & Back",
            "L1/R1 Tab · A Edit steps · B Save",
            "A Edit steps · B Save",
        ],
        (RowActionKind::OptimizeFsrs, false) => &[
            "[L1/R1] Switch tab   [A] Optimize FSRS   [B] Back",
            "[L1/R1] Tab · [A] Optimize FSRS · [B] Back",
            "L1/R1 Tab · A Optimize · B Back",
            "A Optimize FSRS · B Back",
            "A Optimize · B Back",
        ],
        (RowActionKind::OptimizeFsrs, true) => &[
            "[L1/R1] Switch tab   [A] Optimize FSRS   [B] Save & Back",
            "[L1/R1] Tab · [A] Optimize FSRS · [B] Save",
            "L1/R1 Tab · A Optimize · B Save",
            "A Optimize FSRS · B Save",
            "A Optimize · B Save",
        ],
        (RowActionKind::ResetFsrs, false) => &[
            "[L1/R1] Switch tab   [A] Reset FSRS params   [B] Back",
            "[L1/R1] Tab · [A] Reset FSRS · [B] Back",
            "L1/R1 Tab · A Reset FSRS · B Back",
            "A Reset FSRS · B Back",
        ],
        (RowActionKind::ResetFsrs, true) => &[
            "[L1/R1] Switch tab   [A] Reset FSRS params   [B] Save & Back",
            "[L1/R1] Tab · [A] Reset FSRS · [B] Save",
            "L1/R1 Tab · A Reset FSRS · B Save",
            "A Reset FSRS · B Save",
        ],
        (RowActionKind::SwitchPreset, _) => &[
            "[L1/R1] Switch tab   [Left/Right] Preset   [A] Next preset   [B] Back",
            "[L1/R1] Tab · [</>] Preset · [A] Next · [B] Back",
            "L1/R1 Tab · </> Preset · A Next · B Back",
            "</> Preset · A Next · B Back",
        ],
        (RowActionKind::SwitchPresetDirty, _) => &[
            "[L1/R1] Switch tab   Save preset first to switch   [B] Save & Back",
            "[L1/R1] Tab · Save preset first · [B] Save & Back",
            "L1/R1 Tab · Save first · B Save",
            "Save preset first · B Save",
            "Save first · B Save",
        ],
        (RowActionKind::SinglePreset, false) => &[
            "[L1/R1] Switch tab   Only 1 preset   [B] Back",
            "[L1/R1] Tab · Only 1 preset · [B] Back",
            "L1/R1 Tab · 1 preset · B Back",
            "1 preset · B Back",
        ],
        (RowActionKind::SinglePreset, true) => &[
            "[L1/R1] Switch tab   Only 1 preset   [B] Save & Back",
            "[L1/R1] Tab · Only 1 preset · [B] Save",
            "L1/R1 Tab · 1 preset · B Save",
            "1 preset · B Save",
        ],
        (RowActionKind::SavePreset, false) => &[
            "[L1/R1] Switch tab   [A] Save preset   [B] Back",
            "[L1/R1] Tab · [A] Save preset · [B] Back",
            "L1/R1 Tab · A Save · B Back",
            "A Save preset · B Back",
            "A Save · B Back",
        ],
        (RowActionKind::SavePreset, true) => &[
            "[L1/R1] Switch tab   [A] Save preset   [B] Save & Back",
            "[L1/R1] Tab · [A] Save preset · [B] Save & Back",
            "L1/R1 Tab · A Save · B Save & Back",
            "A Save · B Save & Back",
        ],
        (RowActionKind::ApplySubdecks, false) => &[
            "[L1/R1] Switch tab   [A] Apply to subdecks   [B] Back",
            "[L1/R1] Tab · [A] Apply subdecks · [B] Back",
            "L1/R1 Tab · A Apply subdecks · B Back",
            "A Apply subdecks · B Back",
            "A Apply · B Back",
        ],
        (RowActionKind::ApplySubdecks, true) => &[
            "[L1/R1] Switch tab   [A] Save & apply subdecks   [B] Save & Back",
            "[L1/R1] Tab · [A] Apply subdecks · [B] Save & Back",
            "L1/R1 Tab · A Apply · B Save & Back",
            "A Apply subdecks · B Save",
            "A Apply · B Save",
        ],
        (RowActionKind::UnburyDeck, false) => &[
            "[L1/R1] Switch tab   [A] Unbury deck   [B] Back",
            "[L1/R1] Tab · [A] Unbury deck · [B] Back",
            "L1/R1 Tab · A Unbury · B Back",
            "A Unbury deck · B Back",
            "A Unbury · B Back",
        ],
        (RowActionKind::UnburyDeck, true) => &[
            "[L1/R1] Switch tab   [A] Unbury deck   [B] Save & Back",
            "[L1/R1] Tab · [A] Unbury deck · [B] Save",
            "L1/R1 Tab · A Unbury · B Save",
            "A Unbury deck · B Save",
            "A Unbury · B Save",
        ],
        (RowActionKind::ResetDeckConfirm, false) => &[
            "[L1/R1] Switch tab   [A] Open reset confirm   [B] Back",
            "[L1/R1] Tab · [A] Reset confirm · [B] Back",
            "L1/R1 Tab · A Reset confirm · B Back",
            "A Reset confirm · B Back",
            "A Confirm... · B Back",
        ],
        (RowActionKind::ResetDeckConfirm, true) => &[
            "[L1/R1] Switch tab   [A] Open reset confirm   [B] Save & Back",
            "[L1/R1] Tab · [A] Reset confirm · [B] Save & Back",
            "L1/R1 Tab · A Reset confirm · B Save",
            "A Reset confirm · B Save",
            "A Confirm... · B Save",
        ],
    }
}

#[derive(Debug, Clone, Copy)]
struct DeckOptionsMetrics {
    compact: bool,
    m: u32,
    avail_w: u32,
    title_y: u32,
    title_px: f32,
    title_lh: f32,
    save_px: f32,
    save_lh: f32,
    tab_y: u32,
    tab_h: u32,
    tab_gap: u32,
    tab_pad: u32,
    tab_px: f32,
    tab_lh: f32,
    row_y0: u32,
    rows_bottom: u32,
    rows_avail_h: u32,
    row_h: u32,
    row_gap: u32,
    pad_x: u32,
    pad_y: u32,
    col_gap: u32,
    inner_w: u32,
    default_max_val: u32,
    lbl_px: f32,
    lbl_lh: f32,
    val_px: f32,
    val_lh: f32,
    footer_top: u32,
    footer_h: u32,
    footer_px: f32,
    footer_lh: f32,
}

impl DeckOptionsMetrics {
    fn compute(w: u32, h: u32, text_scale: TextScale) -> Self {
        let compact = w < 640 || h < 520;
        let tiny = w <= 360 || h <= 280;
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
        let title_px = if tiny {
            (hd.px * 0.36).clamp(13.0, 17.0)
        } else if compact {
            (hd.px * 0.48).clamp(14.0, 20.0)
        } else {
            hd.px * 0.85
        };
        let title_lh = (title_px * 1.25).ceil();
        let save_px = if tiny {
            (mt.px * 0.56).clamp(10.5, 13.5)
        } else if compact {
            (mt.px * 0.72).clamp(11.0, 16.0)
        } else {
            mt.px
        };
        let save_lh = (save_px * 1.25).ceil();

        let tab_y = if compact { 56u32 } else { 108u32 };
        let tab_h = if compact { 24u32 } else { 40u32 };
        let tab_gap = if tiny { 4u32 } else if compact { 6u32 } else { 8u32 };
        let tab_pad = if compact { 4u32 } else { 6u32 };
        let tab_px = if tiny {
            (mt.px * 0.50).clamp(10.5, 13.0)
        } else if compact {
            (mt.px * 0.56).clamp(10.5, 14.0)
        } else {
            mt.px * 0.92
        };
        let tab_lh = (tab_px * 1.2).ceil();

        let footer_px = if tiny {
            (mt.px * 0.44).clamp(9.5, 11.5)
        } else if compact {
            (mt.px * 0.54).clamp(10.5, 13.5)
        } else {
            mt.px * 0.9
        };
        let footer_lh = (footer_px * 1.25).ceil();
        let footer_h = if compact { (footer_lh as u32 + 6).max(22) } else { 46u32 };
        let footer_top = h.saturating_sub(footer_h);
        let rows_bottom = footer_top.saturating_sub(if compact { 4 } else { 8 });
        let row_y0 = tab_y
            .saturating_add(tab_h)
            .saturating_add(if compact { 6 } else { 18 });
        let rows_avail_h = rows_bottom.saturating_sub(row_y0);
        let row_h = if tiny { 28u32 } else if compact { 40u32 } else { 60u32 };
        let row_gap = if compact { 4u32 } else { 6u32 };

        let pad_x = if compact { 8u32 } else { 20u32 };
        let pad_y = if tiny { 4u32 } else if compact { 6u32 } else { 8u32 };
        let col_gap = if compact { 8u32 } else { 16u32 };
        let inner_w = avail_w.saturating_sub(pad_x.saturating_mul(2)).max(1);
        let default_max_val = if compact {
            (inner_w.saturating_mul(42) / 100).max(1)
        } else {
            290u32.min(inner_w / 2).max(1)
        };
        let lbl_px = if tiny {
            (rw.px * 0.42).clamp(11.0, 14.0)
        } else if compact {
            (rw.px * 0.56).clamp(11.0, 17.0)
        } else {
            rw.px * 0.92
        };
        let lbl_lh = (lbl_px * 1.25).ceil();
        let val_px = if tiny {
            (mt.px * 0.48).clamp(10.5, 13.0)
        } else if compact {
            (mt.px * 0.65).clamp(11.0, 16.0)
        } else {
            mt.px
        };
        let val_lh = (val_px * 1.25).ceil();

        Self {
            compact,
            m,
            avail_w,
            title_y,
            title_px,
            title_lh,
            save_px,
            save_lh,
            tab_y,
            tab_h,
            tab_gap,
            tab_pad,
            tab_px,
            tab_lh,
            row_y0,
            rows_bottom,
            rows_avail_h,
            row_h,
            row_gap,
            pad_x,
            pad_y,
            col_gap,
            inner_w,
            default_max_val,
            lbl_px,
            lbl_lh,
            val_px,
            val_lh,
            footer_top,
            footer_h,
            footer_px,
            footer_lh,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TabStripPlan {
    All(Vec<(u32, u32)>),
    Single {
        left_w: u32,
        center_x: u32,
        center_w: u32,
        right_x: u32,
        right_w: u32,
    },
}

fn tab_colors(pal: &ThemePalette, active: bool) -> ([u8; 4], [u8; 4]) {
    if active {
        (pal.accent_solid, pal.text_on_accent)
    } else {
        (pal.bg_surface, pal.text_secondary)
    }
}

fn pager_tab_label(tab: DeckOptionsTab) -> String {
    format!("{} ({}/{})", tab.label(), tab.index() + 1, DeckOptionsTab::ALL.len())
}

fn plan_tab_strip(
    avail_w: u32,
    gap: u32,
    pad_x: u32,
    side_w: u32,
    label_widths: &[u32],
) -> TabStripPlan {
    let n = label_widths.len();
    if n == 0 {
        return TabStripPlan::All(Vec::new());
    }
    let total_gaps = gap.saturating_mul(n.saturating_sub(1) as u32);
    let min_widths: Vec<u32> = label_widths
        .iter()
        .map(|&w| w.saturating_add(pad_x.saturating_mul(2)))
        .collect();
    let max_min = min_widths.iter().copied().max().unwrap_or(0);

    if avail_w > total_gaps {
        let equal_w = (avail_w - total_gaps) / (n as u32);
        if equal_w >= max_min {
            let slots = (0..n)
                .map(|i| ((i as u32) * (equal_w + gap), equal_w))
                .collect();
            return TabStripPlan::All(slots);
        }
    }

    let sum_min: u32 = min_widths.iter().copied().sum();
    if sum_min.saturating_add(total_gaps) <= avail_w {
        let extra = avail_w - sum_min - total_gaps;
        let add_each = extra / (n as u32);
        let mut rem = extra % (n as u32);
        let mut slots = Vec::with_capacity(n);
        let mut x = 0u32;
        for &mw in &min_widths {
            let w_i = mw + add_each + if rem > 0 { rem -= 1; 1 } else { 0 };
            slots.push((x, w_i));
            x = x.saturating_add(w_i).saturating_add(gap);
        }
        return TabStripPlan::All(slots);
    }

    let side = side_w.min(avail_w / 4).max(24);
    let center_x = side.saturating_add(gap);
    let right_x = avail_w.saturating_sub(side);
    let center_w = right_x.saturating_sub(center_x.saturating_add(gap)).max(1);
    TabStripPlan::Single {
        left_w: side,
        center_x,
        center_w,
        right_x,
        right_w: side,
    }
}

struct FocusedRowPlan {
    stacked: bool,
    label_lines: Vec<String>,
    height: u32,
}

fn plan_focused_row(
    tt: &mut TrueTypeRenderer,
    label: &str,
    value: &str,
    dm: &DeckOptionsMetrics,
) -> FocusedRowPlan {
    let lbl_need = tt.measure_text_width(dm.lbl_px, 400, label).ceil() as u32 + 1;
    let val_need = tt.measure_text_width(dm.val_px, 600, value).ceil() as u32 + 1;
    if lbl_need.saturating_add(dm.col_gap).saturating_add(val_need) <= dm.inner_w {
        return FocusedRowPlan {
            stacked: false,
            label_lines: Vec::new(),
            height: dm.row_h.min(dm.rows_avail_h.max(1)),
        };
    }
    let lbl_lh = dm.lbl_lh as u32;
    let val_lh = dm.val_lh as u32;
    let max_lbl_lines = (dm
        .rows_avail_h
        .saturating_sub(dm.pad_y.saturating_mul(2).saturating_add(val_lh).saturating_add(2))
        / lbl_lh.max(1))
    .clamp(1, 2) as usize;
    let mut lines = crate::app::wrap_toast_lines(label, dm.inner_w as f32, max_lbl_lines, |s| {
        tt.measure_text_width(dm.lbl_px, 400, s)
    });
    if lines.is_empty() {
        lines.push(label.to_string());
    }
    let needed_h = dm
        .pad_y
        .saturating_mul(2)
        .saturating_add((lines.len() as u32).saturating_mul(lbl_lh))
        .saturating_add(2)
        .saturating_add(val_lh);
    FocusedRowPlan {
        stacked: true,
        label_lines: lines,
        height: needed_h.max(dm.row_h).min(dm.rows_avail_h.max(1)),
    }
}

fn plan_row_columns(
    inner_w: u32,
    col_gap: u32,
    lbl_need: u32,
    val_need: u32,
    default_max_val: u32,
) -> (u32, u32) {
    if lbl_need.saturating_add(col_gap).saturating_add(val_need) <= inner_w {
        let val_w = val_need.min(inner_w).max(1);
        let lbl_w = inner_w.saturating_sub(val_w.saturating_add(col_gap)).max(1);
        return (lbl_w, val_w);
    }
    let cap_val = if lbl_need.saturating_add(col_gap) < inner_w {
        default_max_val.max(inner_w.saturating_sub(lbl_need.saturating_add(col_gap)))
    } else {
        default_max_val
    };
    let val_w = val_need
        .min(cap_val)
        .min(inner_w.saturating_sub(col_gap.saturating_add(1)).max(1))
        .max(1);
    let lbl_w = inner_w.saturating_sub(val_w.saturating_add(col_gap)).max(1);
    (lbl_w, val_w)
}

fn compute_row_window(
    total: usize,
    focused: usize,
    avail_h: u32,
    focused_h: u32,
    unfocused_h: u32,
    gap: u32,
) -> (usize, usize) {
    if total == 0 || avail_h == 0 {
        return (0, 0);
    }
    let clamped = focused.min(total - 1);
    let step = unfocused_h.saturating_add(gap).max(1);
    let extra = (avail_h.saturating_sub(focused_h) / step) as usize;
    let vis = (1 + extra).min(total).min(8);
    let start = if clamped >= vis { clamped + 1 - vis } else { 0 };
    (start, (start + vis).min(total))
}

fn fit_footer_text<'a>(
    tt: &mut TrueTypeRenderer,
    max_w: f32,
    px: f32,
    candidates: &[&'a str],
) -> &'a str {
    for &cand in candidates {
        if tt.measure_text_width(px, 400, cand) <= max_w {
            return cand;
        }
    }
    candidates.last().copied().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultrax_anki_adapter::DeckId;
    use ultrax_ui::theme::{AccentColor, ThemeMode};

    fn contrast_ratio(a: [u8; 4], b: [u8; 4]) -> f64 {
        let lum = |c: [u8; 4]| {
            let ch = |v: u8| {
                let s = (v as f64) / 255.0;
                if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
        };
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    fn sample_snapshot() -> DeckOptionsSnapshot {
        DeckOptionsSnapshot {
            deck_id: DeckId(1),
            deck_name: "Bio::Genetics".into(),
            preset_id: 1,
            preset_name: "Default".into(),
            preset_use_count: 1,
            all_presets: vec![(1, "Default".into(), 1)],
            new_per_day: 20,
            reviews_per_day: 200,
            deck_new_limit: None,
            deck_review_limit: None,
            today_new_limit: None,
            today_review_limit: None,
            new_cards_ignore_review_limit: false,
            apply_all_parent_limits: false,
            learn_steps: vec![1.0, 10.0],
            relearn_steps: vec![10.0],
            new_card_insert_order: 0,
            leech_threshold: 8,
            leech_action: 0,
            new_card_gather_priority: 0,
            new_card_sort_order: 0,
            new_mix: 0,
            interday_learning_mix: 0,
            review_order: 7,
            fsrs_enabled: true,
            desired_retention: 0.90,
            fsrs_params: Vec::new(),
            fsrs_reschedule: false,
            maximum_review_interval: 36500,
            historical_retention: 0.90,
            easy_days_percentages: [1.0; 7],
            days_since_last_fsrs_optimize: 0,
            bury_new: false,
            bury_reviews: false,
            bury_interday_learning: false,
            disable_autoplay: false,
            skip_question_when_replaying_answer: false,
            cap_answer_time_to_secs: 60,
            show_timer: false,
            stop_timer_on_answer: false,
            seconds_to_show_question: 0.0,
            seconds_to_show_answer: 0.0,
            question_action: 1,
            answer_action: 4,
            wait_for_audio: false,
            card_state_customizer: String::new(),
            fsrs_health_check: false,
            ignore_revlogs_before_date: String::new(),
        }
    }

    #[test]
    fn deck_options_tab_contrast_meets_wcag_aa_across_all_palettes() {
        for mode in [ThemeMode::Light, ThemeMode::PureLight, ThemeMode::Dark, ThemeMode::TrueBlack] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_mode_and_accent(mode, accent);
                for active in [true, false] {
                    let (bg, fg) = tab_colors(&pal, active);
                    let ratio = contrast_ratio(bg, fg);
                    assert!(
                        ratio >= 4.5,
                        "low tab contrast ({ratio:.2}) for {mode:?}/{accent:?} active={active}"
                    );
                }
            }
        }
    }

    #[test]
    fn deck_options_compact_tab_pager_and_long_focused_rows_no_footer_overlap() {
        let mut tt = TrueTypeRenderer::load_default();
        let dm = DeckOptionsMetrics::compute(320, 240, TextScale::Large);
        let label_widths: Vec<u32> = DeckOptionsTab::ALL
            .iter()
            .map(|t| tt.measure_text_width(dm.tab_px, 600, t.label()).ceil() as u32 + 2)
            .collect();
        let side_w = tt
            .measure_text_width(dm.tab_px, 600, "L1")
            .max(tt.measure_text_width(dm.tab_px, 600, "R1"))
            .ceil() as u32
            + dm.tab_pad * 2
            + 2;
        match plan_tab_strip(dm.avail_w, dm.tab_gap, dm.tab_pad, side_w, &label_widths) {
            TabStripPlan::Single { left_w, center_x, center_w, right_x, right_w } => {
                assert!(left_w + dm.tab_gap <= center_x);
                assert!(center_x + center_w + dm.tab_gap <= right_x);
                assert!(right_x + right_w <= dm.avail_w);
                let inner_w = center_w.saturating_sub(dm.tab_pad * 2) as f32;
                let mut seen = std::collections::HashSet::new();
                for tab in DeckOptionsTab::ALL {
                    let txt = pager_tab_label(tab);
                    assert!(txt.contains(tab.label()) && txt.contains("/7)"));
                    assert!(tt.measure_text_width(dm.tab_px, 600, &txt) <= inner_w);
                    assert!(seen.insert(txt));
                }
            }
            TabStripPlan::All(_) => panic!("expected L1/R1 single-tab pager on 320x240 Large"),
        }

        let wide = DeckOptionsMetrics::compute(1024, 768, TextScale::Large);
        let wide_ws: Vec<u32> = DeckOptionsTab::ALL
            .iter()
            .map(|t| tt.measure_text_width(wide.tab_px, 600, t.label()).ceil() as u32 + 2)
            .collect();
        assert!(matches!(
            plan_tab_strip(wide.avail_w, wide.tab_gap, wide.tab_pad, 40, &wide_ws),
            TabStripPlan::All(ref slots) if slots.len() == DeckOptionsTab::ALL.len()
        ));

        let mut ui = DeckOptionsUiState::new(sample_snapshot(), 0);
        let clean_footer = ui.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
        assert!(clean_footer.contains("Back"), "clean footer missing Back: {clean_footer}");
        assert!(tt.measure_text_width(dm.footer_px, 400, clean_footer) <= dm.avail_w as f32);
        ui.dirty = true;
        let dirty_footer = ui.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
        assert!(dirty_footer.contains("Save"), "dirty footer missing Save: {dirty_footer}");
        assert!(tt.measure_text_width(dm.footer_px, 400, dirty_footer) <= dm.avail_w as f32);
        ui.dirty = false;
        let footer_rect = DirtyRect { x: dm.m, y: dm.footer_top, w: dm.avail_w, h: dm.footer_h };

        let mut fb = Framebuffer::with_size(320, 240);
        let pal = ThemePalette::for_mode(ThemeMode::Dark);
        for tab in DeckOptionsTab::ALL {
            ui.switch_tab(tab);
            let rows = ui.rows();
            for (idx, (label, value)) in rows.iter().enumerate() {
                ui.row_idx = idx;
                let fp = plan_focused_row(&mut tt, label, value, &dm);
                if fp.stacked {
                    assert_eq!(fp.label_lines.join(" "), *label, "focused label truncated: {label}");
                    assert!(tt.measure_text_width(dm.val_px, 600, value) <= dm.inner_w as f32);
                } else {
                    let lw = tt.measure_text_width(dm.lbl_px, 400, label);
                    let vw = tt.measure_text_width(dm.val_px, 600, value);
                    assert!(lw + dm.col_gap as f32 + vw <= dm.inner_w as f32 + 0.5);
                }
                let (s, e) = compute_row_window(rows.len(), idx, dm.rows_avail_h, fp.height, dm.row_h, dm.row_gap);
                assert!(s <= idx && idx < e, "focused row {idx} outside [{s}, {e})");
                let mut y = dm.row_y0;
                for i in s..e {
                    let rh = if i == idx { fp.height } else { dm.row_h };
                    let row_rect = DirtyRect { x: dm.m, y, w: dm.avail_w, h: rh };
                    assert_eq!(crate::app::rect_intersection_area(row_rect, footer_rect), 0);
                    assert!(y + rh <= dm.footer_top, "row overlapped footer on {tab:?}[{idx}]");
                    y += rh + dm.row_gap;
                }
                ui.render(&mut fb, &mut tt, &pal, TextScale::Large);
            }
        }
    }

    #[test]
    fn preset_switch_guard_blocks_dirty_left_right_confirm_and_allows_clean() {
        let mut snap = sample_snapshot();
        snap.all_presets = vec![(1, "Default".into(), 2), (2, "Exam".into(), 1)];
        let mut ui = DeckOptionsUiState::new(snap, 0);
        ui.switch_tab(DeckOptionsTab::Presets);
        ui.row_idx = 0;

        // Clean: Left, Right, and Confirm all emit SwitchPreset(2)
        assert_eq!(ui.adjust(-1), DeckOptionsEffect::SwitchPreset(2));
        assert_eq!(ui.adjust(1), DeckOptionsEffect::SwitchPreset(2));
        assert_eq!(ui.confirm(), DeckOptionsEffect::SwitchPreset(2));

        // Dirty: Left, Right, and Confirm are blocked with actionable guidance and preserve edits
        ui.snap.new_per_day = 35;
        ui.dirty = true;
        for eff in [ui.adjust(-1), ui.adjust(1), ui.confirm()] {
            match eff {
                DeckOptionsEffect::Blocked(msg) => {
                    assert!(msg.contains("Save changes to preset"), "missing guidance: {msg}");
                }
                other => panic!("expected Blocked while dirty, got {other:?}"),
            }
        }
        assert!(ui.dirty);
        assert_eq!(ui.snap.preset_id, 1);
        assert_eq!(ui.snap.new_per_day, 35);
    }

    #[test]
    fn contextual_footer_captions_are_truthful_and_fit_narrow_widths() {
        let mut tt = TrueTypeRenderer::load_default();
        let mut snap = sample_snapshot();
        snap.all_presets = vec![(1, "Default".into(), 2), (2, "Exam".into(), 1)];
        let mut ui = DeckOptionsUiState::new(snap, 3);

        for &(w, h) in &[(240u32, 320u32), (320, 240), (480, 320), (1024, 768)] {
            for &scale in &[TextScale::Default, TextScale::Large] {
                let dm = DeckOptionsMetrics::compute(w, h, scale);
                for dirty in [false, true] {
                    ui.dirty = dirty;
                    let check_fit = |tt: &mut TrueTypeRenderer, txt: &str, ctx: &str| {
                        assert!(
                            tt.measure_text_width(dm.footer_px, 400, txt) <= dm.avail_w as f32,
                            "footer overflow at {w}x{h} {scale:?} {ctx}: {txt}"
                        );
                        if dirty {
                            assert!(txt.contains("Save"), "dirty footer missing Save ({ctx}): {txt}");
                        } else {
                            assert!(txt.ends_with("Back"), "clean footer must end with Back ({ctx}): {txt}");
                        }
                    };

                    // Special action rows without Left/Right adjust
                    let special_cases: &[(DeckOptionsTab, usize, &str, &str)] = &[
                        (DeckOptionsTab::Presets, 4, "confirm", "ResetDeckConfirm"),
                        (DeckOptionsTab::Presets, 1, "Save", "SavePreset"),
                        (DeckOptionsTab::Presets, 2, "Apply", "ApplySubdecks"),
                        (DeckOptionsTab::Presets, 3, "Unbury", "UnburyDeck"),
                        (DeckOptionsTab::Fsrs, 5, "Optimize", "OptimizeFsrs"),
                        (DeckOptionsTab::Fsrs, 6, "Reset FSRS", "ResetFsrs"),
                        (DeckOptionsTab::Bury, 3, "Edit steps", "LearnSteps"),
                        (DeckOptionsTab::Bury, 4, "Edit steps", "RelearnSteps"),
                    ];
                    for &(tab, row, must_contain, ctx) in special_cases {
                        ui.switch_tab(tab);
                        ui.row_idx = row;
                        let txt = ui.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
                        check_fit(&mut tt, txt, ctx);
                        assert!(
                            !txt.contains("Left/Right") && !txt.contains("</>") && !txt.contains("Adj"),
                            "unsupported Left/Right claimed on {ctx}: {txt}"
                        );
                        assert!(
                            txt.to_ascii_lowercase().contains(&must_contain.to_ascii_lowercase()),
                            "missing '{must_contain}' on {ctx}: {txt}"
                        );
                        if ctx != "LearnSteps" && ctx != "RelearnSteps" {
                            assert!(!txt.contains("Edit"), "misleading Edit on {ctx}: {txt}");
                        }
                        if ctx == "SavePreset" && dirty {
                            assert!(txt.contains("Save & Back"), "SavePreset dirty B must distinguish Save & Back: {txt}");
                        }
                    }

                    // Active preset row: multi-preset clean vs dirty, and single-preset
                    ui.switch_tab(DeckOptionsTab::Presets);
                    ui.row_idx = 0;
                    let txt = ui.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
                    check_fit(&mut tt, txt, "ActivePresetMulti");
                    if dirty {
                        assert!(!txt.contains("Left/Right") && !txt.contains("</>") && !txt.contains("Adj"));
                        assert!(txt.contains("Save"));
                    } else {
                        assert!(txt.contains("Preset"));
                    }

                    // Normal adjustable row retains Adjust + Edit
                    ui.switch_tab(DeckOptionsTab::Limits);
                    ui.row_idx = 0;
                    let adj = ui.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
                    check_fit(&mut tt, adj, "LimitsAdjust");
                    assert!(adj.contains("Adj") && adj.contains("Edit"), "expected Adj+Edit: {adj}");
                }
            }
        }

        // Single-preset row never claims Left/Right or Edit
        let mut single = DeckOptionsUiState::new(sample_snapshot(), 0);
        single.switch_tab(DeckOptionsTab::Presets);
        single.row_idx = 0;
        let dm = DeckOptionsMetrics::compute(240, 320, TextScale::Large);
        let txt = single.footer_text(&mut tt, dm.avail_w as f32, dm.footer_px);
        assert!(tt.measure_text_width(dm.footer_px, 400, txt) <= dm.avail_w as f32);
        assert!(!txt.contains("Left/Right") && !txt.contains("</>") && !txt.contains("Adj") && !txt.contains("Edit"));
        assert!(txt.ends_with("Back"));
    }
}
