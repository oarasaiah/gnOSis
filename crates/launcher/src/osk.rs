//! Shared On-Screen Gamepad Keyboard (OSK) for Wi-Fi passphrases, Files rename/new folder,
//! and future search/typed-answer entry. Zeroes secret buffers on close.

use std::path::PathBuf;

const MAX_LEN: usize = 96;

const LOWER_ROWS: [&[&str]; 4] = [
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
    &["a", "s", "d", "f", "g", "h", "j", "k", "l", "-"],
    &["z", "x", "c", "v", "b", "n", "m", ".", "_", "/"],
];

const UPPER_ROWS: [&[&str]; 4] = [
    &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
    &["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
    &["A", "S", "D", "F", "G", "H", "J", "K", "L", "+"],
    &["Z", "X", "C", "V", "B", "N", "M", ",", ":", "?"],
];

const SYMBOL_ROWS: [&[&str]; 4] = [
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["!", "@", "#", "$", "%", "^", "&", "*", "(", ")"],
    &["-", "_", "=", "+", "[", "]", "{", "}", "\\", "|"],
    &[";", ":", "'", "\"", ",", ".", "<", ">", "/", "?"],
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskPurpose {
    WifiPassphrase { ssid: String },
    RenameFile { path: PathBuf },
    NewFolder { parent: PathBuf },
    AnkiSyncUser,
    AnkiSyncPass { username: String },
    AnkiSyncEndpoint,
    DeckSteps { is_relearn: bool },
    #[allow(dead_code)]
    TypeAnswer,
    YouTubeSearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OskResult {
    Submitted { purpose: OskPurpose, value: String },
}

#[derive(Debug, Clone)]
pub struct OskState {
    pub title: String,
    pub purpose: OskPurpose,
    pub buffer: String,
    pub secret: bool,
    pub masked: bool,
    pub shift: bool,
    pub symbols: bool,
    pub row: usize,
    pub col: usize,
}

impl OskState {
    pub fn new(title: impl Into<String>, purpose: OskPurpose, initial: &str, secret: bool) -> Self {
        Self {
            title: title.into(),
            purpose,
            buffer: initial.chars().take(MAX_LEN).collect(),
            secret,
            masked: secret,
            shift: false,
            symbols: false,
            row: 1,
            col: 0,
        }
    }

    pub fn char_rows(&self) -> [&'static [&'static str]; 4] {
        if self.symbols {
            SYMBOL_ROWS
        } else if self.shift {
            UPPER_ROWS
        } else {
            LOWER_ROWS
        }
    }

    pub fn action_row_labels(&self) -> [&'static str; 6] {
        [
            if self.shift { "SHIFT*" } else { "Shift" },
            if self.symbols { "ABC" } else { "123" },
            "Space",
            "Del",
            if self.secret {
                if self.masked { "Show" } else { "Hide" }
            } else {
                "Clear"
            },
            "Done",
        ]
    }

    pub fn row_len(&self, r: usize) -> usize {
        if r < 4 { 10 } else { 6 }
    }

    pub fn nav_up(&mut self) {
        self.row = self.row.saturating_sub(1);
        self.col = self.col.min(self.row_len(self.row) - 1);
    }

    pub fn nav_down(&mut self) {
        self.row = (self.row + 1).min(4);
        self.col = self.col.min(self.row_len(self.row) - 1);
    }

    pub fn nav_left(&mut self) {
        if self.col == 0 {
            self.col = self.row_len(self.row) - 1;
        } else {
            self.col -= 1;
        }
    }

    pub fn nav_right(&mut self) {
        let len = self.row_len(self.row);
        self.col = (self.col + 1) % len;
    }

    pub fn backspace(&mut self) {
        self.buffer.pop();
    }

    pub fn push_space(&mut self) {
        if self.buffer.chars().count() < MAX_LEN {
            self.buffer.push(' ');
        }
    }

    pub fn toggle_shift(&mut self) {
        self.shift = !self.shift;
    }

    pub fn display_text(&self) -> String {
        if self.secret && self.masked {
            "*".repeat(self.buffer.chars().count())
        } else {
            self.buffer.clone()
        }
    }

    pub fn press_confirm(&mut self) -> Option<OskResult> {
        if self.row < 4 {
            let rows = self.char_rows();
            if let Some(&ch) = rows[self.row].get(self.col) {
                if self.buffer.chars().count() < MAX_LEN {
                    self.buffer.push_str(ch);
                }
            }
            return None;
        }
        match self.col {
            0 => self.shift = !self.shift,
            1 => self.symbols = !self.symbols,
            2 => self.push_space(),
            3 => self.backspace(),
            4 => {
                if self.secret {
                    self.masked = !self.masked;
                } else {
                    self.buffer.clear();
                }
            }
            _ => {
                let value = self.buffer.clone();
                let purpose = self.purpose.clone();
                if self.secret {
                    self.clear_secret();
                }
                return Some(OskResult::Submitted { purpose, value });
            }
        }
        None
    }

    pub fn clear_secret(&mut self) {
        // Overwrite UTF-8 backing bytes before clearing
        unsafe {
            for b in self.buffer.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.buffer.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osk_types_shifts_masks_and_clears_secret() {
        let mut osk = OskState::new(
            "Wi-Fi Password",
            OskPurpose::WifiPassphrase { ssid: "Campus".into() },
            "",
            true,
        );
        assert!(osk.masked);
        // Row 1 col 0 = 'q'
        assert!(osk.press_confirm().is_none());
        osk.toggle_shift();
        // Row 1 col 0 with shift = 'Q'
        assert!(osk.press_confirm().is_none());
        assert_eq!(osk.display_text(), "**");
        // Navigate to row 4 col 4 (Show/Hide)
        osk.row = 4;
        osk.col = 4;
        assert!(osk.press_confirm().is_none());
        assert_eq!(osk.display_text(), "qQ");
        // Submit at row 4 col 5 (Done)
        osk.col = 5;
        let res = osk.press_confirm().unwrap();
        assert_eq!(
            res,
            OskResult::Submitted {
                purpose: OskPurpose::WifiPassphrase { ssid: "Campus".into() },
                value: "qQ".into(),
            }
        );
        assert!(osk.buffer.is_empty());
    }
}
