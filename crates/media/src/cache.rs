//! Byte-budgeted LRU cache for decoded frames.
//!
//! Frames are shared through `Arc`, so a cache hit is a pointer clone. Eviction
//! is lazy: the usage deque may contain stale stamps that are skipped when they
//! reach the front. This keeps decoded
//! frames in RAM under a configurable limit.
//!
//! Metadata is bounded too: the usage deque is compacted (one live stamp per
//! frame) whenever it exceeds `2 * entries + SLACK`, so repeated cache hits on
//! a few frames cannot grow bookkeeping without limit (review 001, P2).

use snapcue_contracts::VideoFrame;
use std::collections::{HashMap, VecDeque};

/// Extra slots above `2 * entries` before compacting the usage deque.
const USAGE_SLACK: usize = 32;

struct Entry {
    frame: VideoFrame,
    stamp: u64,
    bytes: usize,
}

pub struct FrameCache {
    budget_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<usize, Entry>,
    usage: VecDeque<(usize, u64)>,
}

impl FrameCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            usage: VecDeque::new(),
        }
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// Adjusts the budget, evicting least-recently-used frames if needed.
    pub fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict();
        self.compact_usage();
    }

    /// Returns a cached frame and marks it as most recently used.
    pub fn get(&mut self, number: usize) -> Option<VideoFrame> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(&number)?;
        entry.stamp = clock;
        let frame = entry.frame.clone();
        self.usage.push_back((number, clock));
        self.compact_usage();
        Some(frame)
    }

    /// Inserts or replaces a frame. Frames larger than the whole budget are
    /// not cached at all.
    pub fn insert(&mut self, number: usize, frame: VideoFrame) {
        let bytes = frame.rgba.len();
        if bytes > self.budget_bytes {
            return;
        }
        self.clock += 1;
        let stamp = self.clock;
        if let Some(previous) = self.entries.insert(
            number,
            Entry {
                frame,
                stamp,
                bytes,
            },
        ) {
            self.used_bytes -= previous.bytes;
        }
        self.used_bytes += bytes;
        self.usage.push_back((number, stamp));
        self.evict();
        self.compact_usage();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.usage.clear();
        self.used_bytes = 0;
    }

    /// Transfer a prefetched frame to the streaming path. Stale LRU stamps are harmless.
    pub(crate) fn take(&mut self, number: usize) -> Option<VideoFrame> {
        let entry = self.entries.remove(&number)?;
        self.used_bytes -= entry.bytes;
        self.compact_usage();
        Some(entry.frame)
    }

    /// Number of cached frames and bytes currently held.
    pub fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.used_bytes)
    }

    /// Live usage stamps in metadata (diagnostics). Bounded by
    /// `2 * stats().0 + USAGE_SLACK` after every operation.
    pub fn usage_entries(&self) -> usize {
        self.usage.len()
    }

    pub(crate) fn pop_oldest(&mut self) -> Option<VideoFrame> {
        while let Some((number, stamp)) = self.usage.pop_front() {
            let is_current = self
                .entries
                .get(&number)
                .is_some_and(|entry| entry.stamp == stamp);
            if is_current {
                let removed = self.entries.remove(&number).expect("entry checked above");
                self.used_bytes -= removed.bytes;
                return Some(removed.frame);
            }
        }
        None
    }

    fn evict(&mut self) {
        while self.used_bytes > self.budget_bytes && self.pop_oldest().is_some() {}
    }

    /// Reuse only the buffer that this insertion would evict anyway. A screenshot, OCR
    /// request or the player may still own a reference, in which case it stays immutable.
    pub(crate) fn recycle(&mut self, bytes: usize) -> Option<std::sync::Arc<[u8]>> {
        if bytes > self.budget_bytes || self.used_bytes <= self.budget_bytes - bytes {
            return None;
        }
        let mut rgba = self.pop_oldest()?.rgba;
        if rgba.len() != bytes {
            return None;
        }
        std::sync::Arc::get_mut(&mut rgba)?;
        Some(rgba)
    }

    /// Rebuilds the usage deque with exactly one current stamp per live frame,
    /// ordered least to most recently used. Stale stamps (from replaces and
    /// repeated hits) are dropped, which keeps metadata bounded even when the
    /// byte budget never forces an eviction.
    fn compact_usage(&mut self) {
        if self.usage.len() <= self.entries.len() * 2 + USAGE_SLACK {
            return;
        }
        let mut stamps: Vec<(u64, usize)> = self
            .entries
            .iter()
            .map(|(&number, entry)| (entry.stamp, number))
            .collect();
        stamps.sort_unstable();
        self.usage.clear();
        for (stamp, number) in stamps {
            self.usage.push_back((number, stamp));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn frame(number: usize, pixels: usize) -> VideoFrame {
        VideoFrame {
            number,
            pts: Default::default(),
            width: pixels as u32,
            height: 1,
            stride: pixels * 4,
            rgba: Arc::from(vec![0u8; pixels * 4]),
        }
    }

    #[test]
    fn recycling_respects_recent_reads_and_never_writes_a_shared_frame() {
        let mut cache = FrameCache::new(32);
        cache.insert(0, frame(0, 4));
        assert!(cache.recycle(16).is_none());
        let second = frame(1, 4);
        let ptr = second.rgba.as_ptr();
        cache.insert(1, second);
        let pinned = cache.get(0).unwrap();
        assert_eq!(cache.recycle(16).unwrap().as_ptr(), ptr);
        cache.insert(2, frame(2, 4));
        assert!(cache.recycle(16).is_none());
        assert_eq!(pinned.rgba.as_ref(), &[0; 16]);
        assert_eq!(cache.stats(), (1, 16));
    }

    #[test]
    fn evicts_least_recently_used_frame() {
        let mut cache = FrameCache::new(3 * 16);
        cache.insert(0, frame(0, 4));
        cache.insert(1, frame(1, 4));
        cache.insert(2, frame(2, 4));
        assert_eq!(cache.stats(), (3, 48));

        // Refreshing 0 makes 1 the least recently used.
        assert!(cache.get(0).is_some());
        cache.insert(3, frame(3, 4));
        assert_eq!(cache.stats().0, 3);
        assert!(cache.get(1).is_none());
        assert!(cache.get(0).is_some());
        assert!(cache.get(2).is_some());
        assert!(cache.get(3).is_some());
    }

    #[test]
    fn replaces_existing_and_tracks_bytes() {
        let mut cache = FrameCache::new(64);
        cache.insert(7, frame(7, 4));
        cache.insert(7, frame(7, 8));
        assert_eq!(cache.stats(), (1, 32));
    }

    #[test]
    fn oversized_frames_are_not_cached() {
        let mut cache = FrameCache::new(32);
        cache.insert(0, frame(0, 16));
        assert_eq!(cache.stats(), (0, 0));
    }

    #[test]
    fn shrinking_budget_evicts_immediately() {
        let mut cache = FrameCache::new(128);
        for number in 0..8 {
            cache.insert(number, frame(number, 4));
        }
        assert_eq!(cache.stats(), (8, 128));
        cache.set_budget(64);
        assert_eq!(cache.stats(), (4, 64));
        assert!(cache.get(0).is_none());
        assert!(cache.get(7).is_some());
    }

    #[test]
    fn metadata_is_bounded_on_repeated_reads() {
        let mut cache = FrameCache::new(64 * 1024);
        for number in 0..4 {
            cache.insert(number, frame(number, 4));
        }
        for _ in 0..10_000 {
            for number in 0..4 {
                assert!(cache.get(number).is_some());
            }
        }
        assert_eq!(cache.stats(), (4, 64));
        assert!(
            cache.usage_entries() <= 4 * 2 + 32,
            "metadatos acotados con lecturas repetidas: {}",
            cache.usage_entries()
        );
    }

    #[test]
    fn metadata_is_bounded_on_reinserts() {
        let mut cache = FrameCache::new(64 * 1024);
        for _ in 0..10_000 {
            cache.insert(7, frame(7, 4));
        }
        assert_eq!(cache.stats(), (1, 16));
        assert!(
            cache.usage_entries() <= 2 + 32,
            "metadatos acotados al reemplazar: {}",
            cache.usage_entries()
        );
    }

    #[test]
    fn metadata_compaction_keeps_lru_order() {
        let mut cache = FrameCache::new(2 * 16);
        cache.insert(0, frame(0, 4));
        cache.insert(1, frame(1, 4));
        for _ in 0..100 {
            assert!(cache.get(0).is_some());
        }
        cache.insert(2, frame(2, 4));
        assert!(cache.get(1).is_none(), "1 es el menos reciente tras compactar");
        assert!(cache.get(0).is_some());
        assert!(cache.get(2).is_some());
    }
}
