//! Storage: SQLite cache catalog and import by copy.
//!
//! `docs/IMPLEMENTATION.md` (lines 42–48): configuration in
//! `%APPDATA%/SearSubAI`, regenerable cache in `%LOCALAPPDATA%/SearSubAI/cache`
//! with SQLite catalog and atomic writes; configurable 20 GiB disk, LRU
//! without evicting active resources (pins). Lines 62–66: existing data
//! in `~/.ocr_snap` is imported by explicit copy without touching the originals.
//! Line 52: before writing a payload, the real free space
//! of the volume is checked (with reserve) and unpinned LRU is evicted if needed.

mod cache_store;
mod import;
mod space;

pub use cache_store::{
    SqliteCacheStore, CACHE_FREE_SPACE_RESERVE_BYTES, DEFAULT_CACHE_BUDGET_BYTES,
};
pub use import::{copy_into_dir, copy_new};
pub use space::free_space;
