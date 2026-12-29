//! Official Anki 26.11 `rslib` backend adapter gated by `ClockGuard` (R03, R04, R26).

pub mod deck_options;
pub use deck_options::*;

use std::fs;
use std::path::{Path, PathBuf};

pub use anki::card::CardId;
use anki::collection::{Collection, CollectionBuilder};
use anki::deckconfig::{DeckConfigId, UpdateDeckConfigsRequest};
pub use anki::decks::DeckId;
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

#[derive(Debug, Clone)]
pub struct StudyStats {
    pub total_notes: usize,
    pub total_cards: usize,
    pub total_revlogs: usize,
    pub due: DueCounts,
}

pub struct StudyBackend {
    col_path: PathBuf,
    col: Collection,
    clock_guard: ClockGuard,
}

impl StudyBackend {
    pub fn open(col_path: &Path, clock_ckpt_path: &Path, mono_secs: u64) -> Result<Self, String> {
        Self::open_with_wall_hint(col_path, clock_ckpt_path, mono_secs, None)
    }

    /// Opens an Anki 26.11 collection and passes an optional observed wall-clock hint to ClockGuard
    /// so an erroneous future-dated synced revlog cannot poison a fresh collection without `clock.ckpt`.
    pub fn open_with_wall_hint(
        col_path: &Path,
        clock_ckpt_path: &Path,
        mono_secs: u64,
        observed_wall_secs: Option<i64>,
    ) -> Result<Self, String> {
        if let Some(parent) = col_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut builder = CollectionBuilder::new(col_path);
        if col_path.to_str() != Some(":memory:") {
            builder.with_desktop_media_paths();
        }
        let col = builder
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
            clock_guard.sync_durable_revlog_anchor(max_id_ms / 1000, observed_wall_secs);
        }

        Ok(Self {
            col_path: col_path.to_path_buf(),
            col,
            clock_guard,
        })
    }

    pub fn clock_guard_mut(&mut self) -> &mut ClockGuard {
        &mut self.clock_guard
    }

    /// Lightweight O(1)/COUNT(*) collection statistics avoiding full-table revlog scans.
    pub fn study_stats(&mut self) -> Result<StudyStats, String> {
        let due = self.due_counts()?;
        let db = self.col.storage.db();
        let total_notes: i64 = db
            .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
            .unwrap_or(0);
        let total_cards: i64 = db
            .query_row("SELECT COUNT(*) FROM cards", [], |r| r.get(0))
            .unwrap_or(0);
        let total_revlogs: i64 = db
            .query_row("SELECT COUNT(*) FROM revlog", [], |r| r.get(0))
            .unwrap_or(0);
        Ok(StudyStats {
            total_notes: total_notes.max(0) as usize,
            total_cards: total_cards.max(0) as usize,
            total_revlogs: total_revlogs.max(0) as usize,
            due,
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
        if self.col.undo_status().undo.is_none() {
            return Ok(false);
        }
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
        let ckpt_res = self.clock_guard.flush_checkpoint(mono_secs);
        let col_res = self
            .col
            .close(None)
            .map_err(|e| format!("collection close failed: {e:?}"));
        match (ckpt_res, col_res) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(ce), Ok(())) => Err(format!("clock checkpoint flush failed on close: {ce}")),
            (Ok(()), Err(e)) => Err(e),
            (Err(ce), Err(e)) => Err(format!("{e}; clock checkpoint flush failed: {ce}")),
        }
    }
}

/// Injectable clock interface separating production wall/monotonic time from deterministic tests.
pub trait StudyClock {
    fn wall_unix_secs(&self) -> i64;
    fn mono_secs(&self) -> u64;
}

/// Production clock using real OS wall-clock time and monotonic `Instant`.
pub struct SystemStudyClock {
    start: std::time::Instant,
}

impl SystemStudyClock {
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

impl Default for SystemStudyClock {
    fn default() -> Self {
        Self::new()
    }
}

impl StudyClock for SystemStudyClock {
    fn wall_unix_secs(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn mono_secs(&self) -> u64 {
        self.start.elapsed().as_secs()
    }
}

/// Deterministic clock for reproducible tests and benchmarks.
pub struct DeterministicClock {
    pub wall_secs: std::sync::atomic::AtomicI64,
    pub mono_secs: std::sync::atomic::AtomicU64,
}

impl DeterministicClock {
    pub fn new(wall_secs: i64, mono_secs: u64) -> Self {
        Self {
            wall_secs: std::sync::atomic::AtomicI64::new(wall_secs),
            mono_secs: std::sync::atomic::AtomicU64::new(mono_secs),
        }
    }

