#![allow(dead_code)]
//! Linked card-to-source index outside Anki & bounded jump return stack (§07, UX2).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProvider {
    Slides,
    Media,
    Notebooks,
    Reader,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLink {
    pub provider: SourceProvider,
    pub item_id: String,
    /// Page number (1-indexed) for Slides/Reader, or millisecond timestamp for Media, or item ID for Notebooks.
    pub anchor: String,
    pub content_fingerprint: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceLinkIndex {
    pub schema_version: u32,
    /// Keyed by `"{collection_id}:{note_id}:{card_ord}"`.
    pub links: HashMap<String, SourceLink>,
}

impl SourceLinkIndex {
    pub fn key(collection_id: &str, note_id: i64, card_ord: u32) -> String {
        format!("{collection_id}:{note_id}:{card_ord}")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self {
                schema_version: 1,
                links: HashMap::new(),
            };
        };
        serde_json::from_str(&raw).unwrap_or_else(|_| Self {
            schema_version: 1,
            links: HashMap::new(),
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| format!("serialize source links: {e}"))?;
        ultrax_storage::write_atomic_durable(path, json.as_bytes())
            .map_err(|e| format!("save source links: {e}"))
    }

    pub fn set_link(&mut self, collection_id: &str, note_id: i64, card_ord: u32, link: SourceLink) {
        self.schema_version = 1;
        self.links.insert(Self::key(collection_id, note_id, card_ord), link);
    }

    pub fn get_link(&self, collection_id: &str, note_id: i64, card_ord: u32) -> Option<&SourceLink> {
        self.links.get(&Self::key(collection_id, note_id, card_ord))
    }

    pub fn unlink(&mut self, collection_id: &str, note_id: i64, card_ord: u32) -> bool {
        self.links.remove(&Self::key(collection_id, note_id, card_ord)).is_some()
    }
}

/// Bounded return stack frame for jumping from an Anki card to its linked source and popping back with B (§07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpReturnFrame {
    pub col_gen: u64,
    pub card_id: i64,
    pub was_revealed: bool,
    pub scroll_y: i32,
}

#[derive(Debug, Default)]
pub struct JumpReturnStack {
    frames: Vec<JumpReturnFrame>,
}

impl JumpReturnStack {
    pub const MAX_DEPTH: usize = 16;

    pub fn push(&mut self, frame: JumpReturnFrame) {
        if self.frames.len() >= Self::MAX_DEPTH {
            self.frames.remove(0);
        }
        self.frames.push(frame);
    }

    pub fn pop(&mut self) -> Option<JumpReturnFrame> {
        self.frames.pop()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ux2_source_link_roundtrip_and_bounded_return_stack() {
        let dir = ultrax_storage::SafeDisposableDir::create_unique("source_links").unwrap();
        let idx_path = dir.path().join("source_links.json");
        let mut idx = SourceLinkIndex::load(&idx_path);
        idx.set_link(
            "col1",
            1001,
            0,
            SourceLink {
                provider: SourceProvider::Slides,
                item_id: "physio/L04.pdf".into(),
                anchor: "18".into(),
                content_fingerprint: "4096:1770000000".into(),
                label: "Physiology · p.18".into(),
            },
        );
        idx.save(&idx_path).unwrap();

        let loaded = SourceLinkIndex::load(&idx_path);
        let link = loaded.get_link("col1", 1001, 0).unwrap();
        assert_eq!(link.anchor, "18");

        let mut stack = JumpReturnStack::default();
        stack.push(JumpReturnFrame {
            col_gen: 2,
            card_id: 99,
            was_revealed: true,
            scroll_y: 120,
        });
        let popped = stack.pop().unwrap();
        assert_eq!(popped.card_id, 99);
        assert!(popped.was_revealed);
        assert!(stack.is_empty());
        dir.cleanup().unwrap();
    }
}
