//! Project persistence: ASS on disk, atomic writes and autosave.
//!
//! - [`FileProjectStore`] implements the `ProjectStore` contract with the parser and
//!   the editor's writer (`parse_ass`/`write_ass`, `for_export = false`), so that
//!   a save keeps all sections (including the inherited project
//!   sections) and extra fields.
//! - All writes are atomic: temporary file + `rename` (on Windows
//!   it replaces), so an unexpected shutdown never leaves the ASS half-written.
//! - [`ProjectFile`]: ASS path + `<path>.autosave` for recovery after an
//!   unexpected shutdown (`docs/IMPLEMENTATION.md` acceptance criterion).
//!   A normal save discards the autosave.
//! - [`AutoSaver`]: interval policy + document revision; the UI
//!   calls `tick` on its timer (writing an ASS is cheap) and receives
//!   `true` when it wrote.

use searsub_contracts::{error, Document, ProjectStore, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Load/save of real ASS documents.
pub struct FileProjectStore;

impl ProjectStore for FileProjectStore {
    fn load(&self, path: &Path) -> Result<Document> {
        let text = fs::read_to_string(path)?;
        searsub_editor::parse_ass(&text)
    }

    fn save(&self, path: &Path, document: &Document) -> Result<()> {
        let text = searsub_editor::write_ass(document, false);
        write_atomic(path, &searsub_editor::ass_file_bytes(&text))
    }
}

/// Project file (ASS) with recoverable autosave support.
#[derive(Debug, Clone)]
pub struct ProjectFile {
    path: PathBuf,
}

impl ProjectFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    pub fn autosave_path(&self) -> PathBuf {
        append_suffix(&self.path, ".autosave")
    }

    /// Saves the document and discards the autosave (if any).
    pub fn save(&mut self, document: &Document) -> Result<()> {
        FileProjectStore.save(&self.path, document)?;
        self.discard_autosave()
    }

    pub fn load(&self) -> Result<Document> {
        FileProjectStore.load(&self.path)
    }

    /// Writes `<project>.autosave` (atomically). Returns the path written.
    pub fn autosave(&self, document: &Document) -> Result<PathBuf> {
        let text = searsub_editor::write_ass(document, false);
        let path = self.autosave_path();
        write_atomic(&path, &searsub_editor::ass_file_bytes(&text))?;
        Ok(path)
    }

    pub fn has_autosave(&self) -> bool {
        self.autosave_path().is_file()
    }

    /// `true` if the autosave exists and is newer than the project's ASS
    /// (or if the project no longer exists: only recovery remains).
    pub fn autosave_newer_than_project(&self) -> bool {
        let Ok(autosave) = fs::metadata(self.autosave_path()).and_then(|m| m.modified()) else {
            return false;
        };
        match fs::metadata(&self.path).and_then(|m| m.modified()) {
            Ok(project) => autosave > project,
            Err(_) => true,
        }
    }

    /// Loads the autosave if it exists (without touching the project).
    pub fn load_autosave(&self) -> Result<Option<Document>> {
        let path = self.autosave_path();
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path)?;
        Ok(Some(searsub_editor::parse_ass(&text)?))
    }

    /// Deletes the autosave (after saving or after discarding the recovery).
    pub fn discard_autosave(&self) -> Result<()> {
        match fs::remove_file(self.autosave_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Autosave policy: minimum interval between writes.
#[derive(Debug, Clone)]
pub struct AutoSavePolicy {
    pub interval: Duration,
}

impl Default for AutoSavePolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(30),
        }
    }
}

/// Autosave by interval + document revision.
pub struct AutoSaver {
    policy: AutoSavePolicy,
    last_revision: Option<u64>,
    last_at: Option<Instant>,
}

impl AutoSaver {
    pub fn new(policy: AutoSavePolicy) -> Self {
        Self {
            policy,
            last_revision: None,
            last_at: None,
        }
    }

    /// Marks the current state as saved (after loading or after `save`).
    pub fn mark_saved(&mut self, document: &Document) {
        self.last_revision = Some(document.revision);
        self.last_at = Some(Instant::now());
    }

    /// Writes the autosave if the revision changed and the interval has passed.
    pub fn tick(&mut self, file: &ProjectFile, document: &Document) -> Result<bool> {
        self.tick_at(file, document, Instant::now())
    }

    /// Same as `tick` with an injected clock (deterministic tests).
    pub fn tick_at(
        &mut self,
        file: &ProjectFile,
        document: &Document,
        now: Instant,
    ) -> Result<bool> {
        if self.last_revision == Some(document.revision) {
            return Ok(false);
        }
        let due = match self.last_at {
            None => true,
            Some(previous) => now.duration_since(previous) >= self.policy.interval,
        };
        if !due {
            return Ok(false);
        }
        file.autosave(document)?;
        self.last_revision = Some(document.revision);
        self.last_at = Some(now);
        Ok(true)
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = append_suffix(path, ".tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| error(format!("no se pudo guardar '{}': {e}", path.display())))?;
    Ok(())
}

