//! Configurable input abstraction layer with debounce and double-grade protection (R08).

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StudyAction {
    Reveal,
    GradeAgain,
    GradeHard,
    GradeGood,
    GradeEasy,
    Undo,
    Flag,
    Suspend,
    Bury,
    NavUp,
    NavDown,
    NavLeft,
    NavRight,
    Menu,
    Back,
    EmergencyExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
    Repeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawInputEvent {
    pub code: u16,
    pub state: KeyState,
    pub timestamp_ms: u64,
}

pub struct InputMapper {
    bindings: HashMap<u16, StudyAction>,
    debounce_ms: u64,
    last_press_ms: HashMap<u16, u64>,
    answer_revealed: bool,
}

impl InputMapper {
    /// Candidate R36 Ultra X mapping (4 rear buttons -> 4 grades after reveal; front A -> reveal).
    /// All bindings are configurable at runtime and not hardcoded to one physical layout.
    pub fn candidate_r36_ultra_x(debounce_ms: u64) -> Self {
        let mut bindings = HashMap::new();
        // Provisional Linux evdev codes from upstream DTB (verified at G4):
        bindings.insert(0x138, StudyAction::GradeAgain); // BTN_TL2
        bindings.insert(0x136, StudyAction::GradeHard); // BTN_TL
        bindings.insert(0x137, StudyAction::GradeGood); // BTN_TR
        bindings.insert(0x139, StudyAction::GradeEasy); // BTN_TR2
        bindings.insert(0x131, StudyAction::Reveal); // BTN_A
        bindings.insert(0x130, StudyAction::Back); // BTN_B
        bindings.insert(0x133, StudyAction::Undo); // BTN_X
        bindings.insert(0x134, StudyAction::Flag); // BTN_Y
        bindings.insert(0x220, StudyAction::NavUp);
        bindings.insert(0x221, StudyAction::NavDown);
        bindings.insert(0x222, StudyAction::NavLeft);
        bindings.insert(0x223, StudyAction::NavRight);
        bindings.insert(0x2c1, StudyAction::Menu); // BTN_START
        bindings.insert(0x2c4, StudyAction::EmergencyExit); // BTN_F
        Self {
            bindings,
            debounce_ms,
            last_press_ms: HashMap::new(),
            answer_revealed: false,
        }
    }

    pub fn set_answer_revealed(&mut self, revealed: bool) {
        self.answer_revealed = revealed;
    }

    pub fn rebind(&mut self, code: u16, action: StudyAction) {
        self.bindings.insert(code, action);
    }

    pub fn handle_event(&mut self, ev: RawInputEvent) -> Option<StudyAction> {
        if ev.state != KeyState::Pressed {
            return None; // Ignore key repeats and releases for grading safety
        }
        if let Some(&prev) = self.last_press_ms.get(&ev.code) {
            if ev.timestamp_ms.saturating_sub(prev) < self.debounce_ms {
                return None;
            }
        }
        let action = *self.bindings.get(&ev.code)?;
        let is_grade = matches!(
            action,
            StudyAction::GradeAgain
                | StudyAction::GradeHard
                | StudyAction::GradeGood
                | StudyAction::GradeEasy
        );
        if is_grade && !self.answer_revealed {
            return None; // Prevent accidental grading before reveal
        }
        self.last_press_ms.insert(ev.code, ev.timestamp_ms);
        if is_grade {
            self.answer_revealed = false; // Serialize grading; require next reveal
        }
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_grade_before_reveal_and_prevents_double_grade() {
        let mut m = InputMapper::candidate_r36_ultra_x(50);
        // Grade before reveal is ignored
        assert_eq!(
            m.handle_event(RawInputEvent {
                code: 0x137,
                state: KeyState::Pressed,
                timestamp_ms: 100
            }),
            None
        );
        // Reveal then grade succeeds once
        m.set_answer_revealed(true);
        assert_eq!(
            m.handle_event(RawInputEvent {
                code: 0x137,
                state: KeyState::Pressed,
                timestamp_ms: 200
            }),
            Some(StudyAction::GradeGood)
        );
        // Immediate repeat or second press before next reveal is blocked
        assert_eq!(
            m.handle_event(RawInputEvent {
                code: 0x137,
                state: KeyState::Repeat,
                timestamp_ms: 210
            }),
            None
        );
        assert_eq!(
            m.handle_event(RawInputEvent {
                code: 0x137,
                state: KeyState::Pressed,
                timestamp_ms: 400
            }),
            None
        );
    }
}
