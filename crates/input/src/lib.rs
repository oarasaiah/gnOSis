//! Configurable input abstraction layer with debounce, double-grade protection,
//! runtime keymap overrides, preset migration, collision reporting, analog joystick support,
//! and Linux `evdev` multiplexing (R08, §05).

pub mod evdev;

use std::collections::{HashMap, HashSet};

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
pub enum ControlPreset {
    /// Current R36 Ultra X default (2026-12-24 Q2):
    /// Right A (0x131) = Confirm, Bottom B (0x130) = Back, Top X (0x133) = Undo, Left Y (0x134) = Actions.
    CurrentR36RightConfirm,
    /// Reserved future Xbox-style preset (not applied by default):
    /// Bottom A (0x130) = Confirm, Right B (0x131) = Back, Left X (0x134) = Undo, Top Y (0x133) = Actions.
    ReservedXboxBottomConfirm,
    /// Minimal 4-direction + Confirm + Back pad (no shoulders/sticks required).
    MinimalPad,
    /// Standard Linux USB keyboard profile.
    Keyboard,
}

impl ControlPreset {
    pub fn id(self) -> &'static str {
        match self {
            ControlPreset::CurrentR36RightConfirm => "r36_right_a_confirm",
            ControlPreset::ReservedXboxBottomConfirm => "xbox_bottom_a_confirm",
            ControlPreset::MinimalPad => "minimal_pad",
            ControlPreset::Keyboard => "keyboard",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s.trim() {
            "xbox_bottom_a_confirm" => ControlPreset::ReservedXboxBottomConfirm,
            "minimal_pad" => ControlPreset::MinimalPad,
            "keyboard" => ControlPreset::Keyboard,
            _ => ControlPreset::CurrentR36RightConfirm,
        }
    }
}

/// Live UI glyph labels generated from the active control preset/bindings so every footer,
/// dialog, and Help screen matches the actual physical action (P0 01, §05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlLabels {
    pub confirm: &'static str,
    pub back: &'static str,
    pub undo: &'static str,
    pub actions: &'static str,
    pub quick_controls: &'static str,
    pub switcher: &'static str,
    pub help: &'static str,
    pub grade_again: &'static str,
    pub grade_hard: &'static str,
    pub grade_good: &'static str,
    pub grade_easy: &'static str,
}

