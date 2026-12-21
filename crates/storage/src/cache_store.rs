//! SQLite cache catalog with on-disk payloads.
//!
//! - Key → file `payloads/<blake3(key)>.bin`; writes are atomic
//!   (temp file + `rename`, which replaces on Windows).
//! - The SQLite catalog (WAL) stores key, size, timestamps and pin.
//! - `put` applies the budget via LRU (`used_utc` oldest first) and
//!   never evicts entries with `pinned` (active resources). An entry larger
//!   than the budget is rejected with a clear error.
//! - `get` self-heals: if the payload disappeared or changed size, it deletes the
//!   row and returns `None` (the cache is regenerable).
//! - `sweep_orphans` removes payloads without a row and `.tmp` leftovers.

use rusqlite::{params, Connection, OptionalExtension};
use snapcue_contracts::{error, t, tf, CacheStore, Result};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::space;

/// Default disk budget: 20 GiB (configurable with `set_budget`).
pub const DEFAULT_CACHE_BUDGET_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Disk reserve kept free when writing to the cache (64 MiB).
pub const CACHE_FREE_SPACE_RESERVE_BYTES: u64 = 64 * 1024 * 1024;

/// Generic key → bytes cache documented in the module.
pub struct SqliteCacheStore {
    conn: Connection,
    payload_dir: PathBuf,
    budget_bytes: u64,
}

impl SqliteCacheStore {
    /// Opens (or creates) the cache under `root`: `root/cache.db` + `root/payloads/`.
    pub fn open(root: &Path) -> Result<Self> {
        let payload_dir = root.join("payloads");
        fs::create_dir_all(&payload_dir)?;
        let conn = Connection::open(root.join("cache.db")).map_err(db)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS cache_entries (
                 key TEXT PRIMARY KEY,
                 file TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 created_utc INTEGER NOT NULL,
                 used_utc INTEGER NOT NULL,
                 hits INTEGER NOT NULL DEFAULT 0,
                 pinned INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_cache_entries_used ON cache_entries(used_utc);",
        )
        .map_err(db)?;
        let mut store = Self {
            conn,
            payload_dir,
            budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
        };
        store.evict_to_budget()?;
        Ok(store)
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// Sets the budget and evicts as needed to meet it.
    pub fn set_budget(&mut self, bytes: u64) -> Result<()> {
        self.budget_bytes = bytes;
        self.evict_to_budget()
    }

    /// Sum of catalogued sizes.
    pub fn usage_bytes(&self) -> Result<u64> {
        let total: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM cache_entries",
                [],
                |row| row.get(0),
            )
            .map_err(db)?;
        Ok(total.max(0) as u64)
    }

