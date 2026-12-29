//! Complete Desktop-Anki Deck Options, FSRS optimization, burying, card info, and package export
//! backed directly by official pinned Anki 26.11 `rslib` APIs.

use std::path::Path;

use anki::card::CardId;
use anki::deckconfig::{DeckConfigId, UpdateDeckConfigsRequest};
use anki::decks::DeckId;
use anki::scheduler::fsrs::params::ComputeParamsRequest;
use anki_proto::deck_config::deck_configs_for_update::current_deck::Limits;
use anki_proto::deck_config::UpdateDeckConfigsMode;
use anki_proto::import_export::ExportAnkiPackageOptions;
use anki_proto::scheduler::bury_or_suspend_cards_request::Mode as BuryOrSuspendMode;
use anki_proto::scheduler::unbury_deck_request::Mode as UnburyDeckMode;

use crate::StudyBackend;

/// Complete Desktop-Anki Deck Options snapshot for a target deck and its active preset.
#[derive(Debug, Clone)]
pub struct DeckOptionsSnapshot {
    pub deck_id: DeckId,
    pub deck_name: String,
    pub preset_id: i64,
    pub preset_name: String,
    pub preset_use_count: u32,
    pub all_presets: Vec<(i64, String, u32)>,

    // Daily Limits
    pub new_per_day: u32,
    pub reviews_per_day: u32,
    pub deck_new_limit: Option<u32>,
    pub deck_review_limit: Option<u32>,
    pub today_new_limit: Option<u32>,
    pub today_review_limit: Option<u32>,
    pub new_cards_ignore_review_limit: bool,
    pub apply_all_parent_limits: bool,

    // New Cards & Lapses
    pub learn_steps: Vec<f32>,
    pub relearn_steps: Vec<f32>,
    pub new_card_insert_order: i32,
    pub leech_threshold: u32,
    pub leech_action: i32,

    // Display Order
    pub new_card_gather_priority: i32,
    pub new_card_sort_order: i32,
    pub new_mix: i32,
    pub interday_learning_mix: i32,
    pub review_order: i32,

    // FSRS (Official FSRS-6)
    pub fsrs_enabled: bool,
    pub desired_retention: f32,
    pub fsrs_params: Vec<f32>,
    pub fsrs_reschedule: bool,
    pub maximum_review_interval: u32,
    pub historical_retention: f32,
    pub easy_days_percentages: [f32; 7],
    pub days_since_last_fsrs_optimize: u32,

    // Burying
    pub bury_new: bool,
    pub bury_reviews: bool,
    pub bury_interday_learning: bool,

    // Audio
    pub disable_autoplay: bool,
    pub skip_question_when_replaying_answer: bool,

    // Timers & Auto-Advance
    pub cap_answer_time_to_secs: u32,
    pub show_timer: bool,
    pub stop_timer_on_answer: bool,
    pub seconds_to_show_question: f32,
    pub seconds_to_show_answer: f32,
    pub question_action: i32,
    pub answer_action: i32,
    pub wait_for_audio: bool,

    // Preserved collection-level fields
    pub card_state_customizer: String,
    pub fsrs_health_check: bool,
    pub ignore_revlogs_before_date: String,
}

/// Detailed card scheduling & FSRS memory state summary for Card Info overlay.
#[derive(Debug, Clone)]
pub struct CardInfoSummary {
    pub card_id: i64,
    pub deck_name: String,
    pub notetype_name: String,
    pub queue_label: String,
    pub reps: u32,
    pub lapses: u32,
    pub interval_days: i32,
    pub ease_pct: u32,
    pub fsrs_stability: Option<f32>,
    pub fsrs_difficulty: Option<f32>,
    pub flag: u32,
    pub revlog_count: u32,
}

