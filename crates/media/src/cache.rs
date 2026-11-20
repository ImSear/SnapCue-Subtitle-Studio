//! Byte-budgeted LRU cache for decoded frames.
//!
//! Frames are shared through `Arc`, so a cache hit is a pointer clone. Eviction
//! is lazy: the usage deque may contain stale stamps that are skipped when they
//! reach the front. This keeps decoded
//! frames in RAM under a configurable limit (512 MiB by default).
//!
//! Metadata is bounded too: the usage deque is compacted (one live stamp per
//! frame) whenever it exceeds `2 * entries + SLACK`, so repeated cache hits on
//! a few frames cannot grow bookkeeping without limit (review 001, P2).

use searsub_contracts::VideoFrame;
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

    /// Number of cached frames and bytes currently held.
    pub fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.used_bytes)
    }

    /// Live usage stamps in metadata (diagnostics). Bounded by
    /// `2 * stats().0 + USAGE_SLACK` after every operation.
    pub fn usage_entries(&self) -> usize {
        self.usage.len()
    }

    fn evict(&mut self) {
        while self.used_bytes > self.budget_bytes {
            let Some((number, stamp)) = self.usage.pop_front() else {
                break;
            };
            let is_current = self
                .entries
                .get(&number)
                .is_some_and(|entry| entry.stamp == stamp);
            if is_current {
                let removed = self.entries.remove(&number).expect("entry checked above");
                self.used_bytes -= removed.bytes;
            }
        }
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