impl ControlLabels {
    pub fn for_preset(preset: ControlPreset) -> Self {
        match preset {
            ControlPreset::CurrentR36RightConfirm => Self {
                confirm: "A",
                back: "B",
                undo: "X",
                actions: "Y",
                quick_controls: "SELECT",
                switcher: "START",
                help: "FN",
                grade_again: "L1",
                grade_hard: "L2",
                grade_good: "R2",
                grade_easy: "R1",
            },
            ControlPreset::ReservedXboxBottomConfirm => Self {
                confirm: "A",
                back: "B",
                undo: "X",
                actions: "Y",
                quick_controls: "SELECT",
                switcher: "START",
                help: "FN",
                grade_again: "L1",
                grade_hard: "L2",
                grade_good: "R2",
                grade_easy: "R1",
            },
            ControlPreset::MinimalPad => Self {
                confirm: "OK",
                back: "Back",
                undo: "Menu",
                actions: "Menu",
                quick_controls: "Menu",
                switcher: "Menu",
                help: "Menu",
                grade_again: "Again",
                grade_hard: "Hard",
                grade_good: "Good",
                grade_easy: "Easy",
            },
            ControlPreset::Keyboard => Self {
                confirm: "Enter",
                back: "Esc",
                undo: "U",
                actions: "Y",
                quick_controls: "Q",
                switcher: "Tab",
                help: "F1",
                grade_again: "1",
                grade_hard: "2",
                grade_good: "3",
                grade_easy: "4",
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAction {
    pub label: String,
    pub key_hint: String,
    pub action: StudyAction,
    pub enabled: bool,
    pub repeat: bool,
    pub destructive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionCollision {
    pub action: StudyAction,
    pub codes: Vec<u16>,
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
    preset: ControlPreset,
    bindings: HashMap<u16, StudyAction>,
    debounce_ms: u64,
    last_press_ms: HashMap<u16, u64>,
    held_codes: HashSet<u16>,
    stale_grade_codes: HashSet<u16>,
    grade_guard_active: bool,
}

impl InputMapper {
    /// Verified R36 Ultra X default mapping (2026-12-24 Q2/Q3):
    /// - Rear L1/L2/R2/R1 left-to-right -> Again / Hard / Good / Easy (guarded on unrevealed Anki cards)
    /// - Front face buttons: Right A (0x131) = Confirm, Bottom B (0x130) = Back,
    ///   Top X (0x133) = Undo, Left Y (0x134) = Actions
    /// - SELECT (0x13a) = Quick Controls, START (0x13b) = Quick Switcher, FN (0x13c) = Help
    /// - R3 (0x13e) = ResetZoom (L3 intentionally unbound by default)
    /// - Volume rocker (adc-keys event4): 115=VolUp, 114=VolDown, 113=Mute; 116=PowerButton
    pub fn candidate_r36_ultra_x(debounce_ms: u64) -> Self {
        Self::for_preset(ControlPreset::CurrentR36RightConfirm, debounce_ms)
    }

    pub fn for_preset(preset: ControlPreset, debounce_ms: u64) -> Self {
        let mut bindings = HashMap::new();
        // Rear 4 buttons (left-to-right: L1, L2, R2, R1)
        bindings.insert(0x136, StudyAction::GradeAgain); // BTN_TL (L1)
        bindings.insert(0x138, StudyAction::GradeHard);  // BTN_TL2 (L2)
        bindings.insert(0x139, StudyAction::GradeGood);  // BTN_TR2 (R2)
        bindings.insert(0x137, StudyAction::GradeEasy);  // BTN_TR (R1)
        match preset {
            ControlPreset::CurrentR36RightConfirm => {
                bindings.insert(0x131, StudyAction::Confirm);       // Right A
                bindings.insert(0x130, StudyAction::Back);          // Bottom B
                bindings.insert(0x133, StudyAction::Undo);          // Top X
                bindings.insert(0x134, StudyAction::ToggleActions); // Left Y
            }
            ControlPreset::ReservedXboxBottomConfirm => {
                bindings.insert(0x130, StudyAction::Confirm);       // Bottom A
                bindings.insert(0x131, StudyAction::Back);          // Right B
                bindings.insert(0x134, StudyAction::Undo);          // Left X
                bindings.insert(0x133, StudyAction::ToggleActions); // Top Y
            }
            ControlPreset::MinimalPad => {
                bindings.clear();
                bindings.insert(0x131, StudyAction::Confirm);
                bindings.insert(0x130, StudyAction::Back);
            }
            ControlPreset::Keyboard => {
                bindings.clear();
            }
        }
        // D-pad
        bindings.insert(0x220, StudyAction::NavUp);
        bindings.insert(0x221, StudyAction::NavDown);
        bindings.insert(0x222, StudyAction::NavLeft);
        bindings.insert(0x223, StudyAction::NavRight);
        if preset != ControlPreset::MinimalPad && preset != ControlPreset::Keyboard {
            bindings.insert(0x13a, StudyAction::ToggleQuickControls); // BTN_SELECT
            bindings.insert(0x13b, StudyAction::ToggleSwitcher);      // BTN_START
            bindings.insert(0x13c, StudyAction::Help);                // BTN_MODE / FN
            bindings.insert(0x13e, StudyAction::ResetZoom);           // BTN_THUMBR (R3 only)
        }
        // Hardware volume rocker & power key
        bindings.insert(115, StudyAction::VolumeUp);    // KEY_VOLUMEUP (0x73)
        bindings.insert(114, StudyAction::VolumeDown);  // KEY_VOLUMEDOWN (0x72)
        bindings.insert(113, StudyAction::VolumeMute);  // KEY_MUTE (0x71)
        bindings.insert(116, StudyAction::PowerButton); // KEY_POWER (0x74)
        Self {
            preset,
            bindings,
            debounce_ms,
            last_press_ms: HashMap::new(),
            held_codes: HashSet::new(),
            stale_grade_codes: HashSet::new(),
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
        m.rebind(59, StudyAction::Help);          // KEY_F1 = Help
        m.rebind(60, StudyAction::ToggleQuickControls); // KEY_F2 = QuickControls
        m
    }

    pub fn preset(&self) -> ControlPreset {
        self.preset
    }

    pub fn labels(&self) -> ControlLabels {
        ControlLabels::for_preset(self.preset)
    }

    /// Safely migrates an unmodified legacy factory keymap (`0x130=Confirm` / `0x131=Back` without
    /// `format_version=2`) to the current right-A / bottom-B default. Leaves custom user maps intact
    /// and never double-swaps an already-migrated `format_version=2` file (§05).
    pub fn migrate_keymap_if_legacy_factory(raw: &str) -> (String, bool) {
        if raw.contains("format_version=2") || raw.contains("custom_user_map=true") {
            return (raw.to_string(), false);
        }
        let has_legacy_confirm = raw.lines().any(|l| l.trim() == "0x130=Confirm");
        let has_legacy_back = raw.lines().any(|l| l.trim() == "0x131=Back");
        let has_legacy_comment = raw.contains("B(bottom,Yellow)=Confirm");
        if has_legacy_confirm && has_legacy_back && has_legacy_comment {
            let mut out = String::from("# format_version=2\n# preset=r36_right_a_confirm\n");
            for line in raw.lines() {
                let t = line.trim();
                if t == "0x130=Confirm" {
                    out.push_str("0x131=Confirm\n");
                } else if t == "0x131=Back" {
                    out.push_str("0x130=Back\n");
                } else if t == "0x13d=ResetZoom" {
                    // Drop duplicate L3 ResetZoom (P1 09)
                    continue;
                } else if t.starts_with("# Front face buttons:") {
                    out.push_str("# Front face buttons: A(right)=Confirm, B(bottom)=Back, X(top)=Undo, Y(left)=Actions\n");
                } else {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            return (out, true);
        }
        (raw.to_string(), false)
    }

    /// Parses simple `key_code=ActionName` override lines (comments `#` ignored).
    /// Note: `EmergencyExit` is intentionally rejected from tester keymaps (§05).
    pub fn load_config_overrides(&mut self, raw: &str) -> usize {
        self.apply_keymap_overrides(raw)
    }

    pub fn apply_keymap_overrides(&mut self, raw: &str) -> usize {
        let (effective, _) = Self::migrate_keymap_if_legacy_factory(raw);
        let mut count = 0;
        for line in effective.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                if let Some(rest) = trimmed.strip_prefix("# preset=") {
                    self.preset = ControlPreset::from_id(rest);
                }
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let code = if let Some(hex_s) = k.trim().strip_prefix("0x") {
                u16::from_str_radix(hex_s, 16).ok()
            } else {
                k.trim().parse::<u16>().ok()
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
                // EmergencyExit intentionally excluded from tester bindings (§05)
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

    pub fn unbind(&mut self, code: u16) {
        self.bindings.remove(&code);
        self.held_codes.remove(&code);
        self.stale_grade_codes.remove(&code);
    }

    pub fn clear_held_state(&mut self) {
        self.held_codes.clear();
        self.stale_grade_codes.clear();
    }

    /// Marks any currently held grade key as stale so it MUST be released and freshly pressed
    /// before it can trigger a rating action (prevents held-key grading across reveal/overlay/wake).
    pub fn require_fresh_grade_press(&mut self) {
        for &code in &self.held_codes {
            if self.is_grade_code(code) {
                self.stale_grade_codes.insert(code);
            }
        }
    }

    fn is_grade_code(&self, code: u16) -> bool {
        matches!(
            self.bindings.get(&code),
            Some(
                StudyAction::GradeAgain
                    | StudyAction::GradeHard
                    | StudyAction::GradeGood
                    | StudyAction::GradeEasy
            )
        )
    }

    pub fn any_grade_key_held(&self) -> bool {
        self.held_codes.iter().any(|c| {
            matches!(
                self.bindings.get(c),
                Some(
                    StudyAction::GradeAgain
                        | StudyAction::GradeHard
                        | StudyAction::GradeGood
                        | StudyAction::GradeEasy
                )
            )
        })
    }

    /// Validates that the binding map retains all required reachable controls (§05).
    pub fn validate_required_actions(&self) -> Result<(), String> {
        let required = [
            (StudyAction::Confirm, "Confirm"),
            (StudyAction::Back, "Back"),
            (StudyAction::NavUp, "NavUp"),
            (StudyAction::NavDown, "NavDown"),
            (StudyAction::NavLeft, "NavLeft"),
            (StudyAction::NavRight, "NavRight"),
        ];
        for (act, name) in required {
            if !self.bindings.values().any(|a| *a == act) {
                return Err(format!("Keymap missing required action: {name}"));
            }
        }
        Ok(())
    }

    /// Reports any duplicate physical codes bound to the same action (P1 09 collision check).
    pub fn collision_report(&self) -> Vec<ActionCollision> {
        let mut by_act: HashMap<StudyAction, Vec<u16>> = HashMap::new();
        for (&code, &act) in &self.bindings {
            by_act.entry(act).or_default().push(code);
        }
        let mut out = Vec::new();
        for (action, mut codes) in by_act {
            if codes.len() > 1 {
                codes.sort_unstable();
                out.push(ActionCollision { action, codes });
            }
        }
        out
    }

    pub fn set_answer_revealed(&mut self, revealed: bool) {
        self.set_grade_guard(!revealed);
    }

    pub fn set_grade_guard(&mut self, active: bool) {
        if self.grade_guard_active && !active {
            self.require_fresh_grade_press();
        }
        self.grade_guard_active = active;
    }

    pub fn handle_event(&mut self, ev: RawInputEvent) -> Option<StudyAction> {
        let action = *self.bindings.get(&ev.code)?;
        let is_grade = matches!(
            action,
            StudyAction::GradeAgain
                | StudyAction::GradeHard
                | StudyAction::GradeGood
                | StudyAction::GradeEasy
        );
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
            self.held_codes.remove(&ev.code);
            self.stale_grade_codes.remove(&ev.code);
            return None;
        }
        let was_held = !self.held_codes.insert(ev.code);
        if ev.state == KeyState::Repeat && !allow_repeat {
            return None;
        }
        if is_grade && (was_held || self.stale_grade_codes.contains(&ev.code)) {
            self.stale_grade_codes.insert(ev.code);
            return None;
        }

        if let Some(&prev) = self.last_press_ms.get(&ev.code) {
            if ev.timestamp_ms.saturating_sub(prev) < self.debounce_ms {
                return None;
            }
        }
        self.last_press_ms.insert(ev.code, ev.timestamp_ms);

        // Guard against accidental grading before answer reveal / presentation
        if self.grade_guard_active && is_grade {
            self.stale_grade_codes.insert(ev.code);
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
        assert!(m.any_grade_key_held());
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Released, timestamp_ms: 120 }),
            None
        );
        assert!(!m.any_grade_key_held());

        // Reveal unlocks grading
        m.set_answer_revealed(true);
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Pressed, timestamp_ms: 200 }),
            Some(StudyAction::GradeEasy)
        );
        // Repeat ignored for grade
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Repeat, timestamp_ms: 210 }),
            None
        );
        // Debounce ignored within 50ms
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x137, state: KeyState::Pressed, timestamp_ms: 220 }),
            None
        );
        // Right A (0x131) = Confirm, Bottom B (0x130) = Back, SELECT (0x13a) = QuickControls, FN (0x13c) = Help
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x131, state: KeyState::Pressed, timestamp_ms: 300 }),
            Some(StudyAction::Confirm)
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x130, state: KeyState::Pressed, timestamp_ms: 305 }),
            Some(StudyAction::Back)
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x13a, state: KeyState::Pressed, timestamp_ms: 310 }),
            Some(StudyAction::ToggleQuickControls)
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x13c, state: KeyState::Pressed, timestamp_ms: 315 }),
            Some(StudyAction::Help)
        );
        // Zero duplicate bindings in default R36 map (P1 09)
        assert!(m.collision_report().is_empty(), "default R36 map must have zero duplicate bindings");
        assert!(m.validate_required_actions().is_ok());
    }

    #[test]
    fn ux1_legacy_factory_migration_preserves_custom_and_supports_reserved_xbox_preset() {
        let legacy = "# Front face buttons: B(bottom,Yellow)=Confirm, A(right,Red)=Back\n0x130=Confirm\n0x131=Back\n0x13d=ResetZoom\n0x13e=ResetZoom\n";
        let (migrated, did_migrate) = InputMapper::migrate_keymap_if_legacy_factory(legacy);
        assert!(did_migrate);
        assert!(migrated.contains("0x131=Confirm"));
        assert!(migrated.contains("0x130=Back"));
        assert!(!migrated.contains("0x13d=ResetZoom"));
        // Idempotent: second pass does NOT swap back!
        let (second, did_second) = InputMapper::migrate_keymap_if_legacy_factory(&migrated);
        assert!(!did_second);
        assert_eq!(second, migrated);

        // Custom user map is preserved untouched
        let custom = "# custom_user_map=true\n0x130=Confirm\n0x131=Back\n";
        let (kept, did_custom) = InputMapper::migrate_keymap_if_legacy_factory(custom);
        assert!(!did_custom);
        assert_eq!(kept, custom);

        // Reserved Xbox preset maps Bottom (0x130) = Confirm, Right (0x131) = Back
        let mut xbox = InputMapper::for_preset(ControlPreset::ReservedXboxBottomConfirm, 50);
        assert_eq!(
            xbox.handle_event(RawInputEvent { code: 0x130, state: KeyState::Pressed, timestamp_ms: 100 }),
            Some(StudyAction::Confirm)
        );
        assert_eq!(
            xbox.handle_event(RawInputEvent { code: 0x131, state: KeyState::Pressed, timestamp_ms: 110 }),
            Some(StudyAction::Back)
        );
    }

    #[test]
    fn held_grade_key_across_unlock_requires_release_and_fresh_press() {
        let mut m = InputMapper::candidate_r36_ultra_x(50);
        // Press R2 (0x139 = GradeGood) while grade guard is active -> blocked and marked stale
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x139, state: KeyState::Pressed, timestamp_ms: 100 }),
            None
        );
        // Unlock grading while R2 is STILL held down
        m.set_grade_guard(false);
        // Repeat or spurious Pressed before release MUST still be blocked
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x139, state: KeyState::Repeat, timestamp_ms: 200 }),
            None
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x139, state: KeyState::Pressed, timestamp_ms: 260 }),
            None
        );
        // Release R2, then freshly press -> allowed
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x139, state: KeyState::Released, timestamp_ms: 300 }),
            None
        );
        assert_eq!(
            m.handle_event(RawInputEvent { code: 0x139, state: KeyState::Pressed, timestamp_ms: 360 }),
            Some(StudyAction::GradeGood)
        );
    }
}
