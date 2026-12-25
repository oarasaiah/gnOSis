//! Shared bounded-memory LRU cache and memory-budget coordinator across study modules (R06, R14, R25, §06).

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Shared byte-budget coordinator across Anki media, Slides pages, and readers (§06).
#[derive(Debug, Clone)]
pub struct SharedMemoryBudget {
    limit_bytes: usize,
    used_bytes: Arc<AtomicUsize>,
}

impl SharedMemoryBudget {
    pub fn new(limit_bytes: usize) -> Self {
        Self {
            limit_bytes,
            used_bytes: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn limit_bytes(&self) -> usize {
        self.limit_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes.load(Ordering::Relaxed)
    }

    pub fn try_reserve(&self, bytes: usize) -> bool {
        let mut cur = self.used_bytes.load(Ordering::Relaxed);
        loop {
            if cur.saturating_add(bytes) > self.limit_bytes {
                return false;
            }
            match self.used_bytes.compare_exchange_weak(
                cur,
                cur + bytes,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(next) => cur = next,
            }
        }
    }

    pub fn release(&self, bytes: usize) {
        let _ = self.used_bytes.try_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
            Some(cur.saturating_sub(bytes))
        });
    }
}

/// Strict byte-budget LRU cache preventing unbounded RAM growth across study modules (P1 08).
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
        let res = self
            .entries
            .iter()
            .rev()
            .find(|(k, _, _)| k == key)
            .map(|(_, _, v)| v);
        if res.is_some() {
            self.hits.set(self.hits.get().saturating_add(1));
        }
        res
    }

    /// True LRU lookup: promotes the accessed entry to the MRU tail (§06, P1 08).
    pub fn get_promote(&mut self, key: &str) -> Option<&V> {
        let pos = self.entries.iter().rposition(|(k, _, _)| k == key)?;
        self.hits.set(self.hits.get().saturating_add(1));
        if pos + 1 != self.entries.len() {
            if let Some(item) = self.entries.remove(pos) {
                self.entries.push_back(item);
            }
        }
        self.entries.back().map(|(_, _, v)| v)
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
    fn enforces_strict_byte_budget_and_lru_promotion() {
        let mut c = BoundedByteCache::new(100);
        assert!(c.is_empty());
        assert!(c.insert("a".into(), 50, 1u8));
        assert!(c.insert("b".into(), 50, 2u8));
        // Promote "a" to MRU so "b" is evicted next
        assert_eq!(c.get_promote("a"), Some(&1u8));
        assert!(c.insert("c".into(), 50, 3u8));
        assert_eq!(c.get("a"), Some(&1u8));
        assert_eq!(c.get("b"), None);
        assert_eq!(c.get("c"), Some(&3u8));
        assert!(!c.insert("oversized".into(), 101, 4u8));
        c.clear();
        assert!(c.is_empty());
        assert_eq!(c.used_bytes(), 0);
    }

    #[test]
    fn shared_memory_budget_tracks_reservations() {
        let b = SharedMemoryBudget::new(1024);
        assert!(b.try_reserve(600));
        assert!(!b.try_reserve(500));
        assert_eq!(b.used_bytes(), 600);
        b.release(200);
        assert!(b.try_reserve(500));
        assert_eq!(b.used_bytes(), 900);
    }
}
