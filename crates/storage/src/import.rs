//! Import by copying existing data (the original is never touched).
//!
//! `docs/IMPLEMENTATION.md` (lines 62–66): the data in `~/.ocr_snap`
//! (config, dialogues.json, orphans, posters) is imported with an explicit
//! copy to a new destination; the originals remain intact.

use searsub_contracts::{error, tf, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Copies `source` to `destination`, which must be new (never overwrites)
/// and whose parent directories are created. Verifies the copied size.
pub fn copy_new(source: &Path, destination: &Path) -> Result<()> {
    if !source.is_file() {
        return Err(error(tf!(
            "importar: '{path}' no es un archivo",
            path = source.display()
        )));
    }
    if destination.exists() {
        return Err(error(tf!(
            "importar: '{path}' ya existe; la importación por copia nunca sobrescribe",
            path = destination.display()
        )));
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::copy(source, destination)?;
    let expected = fs::metadata(source)?.len();
    let copied = fs::metadata(destination)?.len();
    if copied != expected {
        let _ = fs::remove_file(destination);
        return Err(error(tf!(
            "importar: copia incompleta ({copied} de {expected} bytes); destino eliminado",
            copied = copied,
            expected = expected
        )));
    }
    Ok(())
}

/// Copies `source` into `dir` keeping its name; if it already exists, appends
/// " (n)" to the name, Explorer-style, and returns the created path.
pub fn copy_into_dir(source: &Path, dir: &Path) -> Result<PathBuf> {
    let name = source.file_name().ok_or_else(|| {
        error(tf!(
            "importar: '{path}' no tiene nombre de archivo",
            path = source.display()
        ))
    })?;
    fs::create_dir_all(dir)?;
    let mut destination = dir.join(name);
    if destination.exists() {
        let stem = Path::new(name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let extension = Path::new(name)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut unique = None;
        for n in 2..10_000 {
            let candidate = dir.join(format!("{stem} ({n}){extension}"));
            if !candidate.exists() {
                unique = Some(candidate);
                break;
            }
        }
        destination = unique.ok_or_else(|| {
            error(tf!(
                "importar: demasiadas copias de '{stem}{extension}' en '{dir}'",
                stem = stem,
                extension = extension,
                dir = dir.display()
            ))
        })?;
    }
    copy_new(source, &destination)?;
    Ok(destination)
}
