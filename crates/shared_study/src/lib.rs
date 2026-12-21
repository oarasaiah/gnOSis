//! Shared bounded-memory cache and study-module interfaces (R06, R14, R25).

use std::cell::Cell;
use std::collections::VecDeque;

/// Strict byte-budget FIFO/LRU cache preventing unbounded RAM growth across study modules.
pub struct BoundedByteCache<V> {
    max_bytes: usize,
    used_bytes: usize,
    entries: VecDeque<(String, usize, V)>,
    hits: Cell<u64>,
}

impl<V> BoundedByteCache<V> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            entries: VecDeque::new(),
            hits: Cell::new(0),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        let res = self.entries
            .iter()
            .rev()
            .find(|(k, _, _)| k == key)
            .map(|(_, _, v)| v);
        if res.is_some() {
            self.hits.set(self.hits.get().saturating_add(1));
        }
        res
    }

    pub fn hits(&self) -> u64 {
        self.hits.get()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    pub fn insert(&mut self, key: String, size_bytes: usize, val: V) -> bool {
        if size_bytes > self.max_bytes {
            return false; // Refuse single item larger than budget
        }
        if let Some(pos) = self.entries.iter().position(|(k, _, _)| k == &key) {
            if let Some((_, old_sz, _)) = self.entries.remove(pos) {
                self.used_bytes = self.used_bytes.saturating_sub(old_sz);
            }
        }
        while self.used_bytes + size_bytes > self.max_bytes {
            if let Some((_, sz, _)) = self.entries.pop_front() {
                self.used_bytes = self.used_bytes.saturating_sub(sz);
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
    fn enforces_strict_byte_budget_and_lookup() {
        let mut c = BoundedByteCache::new(100);
        assert!(c.is_empty());
        assert!(c.insert("a".into(), 60, 1u8));
        assert_eq!(c.get("a"), Some(&1u8));
        assert!(c.insert("a".into(), 50, 9u8)); // overwrite deduplicates
        assert_eq!(c.len(), 1);
        assert_eq!(c.used_bytes(), 50);
        assert_eq!(c.get("a"), Some(&9u8));
        assert!(c.insert("b".into(), 60, 2u8)); // evicts "a"
        assert!(c.used_bytes() <= 100);
        assert_eq!(c.get("a"), None);
        assert_eq!(c.get("b"), Some(&2u8));
        assert!(!c.insert("oversized".into(), 101, 3u8));
        c.clear();
        assert!(c.is_empty());
        assert_eq!(c.used_bytes(), 0);
    }
}