    pub fn advance(&self, secs: u64) {
        self.wall_secs
            .fetch_add(secs as i64, std::sync::atomic::Ordering::Relaxed);
        self.mono_secs
            .fetch_add(secs, std::sync::atomic::Ordering::Relaxed);
    }
}

impl StudyClock for DeterministicClock {
    fn wall_unix_secs(&self) -> i64 {
        self.wall_secs.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn mono_secs(&self) -> u64 {
        self.mono_secs.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Exact due card presented to the user, generated by official Anki 26.11 `render_existing_card`.
#[derive(Debug, Clone)]
pub struct PresentedCard {
    pub card_id: CardId,
    pub note_id: i64,
    pub deck_id: DeckId,
    pub deck_name: String,
    pub flag: u32,
    pub interval_labels: [String; 4],
    pub question_html: String,
    pub answer_html: String,
    pub css: String,
    pub current_state: anki::scheduler::states::CardState,
    pub again_state: anki::scheduler::states::CardState,
    pub hard_state: anki::scheduler::states::CardState,
    pub good_state: anki::scheduler::states::CardState,
    pub easy_state: anki::scheduler::states::CardState,
}

#[derive(Debug, Clone)]
pub struct DeckRow {
    pub deck_id: DeckId,
    pub name: String,
    pub full_name: String,
    pub level: u32,
    pub has_children: bool,
    pub collapsed: bool,
    pub new_count: u32,
    pub learn_count: u32,
    pub review_count: u32,
}

#[derive(Debug, Clone)]
pub struct GradeCommitOutcome {
    pub card_id: CardId,
    pub checkpoint_warning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StudentStats {
    pub reviews_today: u32,
    pub study_mins_today: u32,
    pub retention_pct: Option<u32>,
    pub daily_goal: u32,
    pub upcoming_7d: [u32; 7],
    pub heatmap_112d: [u32; 112],
    pub streak_days: u32,
}

/// Normalizes Anki's internal U+001F deck hierarchy separator to user-facing `::`.
pub fn normalize_deck_name(raw: &str) -> String {
    raw.replace('\u{001f}', "::")
}

impl StudyBackend {
    pub fn list_decks(&self) -> Result<Vec<(DeckId, String)>, String> {
        let db = self.col.storage.db();
        let mut stmt = db
            .prepare("SELECT id, name FROM decks ORDER BY name ASC")
            .map_err(|e| format!("list_decks prepare: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                let raw = r.get::<_, String>(1)?;
                Ok((DeckId(r.get::<_, i64>(0)?), normalize_deck_name(&raw)))
            })
            .map_err(|e| format!("list_decks query: {e}"))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    pub fn select_deck(&mut self, deck_id: DeckId) -> Result<(), String> {
        self.col
            .set_current_deck(deck_id)
            .map_err(|e| format!("set_current_deck failed: {e:?}"))?;
        Ok(())
    }

    /// Retrieves the current top due card and generates its official Anki 26.11 HTML/CSS.
    /// Never auto-seeds an empty collection.
    pub fn peek_current_card(&mut self) -> Result<Option<PresentedCard>, String> {
        let mut queued = self
            .col
            .get_queued_cards(1, false)
            .map_err(|e| format!("get_queued_cards failed: {e:?}"))?;
        let Some(qc) = queued.cards.pop() else {
            return Ok(None);
        };
        let card_id = qc.card.id();
        let note_id = qc.card.note_id().0;
        let deck_id = qc.card.deck_id();
        let flag: u32 = self
            .col
            .storage
            .db()
            .query_row("SELECT flags & 7 FROM cards WHERE id = ?1", [card_id.0], |r| r.get::<_, u32>(0))
            .unwrap_or(0);
        let labels_vec = self.col.describe_next_states(&qc.states).unwrap_or_default();
        let defaults = ["<1m", "6m", "10m", "4d"];
        let interval_labels = [
            labels_vec.first().cloned().unwrap_or_else(|| defaults[0].to_string()),
            labels_vec.get(1).cloned().unwrap_or_else(|| defaults[1].to_string()),
            labels_vec.get(2).cloned().unwrap_or_else(|| defaults[2].to_string()),
            labels_vec.get(3).cloned().unwrap_or_else(|| defaults[3].to_string()),
        ];
        let deck_name = self
            .list_decks()
            .ok()
            .and_then(|ds| ds.into_iter().find(|(id, _)| *id == deck_id).map(|(_, n)| n))
            .unwrap_or_else(|| "Default".to_string());
        let rendered = self
            .col
            .render_existing_card(card_id, false, false)
            .map_err(|e| format!("render_existing_card failed: {e:?}"))?;
        Ok(Some(PresentedCard {
            card_id,
            note_id,
            deck_id,
            deck_name,
            flag,
            interval_labels,
            question_html: rendered.question().into_owned(),
            answer_html: rendered.answer().into_owned(),
            css: rendered.css,
            current_state: qc.states.current,
            again_state: qc.states.again,
            hard_state: qc.states.hard,
            good_state: qc.states.good,
            easy_state: qc.states.easy,
        }))
    }

    /// Grades the EXACT card currently displayed to the user, gated by ClockGuard + StudyClock.
    /// Once `rslib` commits the answer to SQLite, a subsequent clock-checkpoint failure is surfaced
    /// as `checkpoint_warning` rather than masking the already-committed review.
    pub fn grade_presented_card(
        &mut self,
        presented: &PresentedCard,
        grade: StudyGrade,
        ms_taken: u32,
        clock: &dyn StudyClock,
    ) -> Result<GradeCommitOutcome, String> {
        let wall_unix_secs = clock.wall_unix_secs();
        let mono_secs = clock.mono_secs();
        match self.clock_guard.evaluate(wall_unix_secs) {
            ClockTrustState::Trusted { .. } => {}
            other => {
                return Err(format!(
                    "blocked review due to untrusted offline clock: {other:?}"
                ));
            }
        }
        let (rating, new_state) = match grade {
            StudyGrade::Again => (Rating::Again, presented.again_state.clone()),
            StudyGrade::Hard => (Rating::Hard, presented.hard_state.clone()),
            StudyGrade::Good => (Rating::Good, presented.good_state.clone()),
            StudyGrade::Easy => (Rating::Easy, presented.easy_state.clone()),
        };
        let mut ans = CardAnswer {
            card_id: presented.card_id,
            current_state: presented.current_state.clone(),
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
        let checkpoint_warning = match self
            .clock_guard
            .record_trusted_checkpoint(wall_unix_secs, mono_secs)
        {
            Ok(()) => None,
            Err(e) => Some(format!("clock checkpoint failed: {e}")),
        };
        Ok(GradeCommitOutcome {
            card_id: presented.card_id,
            checkpoint_warning,
        })
    }

    pub fn recover_clock_manual(
        &mut self,
        verified_wall_secs: i64,
        mono_secs: u64,
    ) -> Result<(), String> {
        self.clock_guard
            .apply_manual_or_ntp_recovery(verified_wall_secs, mono_secs)
            .map_err(|e| format!("clock recovery failed: {e}"))
    }

    pub fn set_flag(&mut self, card_id: CardId, flag: u32) -> Result<(), String> {
        self.col
            .set_card_flag(&[card_id], flag)
            .map_err(|e| format!("set_card_flag failed: {e:?}"))?;
        Ok(())
    }

    pub fn suspend_note(&mut self, card_id: CardId) -> Result<(), String> {
        let ids: Vec<CardId> = {
            let db = self.col.storage.db();
            let mut stmt = db
                .prepare("SELECT id FROM cards WHERE nid = (SELECT nid FROM cards WHERE id = ?1)")
                .map_err(|e| format!("suspend_note prepare: {e}"))?;
            let rows: Vec<CardId> = stmt.query_map([card_id.0], |r| Ok(CardId(r.get::<_, i64>(0)?)))
                .map_err(|e| format!("suspend_note query: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };
        if !ids.is_empty() {
            self.col
                .bury_or_suspend_cards(&ids, BuryOrSuspendMode::Suspend)
                .map_err(|e| format!("suspend_note failed: {e:?}"))?;
        }
        Ok(())
    }

    pub fn deck_tree_rows(&mut self) -> Result<Vec<DeckRow>, String> {
        self.deck_tree_rows_at(anki::timestamp::TimestampSecs::now().0)
    }

    pub fn deck_tree_rows_at(&mut self, now_unix_secs: i64) -> Result<Vec<DeckRow>, String> {
        let ts = if now_unix_secs > 0 {
            anki::timestamp::TimestampSecs(now_unix_secs)
        } else {
            anki::timestamp::TimestampSecs::now()
        };
        let tree = self
            .col
            .deck_tree(Some(ts))
            .map_err(|e| format!("deck_tree failed: {e:?}"))?;
        let mut out = Vec::new();
        fn walk(
            node: &anki_proto::decks::DeckTreeNode,
            prefix: &str,
            out: &mut Vec<DeckRow>,
        ) {
            for ch in &node.children {
                let norm_name = normalize_deck_name(&ch.name);
                let full_name = if prefix.is_empty() {
                    norm_name.clone()
                } else {
                    format!("{prefix}::{norm_name}")
                };
                out.push(DeckRow {
                    deck_id: DeckId(ch.deck_id),
                    name: norm_name,
                    full_name: full_name.clone(),
                    level: ch.level.saturating_sub(1),
                    has_children: !ch.children.is_empty(),
                    collapsed: ch.collapsed,
                    new_count: ch.new_count,
                    learn_count: ch.learn_count,
                    review_count: ch.review_count,
                });
                if !ch.collapsed {
                    walk(ch, &full_name, out);
                }
            }
        }
        walk(&tree, "", &mut out);
        Ok(out)
    }

    pub fn toggle_deck_collapsed(&mut self, deck_id: DeckId, currently_collapsed: bool) -> Result<(), String> {
        self.col
            .set_deck_collapsed(
                deck_id,
                !currently_collapsed,
                anki_proto::decks::set_deck_collapsed_request::Scope::Reviewer,
            )
            .map_err(|e| format!("set_deck_collapsed failed: {e:?}"))?;
        Ok(())
    }

    /// Resets (forgets) all cards in `deck_id` and its subdecks back to New,
    /// matching Desktop Anki's Forget action (clears FSRS memory, intervals, reps, lapses)
    /// and clears today's studied counters on affected and ancestor decks so limits start fresh.
    pub fn reset_deck_progress(&mut self, deck_id: DeckId) -> Result<usize, String> {
        let target_and_children = self
            .col
            .get_deck_and_child_names(deck_id)
            .map_err(|e| format!("get_deck_and_child_names failed: {e:?}"))?;
        let mut target_ids: Vec<DeckId> = target_and_children.iter().map(|(id, _)| *id).collect();
        if target_ids.is_empty() {
            target_ids.push(deck_id);
        }

        // Collect all cards belonging to target deck and any child subdecks.
        let id_csv = target_ids
            .iter()
            .map(|d| d.0.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT id FROM cards WHERE did IN ({id_csv}) OR odid IN ({id_csv})"
        );
        let cids: Vec<CardId> = {
            let db = self.col.storage.db();
            let mut stmt = db
                .prepare(&sql)
                .map_err(|e| format!("reset_deck_progress prepare: {e}"))?;
            let rows = stmt
                .query_map([], |r| Ok(CardId(r.get::<_, i64>(0)?)))
                .map_err(|e| format!("reset_deck_progress query: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        if !cids.is_empty() {
            self.col
                .reschedule_cards_as_new(
                    &cids,
                    true,
                    true,
                    true,
                    Some(anki_proto::scheduler::schedule_cards_as_new_request::Context::Browser),
                )
                .map_err(|e| format!("reschedule_cards_as_new failed: {e:?}"))?;
        }

        // Also clear today's studied counters on target, child, and ancestor decks
        // so resetting a deck immediately makes its daily new/review allowance available.
        let mut reset_deck_ids = target_ids.clone();
        if let Some((_, root_name)) = target_and_children.first() {
            let parts: Vec<&str> = root_name.split("::").collect();
            for i in 1..parts.len() {
                let ancestor = parts[..i].join("::");
                if let Ok(Some(aid)) = self.col.get_deck_id(&ancestor) {
                    if !reset_deck_ids.contains(&aid) {
                        reset_deck_ids.push(aid);
                    }
                }
            }
        }
        for did in reset_deck_ids {
            if let Ok(Some(deck_arc)) = self.col.get_deck(did) {
                let mut deck = (*deck_arc).clone();
                if deck.common.new_studied != 0
                    || deck.common.learning_studied != 0
                    || deck.common.review_studied != 0
                {
                    deck.common.new_studied = 0;
                    deck.common.learning_studied = 0;
                    deck.common.review_studied = 0;
                    let _ = self.col.update_deck(&mut deck);
                }
            }
        }

        Ok(cids.len())
    }

    pub fn student_stats(&self, now_unix_secs: i64) -> StudentStats {
        let db = self.col.storage.db();
        let day_secs = 86_400i64;
        let today_start_ms = (now_unix_secs - (now_unix_secs.rem_euclid(day_secs))) * 1000;

        let (reviews_today, study_ms_today, pass_today): (i64, i64, i64) = db
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(time), 0), COALESCE(SUM(CASE WHEN ease > 1 THEN 1 ELSE 0 END), 0) FROM revlog WHERE id >= ?1",
                [today_start_ms],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap_or((0, 0, 0));

        let retention_pct = if reviews_today > 0 {
            Some(((pass_today as f64 / reviews_today as f64) * 100.0).round() as u32)
        } else {
            let (tot, pass): (i64, i64) = db
                .query_row(
                    "SELECT COUNT(*), COALESCE(SUM(CASE WHEN ease > 1 THEN 1 ELSE 0 END), 0) FROM revlog",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or((0, 0));
            if tot > 0 {
                Some(((pass as f64 / tot as f64) * 100.0).round() as u32)
            } else {
                None
            }
        };

        let mut heatmap_112d = [0u32; 112];
        let start_112_ms = today_start_ms - 111 * day_secs * 1000;
        if let Ok(mut stmt) = db.prepare("SELECT id FROM revlog WHERE id >= ?1") {
            if let Ok(rows) = stmt.query_map([start_112_ms], |r| r.get::<_, i64>(0)) {
                for id_ms in rows.flatten() {
                    let idx = ((id_ms - start_112_ms) / (day_secs * 1000)).clamp(0, 111) as usize;
                    heatmap_112d[idx] = heatmap_112d[idx].saturating_add(1);
                }
            }
        }
        let mut streak_days = 0u32;
        for &c in heatmap_112d.iter().rev() {
            if c > 0 {
                streak_days += 1;
            } else if streak_days > 0 {
                break;
            } else {
                // Allow streak to still count if user hasn't reviewed today yet
                continue;
            }
        }

        let mut upcoming_7d = [0u32; 7];
        let crt_secs: i64 = db
            .query_row("SELECT crt FROM col LIMIT 1", [], |r| r.get(0))
            .unwrap_or(now_unix_secs);
        let today_day = ((now_unix_secs - crt_secs) / day_secs).max(0);
        if let Ok(mut stmt) = db.prepare("SELECT due FROM cards WHERE queue = 2 AND due >= ?1 AND due < ?2") {
            if let Ok(rows) = stmt.query_map([today_day, today_day + 7], |r| r.get::<_, i64>(0)) {
                for due in rows.flatten() {
                    let d = (due - today_day).clamp(0, 6) as usize;
                    upcoming_7d[d] = upcoming_7d[d].saturating_add(1);
                }
            }
        }

        StudentStats {
            reviews_today: reviews_today.max(0) as u32,
            study_mins_today: ((study_ms_today.max(0) + 59_999) / 60_000) as u32,
            retention_pct,
            daily_goal: 120,
            upcoming_7d,
            heatmap_112d,
            streak_days,
        }
    }

    /// Explicitly seeds a synthetic compatibility-corpus deck into a disposable collection.
    /// Contains real HTML/CSS, tables, lists, local SVG, Canvas QuickJS, hints, medical/RTL Unicode,
    /// and an adversarial remote-script card. Never called automatically by `open()`.
    pub fn import_apkg(&mut self, apkg_path: &Path) -> Result<(usize, usize), String> {
        let out = self
            .col
            .import_apkg(apkg_path, anki_proto::import_export::ImportAnkiPackageOptions { with_scheduling: true, with_deck_configs: true, ..Default::default() })
            .map_err(|e| format!("import_apkg({}): {e}", apkg_path.display()))?;
        let imported_notes = out.output.new.len() + out.output.updated.len();
        let decks = self.list_decks().map(|d| d.len()).unwrap_or(0);
        Ok((decks, imported_notes))
    }

    pub fn seed_compat_corpus_deck(&mut self, media_dir: &Path) -> Result<DeckId, String> {
        fs::create_dir_all(media_dir).map_err(|e| e.to_string())?;
        // Write a valid local PNG into collection.media/ so local image decoding & caching are exercised end-to-end.
        const CORPUS_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
            0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10,
            0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0xF3, 0xFF, 0x61, 0x00, 0x00, 0x00,
            0x22, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0x50, 0x48, 0xF0, 0xFB,
            0x4F, 0x09, 0x66, 0x00, 0x11, 0x3F, 0xBE, 0xBD, 0x27, 0x0B, 0x8F, 0x1A,
            0x30, 0x6A, 0xC0, 0xA8, 0x01, 0xD4, 0x36, 0x80, 0x12, 0x0C, 0x00, 0x15,
            0x2E, 0x60, 0xAA, 0xC5, 0x04, 0x5F, 0xD7, 0x00, 0x00, 0x00, 0x00, 0x49,
            0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        fs::write(media_dir.join("corpus_diagram.png"), CORPUS_PNG).map_err(|e| e.to_string())?;
        let deck = self
            .col
            .get_or_create_normal_deck("UltraX::CompatCorpus")
            .map_err(|e| format!("create corpus deck: {e:?}"))?;
        let deck_id = deck.id;
        let nt = self
            .col
            .get_notetype_by_name("Basic")
            .map_err(|e| format!("get Basic notetype: {e:?}"))?
            .ok_or("Basic notetype missing")?;

        let cards: &[(&str, &str)] = &[
            (
                "<h2>Card 1: Nested HTML &amp; CSS + Table</h2><div style=\"color:#7cc4ff;font-size:20px;\">Which beta-blocker is <b>Beta-1 selective</b>?</div><img src=\"corpus_diagram.png\" /><table><tr><th>Drug</th><th>Receptor</th><th>Caution</th></tr><tr><td>Metoprolol</td><td>Beta-1</td><td>AV block</td></tr><tr><td>Propranolol</td><td>Beta-1/2</td><td>Asthma</td></tr></table>",
                "<div style=\"color:#78eb9a;font-size:22px;\"><b>Metoprolol</b> (Beta-1 selective)</div><ul><li>Decreases SA/AV nodal conduction</li><li>Spares Beta-2 bronchodilation at low doses</li></ul>",
            ),
            (
                "<h2>Card 2: SVG Image Occlusion &amp; Medical Unicode</h2><p>Identify the occluded cardiac structure (α β μ ± ≥ ≤ ° → Δ H₂O Ca²⁺):</p><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"360\" height=\"180\"><rect x=\"0\" y=\"0\" width=\"360\" height=\"180\" fill=\"#232c3b\"/><circle cx=\"180\" cy=\"90\" r=\"65\" fill=\"#3a5170\" stroke=\"#88b8ff\" stroke-width=\"4\"/><rect class=\"qshape\" x=\"115\" y=\"50\" width=\"130\" height=\"32\" fill=\"#ff7e7e\"/></svg>",
                "<p style=\"color:#78eb9a;\"><b>Left Ventricle / Aortic Valve</b> — Arabic RTL: الطب القلبي</p><details><summary>Clinical Pearl Hint</summary>S3 gallop indicates volume overload.</details>",
            ),
            (
                "<h2>Card 3: Sandboxed QuickJS Canvas 2D Occlusion</h2><canvas id=\"io-canvas\" width=\"360\" height=\"160\"></canvas><script>var c=document.getElementById('io-canvas');var ctx=c.getContext('2d');ctx.fillStyle='#232c3b';ctx.fillRect(0,0,360,160);ctx.fillStyle='#ff7e7e';ctx.fillRect(30,30,140,40);ctx.strokeStyle='#ffffff';ctx.strokeRect(30,30,140,40);ctx.fillStyle='#ffffff';ctx.fillText('Canvas Mask',42,42);</script>",
                "<p style=\"color:#78eb9a;\"><b>Canvas 2D Mask Revealed</b> — Audio: [sound:heart_murmur.opus]</p>",
            ),
            (
                "<h2>Card 4: Unsupported &amp; Adversarial Guard</h2><p>Testing non-silent remote resource and infinite-loop protection:</p><img src=\"https://example.invalid/blocked.png\"/><script>while(true){}</script>",
                "<p>Remote resources and runaway scripts are blocked with visible on-card notices rather than silent omission.</p>",
            ),
        ];

        for (front, back) in cards {
            let mut note = anki::notes::Note::new(&nt);
            note.set_field(0, (*front).to_string()).map_err(|e| format!("{e:?}"))?;
            note.set_field(1, (*back).to_string()).map_err(|e| format!("{e:?}"))?;
            self.col
                .add_note(&mut note, deck_id)
                .map_err(|e| format!("add_note: {e:?}"))?;
        }
        self.configure_deck_limits(deck_id, 9999, 9999, true)?;
        self.select_deck(deck_id)?;
        Ok(deck_id)
    }
}

#[cfg(test)]
mod deck_tree_and_reset_tests {
    use super::*;

    #[test]
    fn deck_tree_populates_counts_and_reset_progress_restores_new() {
        let dir = std::env::temp_dir().join(format!("gnosis_adapter_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let col_path = dir.join("collection.anki2");
        let ckpt_path = dir.join("clock.ckpt");
        let now = anki::timestamp::TimestampSecs::now().0;
        let mut backend = StudyBackend::open_with_wall_hint(&col_path, &ckpt_path, 1, Some(now)).unwrap();
        let did = backend.seed_synthetic_deck("Parent::ChildDeck", 5).unwrap();
        backend.configure_deck_limits(did, 20, 200, true).unwrap();

        let mut rows = backend.deck_tree_rows_at(now).unwrap();
        if let Some(p) = rows.iter().find(|r| r.name == "Parent" && r.collapsed).cloned() {
            backend.toggle_deck_collapsed(p.deck_id, true).unwrap();
            rows = backend.deck_tree_rows_at(now).unwrap();
        }
        let child = rows.iter().find(|r| r.deck_id == did).expect("child row");
        assert_eq!(child.new_count, 5, "deck_tree_rows_at must populate real new_count");

        let parent = rows.iter().find(|r| r.name == "Parent").expect("parent row");
        assert!(parent.has_children);
        assert!(!parent.collapsed);
        backend.toggle_deck_collapsed(parent.deck_id, false).unwrap();
        let collapsed_rows = backend.deck_tree_rows_at(now).unwrap();
        assert!(collapsed_rows.iter().all(|r| r.deck_id != did), "collapsing parent hides child");
        backend.toggle_deck_collapsed(parent.deck_id, true).unwrap();

        // Review 2 cards so progress exists
        backend.select_deck(did).unwrap();
        for i in 0..2 {
            let card = backend.peek_current_card().unwrap().expect("card");
            let clk = DeterministicClock::new(now + i as i64, 10 + i as u64);
            backend.grade_presented_card(&card, StudyGrade::Good, 1500, &clk).unwrap();
        }
        let after_rev = backend.deck_tree_rows_at(now).unwrap();
        let child_after = after_rev.iter().find(|r| r.deck_id == did).unwrap();
        assert!(child_after.new_count < 5);

        // Reset deck progress
        let reset_n = backend.reset_deck_progress(did).unwrap();
        assert_eq!(reset_n, 5);
        let after_reset = backend.deck_tree_rows_at(now).unwrap();
        let child_reset = after_reset.iter().find(|r| r.deck_id == did).unwrap();
        assert_eq!(child_reset.new_count, 5);
        assert_eq!(child_reset.learn_count, 0);
        assert_eq!(child_reset.review_count, 0);

        let _ = backend.close(20);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