    /// Catalogued keys (for diagnostics/tests).
    pub fn keys(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key FROM cache_entries ORDER BY key")
            .map_err(db)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db)?;
        let mut keys = Vec::new();
        for row in rows {
            keys.push(row.map_err(db)?);
        }
        Ok(keys)
    }

    /// Payload path for `key` (even if the entry does not exist).
    pub fn payload_path(&self, key: &str) -> PathBuf {
        self.payload_dir.join(payload_name(key))
    }

    /// Marks/unmarks an entry as active: pinned entries are not evicted.
    pub fn set_pinned(&mut self, key: &str, pinned: bool) -> Result<()> {
        let changed = self
            .conn
            .execute(
                "UPDATE cache_entries SET pinned = ?2 WHERE key = ?1",
                params![key, pinned as i64],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(error(tf!("cache: la clave '{key}' no existe", key = key)));
        }
        Ok(())
    }

    /// Deletes an entry and its payload. `true` if it existed.
    pub fn remove(&mut self, key: &str) -> Result<bool> {
        let file: Option<String> = self
            .conn
            .query_row(
                "SELECT file FROM cache_entries WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(db)?;
        match file {
            Some(file) => {
                self.remove_entry(key, &file)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Reads an entry and updates its recency. `None` if it does not exist.
    pub fn load(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT file, bytes FROM cache_entries WHERE key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(db)?;
        let Some((file, bytes)) = row else {
            return Ok(None);
        };
        let data = match fs::read(self.payload_dir.join(&file)) {
            Ok(data) => data,
            Err(_) => {
                self.remove_entry(key, &file)?;
                return Ok(None);
            }
        };
        if data.len() as i64 != bytes {
            self.remove_entry(key, &file)?;
            return Ok(None);
        }
        self.conn
            .execute(
                "UPDATE cache_entries SET used_utc = ?2, hits = hits + 1 WHERE key = ?1",
                params![key, now_nanos()],
            )
            .map_err(db)?;
        Ok(Some(data))
    }

    /// Writes an entry (atomic) and applies the budget.
    pub fn store(&mut self, key: &str, data: &[u8]) -> Result<()> {
        if key.is_empty() {
            return Err(error(t!("cache: clave vacía")));
        }
        let len = data.len() as u64;
        if len > self.budget_bytes {
            return Err(error(tf!(
                "cache: '{key}' ocupa {len} bytes, más que el presupuesto {budget}",
                key = key,
                len = len,
                budget = self.budget_bytes
            )));
        }
        let relative = payload_name(key);
        self.ensure_free_space(len)?;
        write_atomic(&self.payload_dir.join(&relative), data)?;
        let now = now_nanos();
        self.conn
            .execute(
                "INSERT INTO cache_entries (key, file, bytes, created_utc, used_utc, hits, pinned)
                 VALUES (?1, ?2, ?3, ?4, ?4, 0, 0)
                 ON CONFLICT(key) DO UPDATE SET
                     file = excluded.file, bytes = excluded.bytes, used_utc = excluded.used_utc",
                params![key, relative, len as i64, now],
            )
            .map_err(db)?;
        self.evict_to_budget()
    }

    /// Removes payloads without a row in the catalog and `.tmp` leftovers.
    pub fn sweep_orphans(&mut self) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare("SELECT file FROM cache_entries")
            .map_err(db)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db)?;
        let mut known = HashSet::new();
        for row in rows {
            known.insert(row.map_err(db)?);
        }
        let mut removed = 0;
        for entry in fs::read_dir(&self.payload_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if (name.ends_with(".tmp") || !known.contains(&name))
                && fs::remove_file(entry.path()).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn remove_entry(&mut self, key: &str, file: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM cache_entries WHERE key = ?1", params![key])
            .map_err(db)?;
        let _ = fs::remove_file(self.payload_dir.join(file));
        Ok(())
    }

    /// Least recently used unpinned entry (LRU victim), if any.
    fn oldest_unpinned(&self) -> Result<Option<(String, String, i64)>> {
        self.conn
            .query_row(
                "SELECT key, file, bytes FROM cache_entries
                 WHERE pinned = 0 ORDER BY used_utc ASC, key ASC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(db)
    }

    /// Evicts the oldest unpinned entries until the budget is met.
    fn evict_to_budget(&mut self) -> Result<()> {
        let mut usage = self.usage_bytes()?;
        while usage > self.budget_bytes {
            let Some((key, file, bytes)) = self.oldest_unpinned()? else {
                // Everything remaining is pinned: documented, so stop.
                break;
            };
            self.remove_entry(&key, &file)?;
            usage = usage.saturating_sub(bytes.max(0) as u64);
        }
        Ok(())
    }

    /// Guarantees `needed` free bytes on the volume (leaving a fixed
    /// reserve): evicts unpinned entries even if they are within budget.
    fn ensure_free_space(&mut self, needed: u64) -> Result<()> {
        self.ensure_free_space_with(needed, |root| space::free_space(root))
    }

    /// Same as [`Self::ensure_free_space`] but with an injectable probe (tests
    /// cannot fill a real disk).
    fn ensure_free_space_with(
        &mut self,
        needed: u64,
        mut free_bytes: impl FnMut(&Path) -> Result<u64>,
    ) -> Result<()> {
        loop {
            let free = free_bytes(&self.payload_dir)?;
            if free >= needed.saturating_add(CACHE_FREE_SPACE_RESERVE_BYTES) {
                return Ok(());
            }
            match self.oldest_unpinned()? {
                Some((key, file, _)) => {
                    self.remove_entry(&key, &file)?;
                }
                None => {
                    return Err(error(tf!(
                        "caché: espacio libre insuficiente para {needed} bytes (quedan {free}); no hay entradas sin pin que expulsar",
                        needed = needed,
                        free = free
                    )));
                }
            }
        }
    }
}

impl CacheStore for SqliteCacheStore {
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        self.load(key)
    }

    fn put(&mut self, key: &str, data: &[u8]) -> Result<()> {
        self.store(key, data)
    }
}

fn db(e: rusqlite::Error) -> snapcue_contracts::Error {
    error(tf!("cache sqlite: {e}", e = e))
}

fn payload_name(key: &str) -> String {
    format!("{}.bin", blake3::hash(key.as_bytes()).to_hex())
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

/// Temp file + `rename` (replaces the existing destination on Windows).
fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frees_entries_until_space_is_enough() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteCacheStore::open(dir.path()).unwrap();
        store.store("a", &[1u8; 16]).unwrap();
        store.store("b", &[2u8; 16]).unwrap();
        store.store("c", &[3u8; 16]).unwrap();

        // Probe: 0 free bytes until the third query (after evicting two).
        let mut calls = 0;
        let result = store.ensure_free_space_with(16, |_| {
            calls += 1;
            Ok(if calls < 3 { 0 } else { u64::MAX })
        });
        assert!(result.is_ok(), "tras liberar espacio la operación continúa");
        assert_eq!(calls, 3, "una consulta al principio y una por víctima");
        assert_eq!(store.keys().unwrap(), vec!["c".to_string()]);
        assert!(!store.payload_path("a").exists());
        assert!(!store.payload_path("b").exists());
    }

    #[test]
    fn all_pinned_reports_clear_error_and_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteCacheStore::open(dir.path()).unwrap();
        store.store("importante", &[7u8; 16]).unwrap();
        store.set_pinned("importante", true).unwrap();

        let err = store
            .ensure_free_space_with(16, |_| Ok(0))
            .expect_err("sin espacio y sin víctimas debe fallar");
        let message = err.to_string();
        assert!(
            message.contains("espacio libre insuficiente") && message.contains("sin pin"),
            "error claro: {message}"
        );
        assert_eq!(
            store.load("importante").unwrap(),
            Some(vec![7u8; 16]),
            "lo pinneado sobrevive"
        );
    }
}
