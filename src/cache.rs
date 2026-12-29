//! GPU texture cache for rendered tiles, evicted least-recently-used first
//! once it exceeds a memory budget.

use std::collections::HashMap;

use crate::tiles::TileKey;

/// Rough cap on texture memory (RGBA bytes). About 190 full 512x512 tiles.
pub const DEFAULT_BUDGET: usize = 192 * 1024 * 1024;

struct Entry<T> {
    value: T,
    bytes: usize,
    last_used: u64,
}

/// Generic over the stored value so it can be tested without a GPU.
pub struct TileCache<T> {
    map: HashMap<TileKey, Entry<T>>,
    bytes: usize,
    budget: usize,
}

impl<T> TileCache<T> {
    pub fn new(budget: usize) -> Self {
        TileCache {
            map: HashMap::new(),
            bytes: 0,
            budget,
        }
    }

    pub fn insert(&mut self, key: TileKey, value: T, bytes: usize, frame: u64) {
        if let Some(old) = self.map.insert(
            key,
            Entry {
                value,
                bytes,
                last_used: frame,
            },
        ) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
    }

    /// The memory budget, in bytes.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Another one counts from the next [`TileCache::evict`] on.
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
    }

    pub fn contains(&self, key: &TileKey) -> bool {
        self.map.contains_key(key)
    }

    /// Returns the value and marks it as used in `frame`.
    pub fn get(&mut self, key: &TileKey, frame: u64) -> Option<&T> {
        let e = self.map.get_mut(key)?;
        e.last_used = frame;
        Some(&e.value)
    }

    /// The key of the tile whose value is so.
    #[cfg(test)]
    pub fn find(&self, is: impl Fn(&T) -> bool) -> Option<TileKey> {
        self.map.iter().find(|(_, e)| is(&e.value)).map(|(k, _)| *k)
    }

    /// Keys of all cached tiles of `page` in document `doc`.
    pub fn keys_for_page(&self, doc: u64, page: u32) -> Vec<TileKey> {
        let mut v: Vec<TileKey> = self
            .map
            .keys()
            .filter(|k| k.doc == doc && k.page == page)
            .copied()
            .collect();
        v.sort();
        v
    }

    /// Drops the tiles of `docs`, which are not shown any more.
    pub fn forget_docs(&mut self, docs: &[u64]) {
        let mut freed = 0;
        self.map.retain(|k, e| {
            let keep = !docs.contains(&k.doc);
            if !keep {
                freed += e.bytes;
            }
            keep
        });
        self.bytes -= freed;
    }

    /// Evicts least recently used tiles until the cache fits its budget.
    /// Tiles used last in one of `frames`, the last one of each window, are
    /// on screen and never evicted, so the cache may stay over budget while
    /// a huge viewport needs more tiles than fit.
    pub fn evict(&mut self, frames: &[u64]) {
        if self.bytes <= self.budget {
            return;
        }
        let mut old: Vec<(u64, TileKey, usize)> = self
            .map
            .iter()
            .filter(|(_, e)| !frames.contains(&e.last_used))
            .map(|(k, e)| (e.last_used, *k, e.bytes))
            .collect();
        old.sort_by_key(|&(used, k, _)| (used, k));
        for (_, k, bytes) in old {
            if self.bytes <= self.budget {
                break;
            }
            self.map.remove(&k);
            self.bytes -= bytes;
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(doc: u64, page: u32, tx: u32) -> TileKey {
        TileKey {
            doc,
            page,
            scale: 1000,
            tx,
            ty: 0,
            dark: None,
        }
    }

    #[test]
    fn evicts_least_recently_used_first() {
        let mut c = TileCache::new(300);
        c.insert(k(1, 0, 0), "a", 100, 1);
        c.insert(k(1, 0, 1), "b", 100, 2);
        c.insert(k(1, 0, 2), "c", 100, 3);
        assert_eq!(c.get(&k(1, 0, 0), 4), Some(&"a")); // "a" is now the newest
        c.insert(k(1, 0, 3), "d", 100, 5);
        c.evict(&[5]);
        assert_eq!(c.bytes(), 300);
        assert!(!c.contains(&k(1, 0, 1)), "b was least recently used");
        assert!(c.contains(&k(1, 0, 0)) && c.contains(&k(1, 0, 2)) && c.contains(&k(1, 0, 3)));
    }

    #[test]
    fn never_evicts_tiles_used_this_frame() {
        let mut c = TileCache::new(100);
        c.insert(k(1, 0, 0), (), 100, 7);
        c.insert(k(1, 0, 1), (), 100, 7);
        c.evict(&[7]);
        assert_eq!(c.len(), 2);
        c.evict(&[8]);
        assert_eq!(c.len(), 1);
        assert_eq!(c.bytes(), 100);
    }

    /// One window can be scrolled for long while another one stays as it is.
    #[test]
    fn what_each_window_shows_stays() {
        let mut c = TileCache::new(200);
        c.insert(k(1, 0, 0), (), 100, 3);
        for frame in 4..20 {
            c.insert(k(2, frame as u32, 0), (), 100, frame);
            c.evict(&[3, frame]);
            assert!(c.contains(&k(1, 0, 0)), "on screen in the other window");
            assert!(c.contains(&k(2, frame as u32, 0)));
            assert_eq!(c.len(), 2, "what was scrolled past goes");
        }
    }

    #[test]
    fn replacing_and_retaining_keep_byte_count_right() {
        let mut c = TileCache::new(1000);
        c.insert(k(1, 0, 0), 1, 100, 1);
        c.insert(k(1, 0, 0), 2, 40, 2);
        assert_eq!(c.bytes(), 40);
        c.insert(k(2, 3, 0), 3, 60, 2);
        c.insert(k(2, 3, 1), 4, 60, 2);
        assert_eq!(c.keys_for_page(2, 3), vec![k(2, 3, 0), k(2, 3, 1)]);
        c.forget_docs(&[1]);
        assert_eq!(c.len(), 2);
        assert_eq!(c.bytes(), 120);
        assert!(c.keys_for_page(1, 0).is_empty());
    }
}
