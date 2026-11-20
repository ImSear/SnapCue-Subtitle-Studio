//! On-disk state of the voice models: per-model folder, state, occupied space
//! and deletion. It downloads nothing: `searsub` does the download under an
//! explicit user order.
//!
//! - [`EstadoModelo::Listo`] state: the main file exists and its size matches
//!   the catalog's. SHA-256 verification belongs to the downloader.
//! - [`EstadoModelo::Corrupto`]: the main file exists with a different size.
//! - A `.part` file (half-finished download) counts as not downloaded: it is
//!   resumed from the downloader.
//! - [`EstadoModelo::Descargando`] is never computed from disk: the UI adds it
//!   while a download is in progress.

use super::{ModelId, ModelSpec};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// State of a model on disk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EstadoModelo {
    NoDescargado,
    /// Downloaded fraction 0..100 (set by the UI).
    Descargando(f32),
    Listo,
    Corrupto,
}

/// Manager for the models folder (`%LOCALAPPDATA%\SearSubAI\models`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelStore {
    raiz: PathBuf,
}

impl ModelStore {
    /// Manager over a specific folder (tests use a temporary one).
    pub fn new(raiz: impl Into<PathBuf>) -> Self {
        Self { raiz: raiz.into() }
    }

    /// Manager over the user data folder; `None` if `LOCALAPPDATA` is missing.
    pub fn predeterminado() -> Option<Self> {
        searsub_platform::paths::models_dir().ok().map(Self::new)
    }

    pub fn raiz(&self) -> &Path {
        &self.raiz
    }

    /// Folder for a model (`<root>\<id>`).
    pub fn carpeta(&self, id: ModelId) -> PathBuf {
        self.raiz.join(id.como_str())
    }

    /// Model state according to what is on disk.
    pub fn estado(&self, id: ModelId) -> EstadoModelo {
        estado_en_carpeta(&self.carpeta(id), id.spec())
    }

    /// Bytes used by the model (0 if not downloaded).
    pub fn espacio_ocupado(&self, id: ModelId) -> u64 {
        tamano_de(&self.carpeta(id))
    }

    /// Bytes used by all models in the catalog.
    pub fn espacio_total(&self) -> u64 {
        ModelId::TODOS.iter().map(|id| self.espacio_ocupado(*id)).sum()
    }

    /// Deletes the model folder and returns the bytes freed. A model without a
    /// folder is not an error (returns 0).
    pub fn borrar(&self, id: ModelId) -> io::Result<u64> {
        let dir = self.carpeta(id);
        if fs::symlink_metadata(&dir).is_err() {
            return Ok(0);
        }
        let liberado = tamano_de(&dir);
        fs::remove_dir_all(&dir)?;
        Ok(liberado)
    }
}

/// State of a model in a specific folder (pure function for tests).
pub fn estado_en_carpeta(dir: &Path, spec: &ModelSpec) -> EstadoModelo {
    if !dir.is_dir() {
        return EstadoModelo::NoDescargado;
    }
    match spec.archivo {
        Some(nombre) => match fs::metadata(dir.join(nombre)) {
            Ok(meta) if meta.is_file() => match spec.tamaño_en_disco {
                Some(esperado) if meta.len() != esperado => EstadoModelo::Corrupto,
                _ => EstadoModelo::Listo,
            },
            _ => EstadoModelo::NoDescargado,
        },
        // No confirmed file name: a complete file is enough.
        None => {
            let completo = fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| {
                    entry.path().is_file()
                        && !entry.file_name().to_string_lossy().ends_with(".part")
                });
            if completo {
                EstadoModelo::Listo
            } else {
                EstadoModelo::NoDescargado
            }
        }
    }
}

/// Sum of sizes of a path, without following symbolic links.
fn tamano_de(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| tamano_de(&entry.path()))
        .sum()
}
