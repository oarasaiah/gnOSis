//! Official Anki 26.11 `rslib` backend adapter gated by `ClockGuard` (R03, R04, R26).

use std::fs;
use std::path::{Path, PathBuf};

use anki::card::CardId;
use anki::collection::{Collection, CollectionBuilder};
use anki::deckconfig::{DeckConfigId, UpdateDeckConfigsRequest};
use anki::decks::DeckId;
use anki::scheduler::answering::{CardAnswer, Rating};
use anki::timestamp::TimestampMillis;
use anki_proto::deck_config::deck_configs_for_update::current_deck::Limits;
use anki_proto::deck_config::UpdateDeckConfigsMode;
use anki_proto::scheduler::bury_or_suspend_cards_request::Mode as BuryOrSuspendMode;
use ultrax_clock_guard::{CheckpointPolicy, ClockGuard, ClockTrustState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyGrade {
    Again,
    Hard,
    Good,
    Easy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevlogAudit {
    pub total_revlogs: usize,
    pub ratings: Vec<(i64, i32)>,
    pub reviewed_cards_with_reps: usize,
    pub cards_with_fsrs_data: usize,
    pub card_schedules: Vec<(i64, i32, i32, i64, i32, i32, String)>,
}

#[derive(Debug, Clone)]
pub struct DueCounts {
    pub new_count: usize,
    pub learning_count: usize,
    pub review_count: usize,
}

pub struct StudyBackend {
    col_path: PathBuf,
    col: Collection,
    clock_guard: ClockGuard,
}

impl StudyBackend {
    pub fn open(col_path: &Path, clock_ckpt_path: &Path, mono_secs: u64) -> Result<Self, String> {
        let col = CollectionBuilder::new(col_path)
            .build()
            .map_err(|e| format!("failed to open Anki 26.11 collection: {e:?}"))?;
        let mut clock_guard = ClockGuard::load_or_init(clock_ckpt_path, mono_secs)
            .map_err(|e| format!("failed to load clock guard: {e}"))?;

        // Feed latest durably committed Anki revlog timestamp as a second independent clock anchor (R26)
        if let Ok(Some(max_id_ms)) = col
            .storage
            .db()
            .query_row("SELECT MAX(id) FROM revlog", [], |r| r.get::<_, Option<i64>>(0))
        {
            clock_guard.sync_durable_revlog_anchor(max_id_ms / 1000, None);
        }

        Ok(Self {
            col_path: col_path.to_path_buf(),
            col,
            clock_guard,
        })
    }

    pub fn set_clock_policy(&mut self, policy: CheckpointPolicy) {
        self.clock_guard.set_policy(policy);
    }

    pub fn clock_checkpoint_writes(&self) -> u64 {
        self.clock_guard.checkpoint_writes()
    }

    pub fn db_and_wal_bytes(&self) -> (u64, u64) {
        let db = fs::metadata(&self.col_path).map(|m| m.len()).unwrap_or(0);
        let wal_path = PathBuf::from(format!("{}-wal", self.col_path.display()));
        let wal = fs::metadata(wal_path).map(|m| m.len()).unwrap_or(0);
        (db, wal)
    }

    /// Configures deck limits (up to 9999/day) and FSRS via official Anki rslib APIs.
    pub fn configure_deck_limits(
        &mut self,
        deck_id: DeckId,
        new_per_day: u32,
        reviews_per_day: u32,
        enable_fsrs: bool,
    ) -> Result<(), String> {
        let mut cfg = self
            .col
            .get_deck_config(DeckConfigId(1), false)
            .map_err(|e| format!("get_deck_config failed: {e:?}"))?
            .ok_or_else(|| "default deck config missing".to_string())?;
        cfg.inner.new_per_day = new_per_day.min(9999);
        cfg.inner.reviews_per_day = reviews_per_day.min(9999);

        let req = UpdateDeckConfigsRequest {
            target_deck_id: deck_id,
            configs: vec![cfg],
            removed_config_ids: vec![],
            mode: UpdateDeckConfigsMode::default(),
            card_state_customizer: String::new(),
            limits: Limits::default(),
            new_cards_ignore_review_limit: true,
            apply_all_parent_limits: false,
            fsrs: enable_fsrs,
            fsrs_reschedule: false,
            fsrs_health_check: false,
        };
        self.col
            .update_deck_configs(req)
            .map_err(|e| format!("update_deck_configs failed: {e:?}"))?;
        Ok(())
    }

    /// Seeds `count` synthetic Basic notes into a named deck using official Anki rslib APIs.
    pub fn seed_synthetic_deck(&mut self, deck_name: &str, count: usize) -> Result<DeckId, String> {
        let deck = self
            .col
            .get_or_create_normal_deck(deck_name)
            .map_err(|e| format!("get_or_create_normal_deck failed: {e:?}"))?;
        let nt = self
            .col
            .get_notetype_by_name("Basic")
            .map_err(|e| format!("get_notetype_by_name failed: {e:?}"))?
            .ok_or_else(|| "Basic notetype missing".to_string())?;

        for i in 0..count {
            let mut note = nt.new_note();
            note.set_field(0, format!("Synthetic Question #{i}"))
                .map_err(|e| format!("set_field(0) failed: {e:?}"))?;
            note.set_field(1, format!("Synthetic Answer #{i}"))
                .map_err(|e| format!("set_field(1) failed: {e:?}"))?;
            self.col
                .add_note(&mut note, deck.id)
                .map_err(|e| format!("add_note failed: {e:?}"))?;
        }
        self.col
            .set_current_deck(deck.id)
            .map_err(|e| format!("set_current_deck failed: {e:?}"))?;
        Ok(deck.id)
    }

    pub fn due_counts(&mut self) -> Result<DueCounts, String> {
        let q = self
            .col
            .get_queued_cards(1, false)
            .map_err(|e| format!("get_queued_cards failed: {e:?}"))?;
        Ok(DueCounts {
            new_count: q.new_count,
            learning_count: q.learning_count,
            review_count: q.review_count,
        })
    }

    pub fn review_next_card(
        &mut self,
        grade: StudyGrade,
        ms_taken: u32,
        wall_unix_secs: i64,
        mono_secs: u64,
    ) -> Result<Option<CardId>, String> {
        match self.clock_guard.evaluate(wall_unix_secs) {
            ClockTrustState::Trusted { .. } => {}
            other => {
                return Err(format!(
                    "blocked review due to untrusted offline clock: {other:?}"
                ));
            }
        }

        let mut queued = self
            .col
            .get_queued_cards(1, false)
            .map_err(|e| format!("get_queued_cards failed: {e:?}"))?;
        let Some(qc) = queued.cards.pop() else {
            return Ok(None);
        };

        let card_id = qc.card.id();
        let (rating, new_state) = match grade {
            StudyGrade::Again => (Rating::Again, qc.states.again),
            StudyGrade::Hard => (Rating::Hard, qc.states.hard),
            StudyGrade::Good => (Rating::Good, qc.states.good),
            StudyGrade::Easy => (Rating::Easy, qc.states.easy),
        };

        let mut ans = CardAnswer {
            card_id,
            current_state: qc.states.current,
            new_state,
            rating,
            answered_at: TimestampMillis(wall_unix_secs * 1000),
            milliseconds_taken: ms_taken,
            custom_data: None,
            from_queue: true,
        };
        self.col
            .answer_card(&mut ans)
            .map_err(|e| format!("answer_card failed: {e:?}"))?;

        self.clock_guard
            .record_trusted_checkpoint(wall_unix_secs, mono_secs)
            .map_err(|e| format!("clock checkpoint failed: {e}"))?;

        Ok(Some(card_id))
    }

    pub fn bury_card(&mut self, card_id: CardId) -> Result<(), String> {
        self.col
            .bury_or_suspend_cards(&[card_id], BuryOrSuspendMode::BuryUser)
            .map_err(|e| format!("bury_card failed: {e:?}"))?;
        Ok(())
    }

    pub fn suspend_card(&mut self, card_id: CardId) -> Result<(), String> {
        self.col
            .bury_or_suspend_cards(&[card_id], BuryOrSuspendMode::Suspend)
            .map_err(|e| format!("suspend_card failed: {e:?}"))?;
        Ok(())
    }

    pub fn unbury_or_unsuspend(&mut self, card_id: CardId) -> Result<(), String> {
        self.col
            .unbury_or_unsuspend_cards(&[card_id])
            .map_err(|e| format!("unbury_or_unsuspend failed: {e:?}"))?;
        Ok(())
    }


    pub fn undo(&mut self) -> Result<bool, String> {
        self.col
            .undo()
            .map(|_| true)
            .map_err(|e| format!("undo failed: {e:?}"))
    }

    /// Reads exact revlog rows (card_id, ease) and FSRS scheduling fields for semantic T06 sync verification.
    pub fn inspect_revlog_and_cards(&self) -> Result<RevlogAudit, String> {
        let db = self.col.storage.db();
        let mut stmt = db
            .prepare("SELECT cid, ease FROM revlog ORDER BY id ASC")
            .map_err(|e| format!("revlog query failed: {e:?}"))?;
        let ratings: Vec<(i64, i32)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("revlog map failed: {e:?}"))?
            .filter_map(|r| r.ok())
            .collect();
        let reviewed_cards_with_reps: i64 = db
            .query_row("SELECT COUNT(*) FROM cards WHERE reps > 0", [], |r| r.get(0))
            .unwrap_or(0);
        let cards_with_fsrs_data: i64 = db
            .query_row("SELECT COUNT(*) FROM cards WHERE data LIKE '%\"s\":%'", [], |r| r.get(0))
            .unwrap_or(0);
        let mut cstmt = db
            .prepare("SELECT id, type, queue, due, ivl, reps, data FROM cards WHERE reps > 0 ORDER BY id ASC")
            .map_err(|e| format!("cards query failed: {e:?}"))?;
        let card_schedules: Vec<(i64, i32, i32, i64, i32, i32, String)> = cstmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
            .map_err(|e| format!("cards map failed: {e:?}"))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(RevlogAudit {
            total_revlogs: ratings.len(),
            ratings,
            reviewed_cards_with_reps: reviewed_cards_with_reps as usize,
            cards_with_fsrs_data: cards_with_fsrs_data as usize,
            card_schedules,
        })
    }

    pub fn close(mut self, mono_secs: u64) -> Result<(), String> {
        let _ = self.clock_guard.flush_checkpoint(mono_secs);
        self.col
            .close(None)
            .map_err(|e| format!("collection close failed: {e:?}"))
    }
}
