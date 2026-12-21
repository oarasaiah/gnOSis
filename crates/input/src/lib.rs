//! Configurable input abstraction layer with debounce, double-grade protection,
//! runtime keymap overrides, analog joystick support, and Linux `evdev` multiplexing (R08).

pub mod evdev;

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StudyAction {
    Reveal,
    Confirm,
    GradeAgain,
    GradeHard,
    GradeGood,
    GradeEasy,
    Undo,
    Flag,
    Suspend,
    Bury,
    ToggleHints,
    ToggleZoom,
    ResetZoom,
    NavUp,
    NavDown,
    NavLeft,
    NavRight,
    SwitchView(u8),
    Menu,
    Back,
    ToggleActions,
    ToggleSwitcher,
    ToggleQuickControls,
    ToggleTheme,
    VolumeUp,
    VolumeDown,
    VolumeMute,
    Help,
    PowerButton,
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StickState {
    pub lx: i8,
    pub ly: i8,
    pub rx: i8,
    pub ry: i8,
}

impl StickState {
    pub fn is_active(&self) -> bool {
        self.lx != 0 || self.ly != 0 || self.rx != 0 || self.ry != 0
    }
}

pub struct InputMapper {
    bindings: HashMap<u16, StudyAction>,
    debounce_ms: u64,
    last_press_ms: HashMap<u16, u64>,
    grade_guard_active: bool,
}

impl InputMapper {
    /// Verified R36 Ultra X mapping:
    /// - Rear L1/L2/R2/R1 left-to-right -> Again / Hard / Good / Easy (guarded on unrevealed Anki cards)
    /// - Front Nintendo-style layout: Bottom B (0x130, Yellow) = Confirm, Right A (0x131, Red) = Back,
    ///   Top X (0x133, Blue) = Undo, Left Y (0x134, Green) = Actions
    /// - SELECT (0x13a) = Quick Controls, START (0x13b) = Quick Switcher, FN (0x13c) = Help
    /// - L3/R3 (0x13d/0x13e) = ResetZoom
    /// - Volume rocker (adc-keys event4): 115=VolUp, 114=VolDown, 113=Mute
    pub fn candidate_r36_ultra_x(debounce_ms: u64) -> Self {
        let mut bindings = HashMap::new();
        // Rear 4 buttons (left-to-right: L1, L2, R2, R1)
        bindings.insert(0x136, StudyAction::GradeAgain); // BTN_TL (L1)
        bindings.insert(0x138, StudyAction::GradeHard);  // BTN_TL2 (L2)
        bindings.insert(0x139, StudyAction::GradeGood);  // BTN_TR2 (R2)
        bindings.insert(0x137, StudyAction::GradeEasy);  // BTN_TR (R1)
        // Face buttons (B bottom = Confirm, A right = Back, X top = Undo, Y left = Actions)
        bindings.insert(0x130, StudyAction::Confirm);       // BTN_SOUTH (B, Yellow)
        bindings.insert(0x131, StudyAction::Back);          // BTN_EAST (A, Red)
        bindings.insert(0x133, StudyAction::Undo);          // BTN_NORTH (X, Blue)
        bindings.insert(0x134, StudyAction::ToggleActions); // BTN_WEST (Y, Green)
        // D-pad
        bindings.insert(0x220, StudyAction::NavUp);
        bindings.insert(0x221, StudyAction::NavDown);
        bindings.insert(0x222, StudyAction::NavLeft);
        bindings.insert(0x223, StudyAction::NavRight);
        // System & stick clicks (both real R36 Ultra X codes and generic SBC aliases)
        bindings.insert(0x13a, StudyAction::ToggleQuickControls); // BTN_SELECT
        bindings.insert(0x2c0, StudyAction::ToggleQuickControls); // alias
        bindings.insert(0x13b, StudyAction::ToggleSwitcher);      // BTN_START
        bindings.insert(0x2c1, StudyAction::ToggleSwitcher);      // alias
        bindings.insert(0x13c, StudyAction::Help);                // BTN_MODE / FN
        bindings.insert(0x13d, StudyAction::ResetZoom);           // BTN_THUMBL (L3)
        bindings.insert(0x13e, StudyAction::ResetZoom);           // BTN_THUMBR (R3)
        // Hardware volume rocker & power key
        bindings.insert(115, StudyAction::VolumeUp);    // KEY_VOLUMEUP (0x73)
        bindings.insert(114, StudyAction::VolumeDown);  // KEY_VOLUMEDOWN (0x72)
        bindings.insert(113, StudyAction::VolumeMute);  // KEY_MUTE (0x71)
        bindings.insert(116, StudyAction::PowerButton); // KEY_POWER (0x74)
        Self {
            bindings,
            debounce_ms,
            last_press_ms: HashMap::new(),
            grade_guard_active: true,
        }
    }

    /// Board-agnostic SBC mapping combining handheld gamepad buttons AND standard Linux USB keyboard codes.
    pub fn default_sbc_with_keyboard(debounce_ms: u64) -> Self {
        let mut m = Self::candidate_r36_ultra_x(debounce_ms);
        m.rebind(57, StudyAction::Reveal);        // KEY_SPACE
        m.rebind(28, StudyAction::Confirm);       // KEY_ENTER
        m.rebind(1, StudyAction::Back);           // KEY_ESC
        m.rebind(2, StudyAction::GradeAgain);     // KEY_1
        m.rebind(3, StudyAction::GradeHard);      // KEY_2
        m.rebind(4, StudyAction::GradeGood);      // KEY_3
        m.rebind(5, StudyAction::GradeEasy);      // KEY_4
        m.rebind(22, StudyAction::Undo);          // KEY_U
        m.rebind(35, StudyAction::ToggleHints);   // KEY_H
        m.rebind(44, StudyAction::ToggleZoom);    // KEY_Z
        m.rebind(33, StudyAction::Flag);          // KEY_F
        m.rebind(31, StudyAction::Suspend);       // KEY_S
        m.rebind(48, StudyAction::Bury);          // KEY_B
        m.rebind(15, StudyAction::ToggleSwitcher);// KEY_TAB
        m.rebind(103, StudyAction::NavUp);        // KEY_UP
        m.rebind(108, StudyAction::NavDown);      // KEY_DOWN
        m.rebind(105, StudyAction::NavLeft);      // KEY_LEFT
        m.rebind(106, StudyAction::NavRight);     // KEY_RIGHT
        m.rebind(59, StudyAction::SwitchView(0)); // KEY_F1
        m.rebind(60, StudyAction::SwitchView(1)); // KEY_F2
        m.rebind(61, StudyAction::SwitchView(2)); // KEY_F3
        m.rebind(62, StudyAction::SwitchView(3)); // KEY_F4
        m.rebind(63, StudyAction::SwitchView(4)); // KEY_F5
        m.rebind(16, StudyAction::EmergencyExit); // KEY_Q
        m
    }

    /// Loads `code=Action` overrides (e.g. `0x136=GradeAgain` or `57=Reveal`) from a config string.
    pub fn load_config_overrides(&mut self, config: &str) -> usize {
        let mut count = 0usize;
        for line in config.lines() {
            let clean = line.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = clean.split_once('=') else { continue };
            let k = k.trim();
            let code = if let Some(hex) = k.strip_prefix("0x").or_else(|| k.strip_prefix("0X")) {
                u16::from_str_radix(hex, 16).ok()
            } else {
                k.parse::<u16>().ok()
            };
            let action = match v.trim() {
                "Reveal" => Some(StudyAction::Reveal),
                "Confirm" => Some(StudyAction::Confirm),
                "GradeAgain" => Some(StudyAction::GradeAgain),
                "GradeHard" => Some(StudyAction::GradeHard),
                "GradeGood" => Some(StudyAction::GradeGood),
                "GradeEasy" => Some(StudyAction::GradeEasy),
                "Undo" => Some(StudyAction::Undo),
                "Flag" => Some(StudyAction::Flag),
                "Suspend" => Some(StudyAction::Suspend),
                "Bury" => Some(StudyAction::Bury),
                "ToggleHints" => Some(StudyAction::ToggleHints),
                "ToggleZoom" => Some(StudyAction::ToggleZoom),
                "ResetZoom" => Some(StudyAction::ResetZoom),
                "NavUp" => Some(StudyAction::NavUp),
                "NavDown" => Some(StudyAction::NavDown),
                "NavLeft" => Some(StudyAction::NavLeft),
                "NavRight" => Some(StudyAction::NavRight),
                "Menu" => Some(StudyAction::Menu),
                "Back" => Some(StudyAction::Back),
                "ToggleActions" => Some(StudyAction::ToggleActions),
                "ToggleSwitcher" => Some(StudyAction::ToggleSwitcher),
                "ToggleQuickControls" => Some(StudyAction::ToggleQuickControls),
                "ToggleTheme" => Some(StudyAction::ToggleTheme),
                "VolumeUp" => Some(StudyAction::VolumeUp),
                "VolumeDown" => Some(StudyAction::VolumeDown),
                "VolumeMute" => Some(StudyAction::VolumeMute),
                "Help" => Some(StudyAction::Help),
                "PowerButton" => Some(StudyAction::PowerButton),
                "EmergencyExit" => Some(StudyAction::EmergencyExit),
                _ => None,
            };
            if let (Some(c), Some(a)) = (code, action) {
                self.rebind(c, a);
                count += 1;
            }
        }
        count
    }

    pub fn rebind(&mut self, code: u16, action: StudyAction) {
        self.bindings.insert(code, action);
    }

    pub fn set_answer_revealed(&mut self, revealed: bool) {
        self.grade_guard_active = !revealed;
    }

    /// Enables or disables the unrevealed-card grade guard.
    /// Active ONLY when reviewing an unrevealed Anki card; disabled in Slides/other apps so L1/L2/R2/R1 work freely.
    pub fn set_grade_guard(&mut self, active: bool) {
        self.grade_guard_active = active;
    }

    pub fn handle_event(&mut self, ev: RawInputEvent) -> Option<StudyAction> {
        // Allow key repeat for D-pad navigation & volume rocker, block repeat on grading/confirm
        let action = *self.bindings.get(&ev.code)?;
        let allow_repeat = matches!(
            action,
            StudyAction::NavUp
                | StudyAction::NavDown
                | StudyAction::NavLeft
                | StudyAction::NavRight
                | StudyAction::VolumeUp
                | StudyAction::VolumeDown
        );
        if ev.state == KeyState::Released {
            return None;
        }
        if ev.state == KeyState::Repeat && !allow_repeat {
            return None;
        }

        if let Some(&prev) = self.last_press_ms.get(&ev.code) {
            if ev.timestamp_ms.saturating_sub(prev) < self.debounce_ms {
                return None;
            }
        }
        self.last_press_ms.insert(ev.code, ev.timestamp_ms);

        // Guard against accidental grading before answer reveal
        if self.grade_guard_active
            && matches!(
                action,
                StudyAction::GradeAgain
                    | StudyAction::GradeHard
                    | StudyAction::GradeGood
                    | StudyAction::GradeEasy
            )
        {
            return None;
        }
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_grade_before_reveal_and_debounces() {
        let mut m = InputMapper::candidate_r36_ultra_x(50);
        // Blocked before reveal (0x137 = R1 = GradeEasy)
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Pressed, timestamp_ms: 100 }),
            None
        );
        m.set_answer_revealed(true);
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Pressed, timestamp_ms: 200 }),
            Some(StudyAction::GradeEasy)
        );
        // Repeat ignored on grade
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Repeat, timestamp_ms: 210 }),
            None
        );
        // Debounce ignored within 50ms
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Pressed, timestamp_ms: 220 }),
            None
        );
        // SELECT (0x13a) & VolumeUp (115) & L1 (0x136) verified
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x13a, state: KeyState::Pressed, timestamp_ms: 300 }),
            Some(StudyAction::ToggleQuickControls)
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 115, state: KeyState::Pressed, timestamp_ms: 310 }),
            Some(StudyAction::VolumeUp)
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x136, state: KeyState::Pressed, timestamp_ms: 320 }),
            Some(StudyAction::GradeAgain)
        );
    }
}
