//! Official Anki 26.11 `rslib` backend adapter gated by `ClockGuard` (R03, R04, R26).

use std::path::Path;

use anki::card::CardId;
use anki::collection::{Collection, CollectionBuilder};
use anki::scheduler::answering::{CardAnswer, Rating};
use anki_proto::scheduler::bury_or_suspend_cards_request::Mode as BuryOrSuspendMode;
use anki::timestamp::TimestampMillis;
use ultrax_clock_guard::{ClockGuard, ClockTrustState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyGrade {
    Again,
    Hard,
    Good,
    Easy,
}

#[derive(Debug, Clone)]
pub struct DueCounts {
    pub new_count: usize,
    pub learning_count: usize,
    pub review_count: usize,
}

pub struct StudyBackend {
    col: Collection,
    clock_guard: ClockGuard,
}

impl StudyBackend {
    pub fn open(col_path: &Path, clock_ckpt_path: &Path, mono_secs: u64) -> Result<Self, String> {
        let col = CollectionBuilder::new(col_path)
            .build()
            .map_err(|e| format!("failed to open Anki 26.11 collection: {e:?}"))?;
        let clock_guard = ClockGuard::load_or_init(clock_ckpt_path, mono_secs)
            .map_err(|e| format!("failed to load clock guard: {e}"))?;
        Ok(Self { col, clock_guard })
    }

    pub fn clock_guard_mut(&mut self) -> &mut ClockGuard {
        &mut self.clock_guard
    }

    /// Seeds `count` synthetic Basic notes into a named deck using official Anki rslib APIs.
    pub fn seed_synthetic_deck(&mut self, deck_name: &str, count: usize) -> Result<usize, String> {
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
        self.col.set_current_deck(deck.id).map_err(|e| format!("set_current_deck failed: {e:?}"))?;
        Ok(count)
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

    /// Fetches next queued card, answers it with `grade`, and commits durably via Anki rslib.
    /// Refuses to record a review if `ClockGuard` reports an untrusted wall clock (R26).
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

    pub fn close(self) -> Result<(), String> {
        self.col
            .close(None)
            .map_err(|e| format!("collection close failed: {e:?}"))
    }
}
