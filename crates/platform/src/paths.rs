//! Data paths on Windows (`docs/IMPLEMENTATION.md` lines 42–46).
//!
//! - Config: `%APPDATA%/SearSubAI` (permanent).
//! - Data and regenerable cache: `%LOCALAPPDATA%/SearSubAI` and `.../cache`.
//! - Models: separate directory (`.../models`), not evicted with the media
//!   cache.

use searsub_contracts::{error, tf, Result};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const APP_DIR: &str = "SearSubAI";

/// `%APPDATA%/SearSubAI` — permanent config.
pub fn config_dir() -> Result<PathBuf> {
    env_dir("APPDATA").map(|base| base.join(APP_DIR))
}

/// `%LOCALAPPDATA%/SearSubAI` — local application data.
pub fn data_dir() -> Result<PathBuf> {
    env_dir("LOCALAPPDATA").map(|base| base.join(APP_DIR))
}

/// `%LOCALAPPDATA%/SearSubAI/cache` — regenerable cache (SQLite catalog).
pub fn cache_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("cache"))
}

/// `%LOCALAPPDATA%/SearSubAI/models` — models (PP-OCR, etc.).
pub fn models_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("models"))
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