/// Formats Anki step minutes (e.g. `[1.0, 10.0, 1440.0]`) into `"1m 10m 1d"`.
pub fn format_steps(steps: &[f32]) -> String {
    if steps.is_empty() {
        return "(none)".to_string();
    }
    steps
        .iter()
        .map(|&m| {
            if m >= 1440.0 && (m % 1440.0).abs() < 0.01 {
                format!("{}d", (m / 1440.0).round() as u32)
            } else if m >= 60.0 && (m % 60.0).abs() < 0.01 {
                format!("{}h", (m / 60.0).round() as u32)
            } else if m < 1.0 && m > 0.0 {
                format!("{}s", (m * 60.0).round() as u32)
            } else if (m.fract()).abs() < 0.01 {
                format!("{}m", m.round() as u32)
            } else {
                format!("{m:.1}m")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parses Desktop-Anki step strings (e.g. `"1m 10m"`, `"30s 5m 1h 1d"`, `"1 10"`) into minutes.
pub fn parse_steps(input: &str) -> Result<Vec<f32>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "(none)" {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for tok in trimmed.split_whitespace() {
        let low = tok.to_ascii_lowercase();
        let (num_str, mult) = if let Some(s) = low.strip_suffix('s') {
            (s, 1.0 / 60.0)
        } else if let Some(s) = low.strip_suffix('m') {
            (s, 1.0)
        } else if let Some(s) = low.strip_suffix('h') {
            (s, 60.0)
        } else if let Some(s) = low.strip_suffix('d') {
            (s, 1440.0)
        } else {
            (low.as_str(), 1.0)
        };
        let v: f32 = num_str
            .parse()
            .map_err(|_| format!("Invalid step '{tok}' (use e.g. '1m 10m')"))?;
        if !v.is_finite() || v <= 0.0 {
            return Err(format!("Step '{tok}' must be > 0"));
        }
        out.push(v * mult);
    }
    Ok(out)
}

impl StudyBackend {
    pub fn get_deck_options(&mut self, deck_id: DeckId) -> Result<DeckOptionsSnapshot, String> {
        let resp = self
            .col
            .get_deck_configs_for_update(deck_id)
            .map_err(|e| format!("get_deck_configs_for_update({deck_id:?}): {e:?}"))?;

        let cur = resp
            .current_deck
            .ok_or_else(|| "current_deck missing in DeckConfigsForUpdate".to_string())?;
        let active_id = cur.config_id;

        let mut all_presets = Vec::new();
        let mut active_dc = None;
        let mut active_use_count = 1u32;
        for cwe in &resp.all_config {
            if let Some(dc) = &cwe.config {
                all_presets.push((dc.id, dc.name.clone(), cwe.use_count));
                if dc.id == active_id {
                    active_dc = Some(dc.clone());
                    active_use_count = cwe.use_count;
                }
            }
        }
        let dc = active_dc
            .or_else(|| resp.defaults.clone())
            .ok_or_else(|| "active deck config missing".to_string())?;
        let cfg = dc.config.unwrap_or_default();
        let limits = cur.limits.unwrap_or_default();

        let fsrs_params = if !cfg.fsrs_params_6.is_empty() {
            cfg.fsrs_params_6.clone()
        } else if !cfg.fsrs_params_5.is_empty() {
            cfg.fsrs_params_5.clone()
        } else {
            resp.defaults
                .as_ref()
                .and_then(|d| d.config.as_ref())
                .map(|c| c.fsrs_params_6.clone())
                .unwrap_or_default()
        };

        let mut easy_days = [1.0f32; 7];
        if cfg.easy_days_percentages.len() == 7 {
            for (i, v) in cfg.easy_days_percentages.iter().enumerate() {
                easy_days[i] = *v;
            }
        }

        Ok(DeckOptionsSnapshot {
            deck_id,
            deck_name: crate::normalize_deck_name(&cur.name),
            preset_id: dc.id,
            preset_name: dc.name,
            preset_use_count: active_use_count,
            all_presets,

            new_per_day: cfg.new_per_day,
            reviews_per_day: cfg.reviews_per_day,
            deck_new_limit: limits.new,
            deck_review_limit: limits.review,
            today_new_limit: if limits.new_today_active { limits.new_today } else { None },
            today_review_limit: if limits.review_today_active { limits.review_today } else { None },
            new_cards_ignore_review_limit: resp.new_cards_ignore_review_limit,
            apply_all_parent_limits: resp.apply_all_parent_limits,

            learn_steps: cfg.learn_steps,
            relearn_steps: cfg.relearn_steps,
            new_card_insert_order: cfg.new_card_insert_order,
            leech_threshold: cfg.leech_threshold,
            leech_action: cfg.leech_action,

            new_card_gather_priority: cfg.new_card_gather_priority,
            new_card_sort_order: cfg.new_card_sort_order,
            new_mix: cfg.new_mix,
            interday_learning_mix: cfg.interday_learning_mix,
            review_order: cfg.review_order,

            fsrs_enabled: resp.fsrs,
            desired_retention: if cfg.desired_retention > 0.0 {
                cfg.desired_retention
            } else {
                0.90
            },
            fsrs_params,
            fsrs_reschedule: false,
            maximum_review_interval: cfg.maximum_review_interval.max(1),
            historical_retention: if cfg.historical_retention > 0.0 {
                cfg.historical_retention
            } else {
                0.90
            },
            easy_days_percentages: easy_days,
            days_since_last_fsrs_optimize: resp.days_since_last_fsrs_optimize,

            bury_new: cfg.bury_new,
            bury_reviews: cfg.bury_reviews,
            bury_interday_learning: cfg.bury_interday_learning,

            disable_autoplay: cfg.disable_autoplay,
            skip_question_when_replaying_answer: cfg.skip_question_when_replaying_answer,

            cap_answer_time_to_secs: cfg.cap_answer_time_to_secs.max(10),
            show_timer: cfg.show_timer,
            stop_timer_on_answer: cfg.stop_timer_on_answer,
            seconds_to_show_question: cfg.seconds_to_show_question.max(0.0),
            seconds_to_show_answer: cfg.seconds_to_show_answer.max(0.0),
            question_action: cfg.question_action,
            answer_action: cfg.answer_action,
            wait_for_audio: cfg.wait_for_audio,

            card_state_customizer: resp.card_state_customizer,
            fsrs_health_check: resp.fsrs_health_check,
            ignore_revlogs_before_date: cfg.ignore_revlogs_before_date,
        })
    }

    /// Persists a `DeckOptionsSnapshot` back to SQLite via official `update_deck_configs`,
    /// preserving all untouched SM-2 / custom fields on the preset.
    pub fn save_deck_options(
        &mut self,
        snap: &DeckOptionsSnapshot,
        apply_to_children: bool,
    ) -> Result<(), String> {
        let mut cfg = self
            .col
            .get_deck_config(DeckConfigId(snap.preset_id), false)
            .map_err(|e| format!("get_deck_config({}): {e:?}", snap.preset_id))?
            .ok_or_else(|| format!("deck config {} not found", snap.preset_id))?;

        cfg.inner.new_per_day = snap.new_per_day.min(9999);
        cfg.inner.reviews_per_day = snap.reviews_per_day.min(9999);

        cfg.inner.learn_steps = snap.learn_steps.clone();
        cfg.inner.relearn_steps = snap.relearn_steps.clone();
        cfg.inner.new_card_insert_order = snap.new_card_insert_order;
        cfg.inner.leech_threshold = snap.leech_threshold.clamp(1, 99);
        cfg.inner.leech_action = snap.leech_action;

        cfg.inner.new_card_gather_priority = snap.new_card_gather_priority;
        cfg.inner.new_card_sort_order = snap.new_card_sort_order;
        cfg.inner.new_mix = snap.new_mix;
        cfg.inner.interday_learning_mix = snap.interday_learning_mix;
        cfg.inner.review_order = snap.review_order;

        cfg.inner.desired_retention = snap.desired_retention.clamp(0.70, 0.99);
        if !snap.fsrs_params.is_empty() {
            cfg.inner.fsrs_params_6 = snap.fsrs_params.clone();
        }
        cfg.inner.maximum_review_interval = snap.maximum_review_interval.clamp(1, 36_500);
        cfg.inner.historical_retention = snap.historical_retention.clamp(0.70, 0.99);
        if snap.easy_days_percentages.iter().any(|&v| (v - 1.0).abs() > 0.01) {
            cfg.inner.easy_days_percentages = snap.easy_days_percentages.to_vec();
        } else {
            cfg.inner.easy_days_percentages.clear();
        }

        cfg.inner.bury_new = snap.bury_new;
        cfg.inner.bury_reviews = snap.bury_reviews;
        cfg.inner.bury_interday_learning = snap.bury_interday_learning;

        cfg.inner.disable_autoplay = snap.disable_autoplay;
        cfg.inner.skip_question_when_replaying_answer = snap.skip_question_when_replaying_answer;

        cfg.inner.cap_answer_time_to_secs = snap.cap_answer_time_to_secs.clamp(10, 3600);
        cfg.inner.show_timer = snap.show_timer;
        cfg.inner.stop_timer_on_answer = snap.stop_timer_on_answer;
        cfg.inner.seconds_to_show_question = snap.seconds_to_show_question.clamp(0.0, 3600.0);
        cfg.inner.seconds_to_show_answer = snap.seconds_to_show_answer.clamp(0.0, 3600.0);
        cfg.inner.question_action = snap.question_action;
        cfg.inner.answer_action = snap.answer_action;
        cfg.inner.wait_for_audio = snap.wait_for_audio;

        let limits = Limits {
            review: snap.deck_review_limit,
            new: snap.deck_new_limit,
            review_today: snap.today_review_limit,
            new_today: snap.today_new_limit,
            review_today_active: snap.today_review_limit.is_some(),
            new_today_active: snap.today_new_limit.is_some(),
            desired_retention: None,
        };

        let req = UpdateDeckConfigsRequest {
            target_deck_id: snap.deck_id,
            configs: vec![cfg],
            removed_config_ids: vec![],
            mode: if apply_to_children {
                UpdateDeckConfigsMode::ApplyToChildren
            } else {
                UpdateDeckConfigsMode::Normal
            },
            card_state_customizer: snap.card_state_customizer.clone(),
            limits,
            new_cards_ignore_review_limit: snap.new_cards_ignore_review_limit,
            apply_all_parent_limits: snap.apply_all_parent_limits,
            fsrs: snap.fsrs_enabled,
            fsrs_reschedule: snap.fsrs_reschedule,
            fsrs_health_check: snap.fsrs_health_check,
        };
        self.col
            .update_deck_configs(req)
            .map_err(|e| format!("update_deck_configs failed: {e:?}"))?;
        Ok(())
    }

    /// Switches `deck_id` to an existing preset ID and returns its loaded `DeckOptionsSnapshot`.
    pub fn switch_deck_preset(
        &mut self,
        deck_id: DeckId,
        new_preset_id: i64,
    ) -> Result<DeckOptionsSnapshot, String> {
        let mut snap = self.get_deck_options(deck_id)?;
        snap.preset_id = new_preset_id;
        self.save_deck_options(&snap, false)?;
        self.get_deck_options(deck_id)
    }

    /// Optimizes FSRS-6 parameters for the snapshot's preset using official `rslib::compute_params`.
    pub fn optimize_fsrs_for_preset(&mut self, snap: &mut DeckOptionsSnapshot) -> Result<u32, String> {
        let search = format!("preset:\"{}\"", snap.preset_name.replace('"', "\\\""));
        let current = snap.fsrs_params.clone();
        let req = ComputeParamsRequest {
            search: &search,
            ignore_revlogs_before_ms: anki::timestamp::TimestampMillis(0),
            current_preset: 1,
            total_presets: 1,
            current_params: &current,
            num_of_relearning_steps: snap.relearn_steps.len(),
            health_check: false,
        };
        let resp = self
            .col
            .compute_params(req)
            .map_err(|e| format!("FSRS optimization failed: {e:?}"))?;
        if resp.fsrs_items == 0 {
            return Err("Not enough review history yet to optimize FSRS".into());
        }
        snap.fsrs_params = resp.params;
        Ok(resp.fsrs_items)
    }

    /// Buries all sibling cards belonging to the same note as `card_id`.
    pub fn bury_note(&mut self, card_id: CardId) -> Result<usize, String> {
        let nid: i64 = self
            .col
            .storage
            .db()
            .query_row("SELECT nid FROM cards WHERE id = ?1", [card_id.0], |r| r.get(0))
            .map_err(|e| format!("bury_note lookup: {e}"))?;
        let cids: Vec<CardId> = {
            let mut stmt = self
                .col
                .storage
                .db()
                .prepare("SELECT id FROM cards WHERE nid = ?1")
                .map_err(|e| format!("bury_note prepare: {e}"))?;
            let rows = stmt
                .query_map([nid], |r| Ok(CardId(r.get::<_, i64>(0)?)))
                .map_err(|e| format!("bury_note query: {e}"))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        let count = cids.len();
        self.col
            .bury_or_suspend_cards(&cids, BuryOrSuspendMode::BuryUser)
            .map_err(|e| format!("bury_note failed: {e:?}"))?;
        Ok(count)
    }

    /// Unburies all user- and scheduler-buried cards in `deck_id`.
    pub fn unbury_deck(&mut self, deck_id: DeckId) -> Result<(), String> {
        self.col
            .unbury_deck(deck_id, UnburyDeckMode::All)
            .map_err(|e| format!("unbury_deck({deck_id:?}) failed: {e:?}"))?;
        Ok(())
    }

    /// Counts currently buried cards (`queue IN (-2, -3)`) in `deck_id`.
    pub fn buried_count_for_deck(&self, deck_id: DeckId) -> usize {
        self.col
            .storage
            .db()
            .query_row(
                "SELECT COUNT(*) FROM cards WHERE did = ?1 AND queue IN (-2, -3)",
                [deck_id.0],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as usize
    }

    /// Returns detailed scheduling and FSRS memory state for `card_id`.
    pub fn card_info(&mut self, card_id: CardId) -> Result<CardInfoSummary, String> {
        let (did, nid, queue, ivl, factor, reps, lapses, flags) = self
            .col
            .storage
            .db()
            .query_row(
                "SELECT did, nid, queue, ivl, factor, reps, lapses, flags FROM cards WHERE id = ?1",
                [card_id.0],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i32>(2)?,
                        r.get::<_, i32>(3)?,
                        r.get::<_, i32>(4)?,
                        r.get::<_, i32>(5)?,
                        r.get::<_, i32>(6)?,
                        r.get::<_, u32>(7)?,
                    ))
                },
            )
            .map_err(|e| format!("card_info query: {e}"))?;

        let deck_name: String = self
            .col
            .storage
            .db()
            .query_row("SELECT name FROM decks WHERE id = ?1", [did], |r| r.get::<_, String>(0))
            .map(|n| crate::normalize_deck_name(&n))
            .unwrap_or_else(|_| "Default".into());
        let notetype_name: String = self
            .col
            .storage
            .db()
            .query_row(
                "SELECT nt.name FROM notetypes nt JOIN notes n ON n.mid = nt.id WHERE n.id = ?1",
                [nid],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Basic".into());
        let revlog_count: u32 = self
            .col
            .storage
            .db()
            .query_row("SELECT COUNT(*) FROM revlog WHERE cid = ?1", [card_id.0], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u32;

        let (fsrs_stability, fsrs_difficulty) = match self.col.compute_memory_state(card_id) {
            Ok(resp) => match resp.state {
                Some(ms) => (Some(ms.stability), Some(ms.difficulty)),
                None => (None, None),
            },
            Err(_) => (None, None),
        };

        let queue_label = match queue {
            0 => "New",
            1 | 3 => "Learning",
            2 => "Review",
            -1 => "Suspended",
            -2 | -3 => "Buried",
            _ => "Other",
        }
        .to_string();

        Ok(CardInfoSummary {
            card_id: card_id.0,
            deck_name,
            notetype_name,
            queue_label,
            reps: reps.max(0) as u32,
            lapses: lapses.max(0) as u32,
            interval_days: ivl,
            ease_pct: if factor > 0 { (factor / 10) as u32 } else { 250 },
            fsrs_stability,
            fsrs_difficulty,
            flag: flags & 7,
            revlog_count,
        })
    }

    /// Exports all decks (or a specific deck) as an `.apkg` with full scheduling, deck configs, and media.
    pub fn export_apkg_with_scheduling(
        &mut self,
        out_path: &Path,
        deck_id: Option<DeckId>,
    ) -> Result<usize, String> {
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let search = if let Some(did) = deck_id {
            let name = self
                .list_decks()?
                .into_iter()
                .find(|(id, _)| *id == did)
                .map(|(_, n)| n)
                .unwrap_or_default();
            if name.is_empty() {
                String::new()
            } else {
                format!("deck:\"{}\"", name.replace('"', "\\\""))
            }
        } else {
            String::new()
        };
        let opts = ExportAnkiPackageOptions {
            with_scheduling: true,
            with_deck_configs: true,
            with_media: true,
            legacy: false,
        };
        self.col
            .export_apkg(out_path, opts, search.as_str(), None)
            .map_err(|e| format!("export_apkg failed: {e:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeterministicClock, StudyGrade};

    #[test]
    fn deck_options_roundtrip_persists_all_sections() {
        let dir = std::env::temp_dir().join(format!("ultrax_deck_opts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let col_path = dir.join("collection.anki2");
        let ckpt_path = dir.join("clock.ckpt");

        let deck_id;
        {
            let mut b = StudyBackend::open(&col_path, &ckpt_path, 10).unwrap();
            deck_id = b.seed_synthetic_deck("Medical::Cardiology", 5).unwrap();
            let mut opts = b.get_deck_options(deck_id).unwrap();
            opts.new_per_day = 35;
            opts.reviews_per_day = 250;
            opts.deck_new_limit = Some(40);
            opts.deck_review_limit = Some(300);
            opts.today_new_limit = Some(15);
            opts.today_review_limit = Some(120);
            opts.new_cards_ignore_review_limit = true;
            opts.apply_all_parent_limits = true;
            opts.learn_steps = parse_steps("30s 5m 15m").unwrap();
            opts.relearn_steps = parse_steps("10m").unwrap();
            opts.new_card_insert_order = 1;
            opts.leech_threshold = 6;
            opts.leech_action = 1;
            opts.new_card_gather_priority = 3;
            opts.new_card_sort_order = 2;
            opts.new_mix = 1;
            opts.interday_learning_mix = 2;
            opts.review_order = 12;
            opts.fsrs_enabled = true;
            opts.desired_retention = 0.92;
            opts.maximum_review_interval = 365;
            opts.historical_retention = 0.88;
            opts.easy_days_percentages = [1.0, 1.0, 1.0, 1.0, 1.0, 0.5, 0.0];
            opts.bury_new = true;
            opts.bury_reviews = true;
            opts.bury_interday_learning = true;
            opts.disable_autoplay = true;
            opts.skip_question_when_replaying_answer = true;
            opts.cap_answer_time_to_secs = 45;
            opts.show_timer = true;
            opts.stop_timer_on_answer = true;
            opts.seconds_to_show_question = 12.0;
            opts.seconds_to_show_answer = 8.0;
            opts.question_action = 1;
            opts.answer_action = 2;
            opts.wait_for_audio = false;

            b.save_deck_options(&opts, false).unwrap();
            b.close(20).unwrap();
        }

        // Reopen and verify every single field survived SQLite roundtrip
        let mut b2 = StudyBackend::open(&col_path, &ckpt_path, 30).unwrap();
        let reloaded = b2.get_deck_options(deck_id).unwrap();
        assert_eq!(reloaded.new_per_day, 35);
        assert_eq!(reloaded.reviews_per_day, 250);
        assert_eq!(reloaded.deck_new_limit, Some(40));
        assert_eq!(reloaded.deck_review_limit, Some(300));
        assert_eq!(reloaded.today_new_limit, Some(15));
        assert_eq!(reloaded.today_review_limit, Some(120));
        assert!(reloaded.new_cards_ignore_review_limit);
        assert!(reloaded.apply_all_parent_limits);
        assert_eq!(format_steps(&reloaded.learn_steps), "30s 5m 15m");
        assert_eq!(format_steps(&reloaded.relearn_steps), "10m");
        assert_eq!(reloaded.new_card_insert_order, 1);
        assert_eq!(reloaded.leech_threshold, 6);
        assert_eq!(reloaded.leech_action, 1);
        assert_eq!(reloaded.new_card_gather_priority, 3);
        assert_eq!(reloaded.new_card_sort_order, 2);
        assert_eq!(reloaded.new_mix, 1);
        assert_eq!(reloaded.interday_learning_mix, 2);
        assert_eq!(reloaded.review_order, 12);
        assert!(reloaded.fsrs_enabled);
        assert!((reloaded.desired_retention - 0.92).abs() < 0.005);
        assert_eq!(reloaded.maximum_review_interval, 365);
        assert!((reloaded.historical_retention - 0.88).abs() < 0.005);
        assert!((reloaded.easy_days_percentages[5] - 0.5).abs() < 0.01);
        assert!((reloaded.easy_days_percentages[6] - 0.0).abs() < 0.01);
        assert!(reloaded.bury_new);
        assert!(reloaded.bury_reviews);
        assert!(reloaded.bury_interday_learning);
        assert!(reloaded.disable_autoplay);
        assert!(reloaded.skip_question_when_replaying_answer);
        assert_eq!(reloaded.cap_answer_time_to_secs, 45);
        assert!(reloaded.show_timer);
        assert!(reloaded.stop_timer_on_answer);
        assert!((reloaded.seconds_to_show_question - 12.0).abs() < 0.01);
        assert!((reloaded.seconds_to_show_answer - 8.0).abs() < 0.01);
        assert_eq!(reloaded.question_action, 1);
        assert_eq!(reloaded.answer_action, 2);
        assert!(!reloaded.wait_for_audio);
        b2.close(40).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bury_unbury_card_info_and_export_apkg_with_scheduling() {
        let dir = std::env::temp_dir().join(format!("ultrax_bury_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let col1 = dir.join("col1.anki2");
        let ckpt1 = dir.join("clock1.ckpt");
        let apkg_path = dir.join("backup.apkg");

        let mut b = StudyBackend::open(&col1, &ckpt1, 10).unwrap();
        let did = b.seed_synthetic_deck("Neuro", 4).unwrap();
        b.configure_deck_limits(did, 9999, 9999, true).unwrap();
        let clock = DeterministicClock::new(1_797_100_000, 10);

        // Review 1 card with Good so FSRS memory state is populated
        let card1 = b.peek_current_card().unwrap().unwrap();
        b.grade_presented_card(&card1, StudyGrade::Good, 1500, &clock).unwrap();
        let info = b.card_info(card1.card_id).unwrap();
        assert_eq!(info.reps, 1);
        assert_eq!(info.revlog_count, 1);
        assert!(info.fsrs_stability.is_some());
        assert!(info.fsrs_difficulty.is_some());

        // Bury next card's note, verify buried count, then unbury
        let card2 = b.peek_current_card().unwrap().unwrap();
        assert_eq!(b.bury_note(card2.card_id).unwrap(), 1);
        assert_eq!(b.buried_count_for_deck(did), 1);
        b.unbury_deck(did).unwrap();
        assert_eq!(b.buried_count_for_deck(did), 0);

        // Export .apkg with scheduling and re-import into fresh collection
        let exported = b.export_apkg_with_scheduling(&apkg_path, None).unwrap();
        assert_eq!(exported, 4);
        assert!(apkg_path.exists());
        b.close(20).unwrap();

        let col2 = dir.join("col2.anki2");
        let ckpt2 = dir.join("clock2.ckpt");
        let mut b2 = StudyBackend::open(&col2, &ckpt2, 30).unwrap();
        let (_, imported) = b2.import_apkg(&apkg_path).unwrap();
        assert_eq!(imported, 4);
        let audit = b2.inspect_revlog_and_cards().unwrap();
        assert_eq!(audit.total_revlogs, 1, "Scheduling revlog must be preserved in exported .apkg");
        b2.close(40).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
