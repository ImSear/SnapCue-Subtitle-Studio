//! Data paths on Windows (`docs/IMPLEMENTATION.md` lines 42–46).
//!
//! - Config: `%APPDATA%/SnapCue` (permanent).
//! - Data and regenerable cache: `%LOCALAPPDATA%/SnapCue` and `.../cache`.
//! - Models: separate directory (`.../models`), not evicted with the media
//!   cache.
//!
//! Versions released before the rename kept both folders under the old name `SearSubAI`. [`migrate_legacy_dirs`]
//! moves them on the first start; until that works the old folder stays in use, so nothing is ever left behind.

use snapcue_contracts::{error, tf, Result};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const APP_DIR: &str = "SnapCue";
/// Name of the application folders before the rename.
const LEGACY_APP_DIR: &str = "SearSubAI";

/// `%APPDATA%/SnapCue` — permanent config.
pub fn config_dir() -> Result<PathBuf> {
    env_dir("APPDATA").map(|base| app_dir_in(&base))
}

/// `%LOCALAPPDATA%/SnapCue` — local application data.
pub fn data_dir() -> Result<PathBuf> {
    env_dir("LOCALAPPDATA").map(|base| app_dir_in(&base))
}

/// `%LOCALAPPDATA%/SnapCue/cache` — regenerable cache (SQLite catalog).
pub fn cache_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("cache"))
}

/// `%LOCALAPPDATA%/SnapCue/models` — models (PP-OCR, etc.).
pub fn models_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("models"))
}

/// Moves the folders of the old name in `%APPDATA%` and `%LOCALAPPDATA%` to the current one. Call it once, when no
/// other copy of the application can be using them. Returns the folders that could not be moved (they stay in use).
pub fn migrate_legacy_dirs() -> Vec<(PathBuf, std::io::Error)> {
    ["APPDATA", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(|var| env_dir(var).ok())
        .filter_map(|base| migrate_legacy_dir(&base).err().map(|e| (base.join(LEGACY_APP_DIR), e)))
        .collect()
}

/// Renames `base/<old name>` to `base/<current name>` when only the old one exists. `Ok(true)` when it moved.
pub fn migrate_legacy_dir(base: &Path) -> std::io::Result<bool> {
    let current = base.join(APP_DIR);
    let legacy = base.join(LEGACY_APP_DIR);
    if current.exists() || !legacy.is_dir() {
        return Ok(false);
    }
    fs::rename(&legacy, &current).map(|()| true)
}

/// The application folder inside `base`: the current name, or the old one while it has not been moved.
fn app_dir_in(base: &Path) -> PathBuf {
    let current = base.join(APP_DIR);
    let legacy = base.join(LEGACY_APP_DIR);
    if !current.exists() && legacy.is_dir() {
        legacy
    } else {
        current
    }
}

/// Creates the directory (and its parents) if missing; idempotent.
pub fn ensure_dir(path: &Path) -> Result<PathBuf> {
    fs::create_dir_all(path)?;
    Ok(path.to_path_buf())
}

fn env_dir(name: &str) -> Result<PathBuf> {
    match env::var_os(name) {
        Some(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        _ => Err(error(tf!(
            "La variable de entorno {name} no está definida",
            name = name
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_follow_environment() {
        // This machine may still have the folder of the old name (it moves on the application's first start).
        let config = config_dir().unwrap();
        assert!(
            config.ends_with(APP_DIR) || config.ends_with(LEGACY_APP_DIR),
            "config: {}",
            config.display()
        );
        let data = data_dir().unwrap();
        let cache = cache_dir().unwrap();
        assert_eq!(cache, data.join("cache"));
        let models = models_dir().unwrap();
        assert_eq!(models, data.join("models"));
        assert_ne!(cache, models, "los modelos no viven en la caché");
    }

    #[test]
    fn the_old_folder_is_used_until_it_moves_and_then_moves_whole() {
        let base = tempfile::tempdir().unwrap();
        let current = base.path().join(APP_DIR);
        let legacy = base.path().join(LEGACY_APP_DIR);
        // Nothing yet: the current name.
        assert_eq!(app_dir_in(base.path()), current);
        assert!(!migrate_legacy_dir(base.path()).unwrap());
        // Only the old folder: it stays in use until it moves, and then it moves with everything inside.
        fs::create_dir_all(legacy.join("styles")).unwrap();
        fs::write(legacy.join("settings.json"), "{}").unwrap();
        assert_eq!(app_dir_in(base.path()), legacy);
        assert!(migrate_legacy_dir(base.path()).unwrap());
        assert!(!legacy.exists());
        assert_eq!(fs::read_to_string(current.join("settings.json")).unwrap(), "{}");
        assert!(current.join("styles").is_dir());
        assert_eq!(app_dir_in(base.path()), current);
        // Both: the current one wins and the old one is left untouched.
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("settings.json"), "old").unwrap();
        assert!(!migrate_legacy_dir(base.path()).unwrap());
        assert_eq!(app_dir_in(base.path()), current);
        assert_eq!(fs::read_to_string(legacy.join("settings.json")).unwrap(), "old");
    }

    #[test]
    fn ensure_dir_creates_nested_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        let created = ensure_dir(&nested).unwrap();
        assert_eq!(created, nested);
        assert!(nested.is_dir());
        ensure_dir(&nested).unwrap();
        assert!(nested.is_dir());
    }
}
