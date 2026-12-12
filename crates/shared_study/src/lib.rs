//! Shared bounded-memory cache and study-module interfaces (R06, R14, R25).

use std::collections::VecDeque;

/// Strict byte-budget FIFO/LRU cache preventing unbounded RAM growth on media-heavy decks.
pub struct BoundedByteCache<V> {
    max_bytes: usize,
    used_bytes: usize,
    entries: VecDeque<(String, usize, V)>,
}

impl<V> BoundedByteCache<V> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn insert(&mut self, key: String, size_bytes: usize, val: V) -> bool {
        if size_bytes > self.max_bytes {
            return false; // Refuse single item larger than budget
        }
        while self.used_bytes + size_bytes > self.max_bytes {
            if let Some((_, sz, _)) = self.entries.pop_front() {
                self.used_bytes -= sz;
            } else {
                break;
            }
        }
        self.entries.push_back((key, size_bytes, val));
        self.used_bytes += size_bytes;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_strict_byte_budget() {
        let mut c = BoundedByteCache::new(100);
        assert!(c.insert("a".into(), 60, 1u8));
        assert!(c.insert("b".into(), 60, 2u8));
        assert!(c.used_bytes() <= 100);
        assert!(!c.insert("oversized".into(), 101, 3u8));
    }
}
