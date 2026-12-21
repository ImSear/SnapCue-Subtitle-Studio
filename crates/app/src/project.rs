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

use snapcue_contracts::{error, Document, ProjectStore, Result};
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
        snapcue_editor::parse_ass(&text)
    }

    fn save(&self, path: &Path, document: &Document) -> Result<()> {
        let text = snapcue_editor::write_ass(document, false);
        write_atomic(path, &snapcue_editor::ass_file_bytes(&text))
    }
}

/// Project file (ASS) with recoverable autosave support.
#[derive(Debug, Clone)]
pub struct ProjectFile {
    path: PathBuf,
    /// Folder for the autosave drafts (`None`: next to the project, as `<file>.autosave`).
    autosave_dir: Option<PathBuf>,
}

impl ProjectFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), autosave_dir: None }
    }

    /// Same project, with its autosave drafts kept in `dir` (`None`: next to the project).
    pub fn with_autosave_dir(path: impl Into<PathBuf>, dir: Option<PathBuf>) -> Self {
        Self { path: path.into(), autosave_dir: dir }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// `<project>.autosave`, or in the drafts folder `<name>.<hash of the full path>.autosave` (two projects with the
    /// same name in different folders never share a draft).
    pub fn autosave_path(&self) -> PathBuf {
        match &self.autosave_dir {
            None => append_suffix(&self.path, ".autosave"),
            Some(dir) => {
                let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "subtitles.ass".to_owned());
                dir.join(format!("{name}.{:016x}.autosave", path_hash(&self.path)))
            }
        }
    }

    /// The draft next to the project (where earlier versions wrote it), whatever folder is configured now.
    pub fn legacy_autosave_path(&self) -> PathBuf {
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
        let text = snapcue_editor::write_ass(document, false);
        let path = self.autosave_path();
        write_atomic(&path, &snapcue_editor::ass_file_bytes(&text))?;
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
        Ok(Some(snapcue_editor::parse_ass(&text)?))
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

    /// Changes the minimum time between drafts (the user's setting).
    pub fn set_interval(&mut self, interval: Duration) {
        self.policy.interval = interval;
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

/// Stable 64-bit FNV-1a hash of a path (case-insensitive, as Windows paths are).
fn path_hash(path: &Path) -> u64 {
    let text = path.to_string_lossy().to_lowercase().replace('/', "\\");
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Writes a document as an autosave draft at `path` (atomically): drafts of documents without a file yet.
pub fn write_draft(path: &Path, document: &Document) -> Result<()> {
    let text = snapcue_editor::write_ass(document, false);
    write_atomic(path, &snapcue_editor::ass_file_bytes(&text))
}

/// Reads an autosave draft.
pub fn read_draft(path: &Path) -> Result<Document> {
    let text = fs::read_to_string(path)?;
    snapcue_editor::parse_ass(&text)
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

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::{AssSection, SubtitleLine, Time};

    fn doc_with(text: &str) -> Document {
        let mut doc = Document::default();
        let mut line = SubtitleLine::default();
        line.text = text.to_owned();
        line.start = Time(0);
        line.end = Time::from_ms(1000);
        doc.lines.push(line);
        doc
    }

    #[test]
    fn save_and_load_roundtrip_preserves_everything() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = ProjectFile::new(dir.path().join("ep1.ass"));
        let mut doc = doc_with("HOLA");
        doc.sections.push(AssSection {
            name: "Aegisub Extradata".into(),
            lines: vec!["Data: 0,prueba".into()],
        });

        file.save(&doc).unwrap();
        assert!(file.exists());
        // UTF-8 with a byte order mark, so that encoders and players that guess the encoding keep the accents.
        let bytes = fs::read(file.path()).unwrap();
        assert!(bytes.starts_with(b"\xEF\xBB\xBF[Script Info]") || bytes.starts_with(b"\xEF\xBB\xBF["), "{:?}", &bytes[..8]);
        assert!(!bytes[3..].starts_with(b"\xEF\xBB\xBF"), "the mark is written once");

        let loaded = file.load().unwrap();
        assert_eq!(loaded.lines.len(), 1);
        assert_eq!(loaded.lines[0].text, "HOLA");
        let text = snapcue_editor::write_ass(&loaded, false);
        assert!(text.contains("Aegisub Extradata"), "secciones conservadas");
        assert!(text.contains("HOLA"));
        // Idempotent roundtrip: writing what was loaded changes nothing.
        assert_eq!(snapcue_editor::write_ass(&loaded, false), text);
    }

    #[test]
    fn store_works_as_trait_object() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub.ass");
        let store: Box<dyn ProjectStore> = Box::new(FileProjectStore);
        let doc = doc_with("VÍA OBJETO");
        store.save(&path, &doc).unwrap();
        let loaded = store.load(&path).unwrap();
        assert_eq!(loaded.lines[0].text, "VÍA OBJETO");
    }

    #[test]
    fn save_discards_autosave_and_load_missing_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = ProjectFile::new(dir.path().join("ep2.ass"));
        assert!(file.load().is_err(), "cargar sin archivo es error");
        assert!(file.load_autosave().unwrap().is_none());

        file.autosave(&doc_with("borrador")).unwrap();
        assert!(file.has_autosave());
        file.save(&doc_with("definitivo")).unwrap();
        assert!(!file.has_autosave(), "guardar descarta el autosave");
        assert_eq!(file.load().unwrap().lines[0].text, "definitivo");
    }

    #[test]
    fn autosave_recovers_newer_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = ProjectFile::new(dir.path().join("ep3.ass"));
        file.save(&doc_with("en disco")).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        file.autosave(&doc_with("borrador no guardado")).unwrap();

        assert!(file.has_autosave());
        let recovered = file.load_autosave().unwrap().unwrap();
        assert_eq!(recovered.lines[0].text, "borrador no guardado");
        assert_eq!(
            file.load().unwrap().lines[0].text,
            "en disco",
            "el proyecto original no se toca al recuperar"
        );
        file.discard_autosave().unwrap();
        assert!(!file.has_autosave());
        file.discard_autosave().unwrap(); // idempotent
    }

    #[test]
    fn autosaver_respects_interval_and_revision() {
        let dir = tempfile::tempdir().unwrap();
        let file = ProjectFile::new(dir.path().join("ep4.ass"));
        let policy = AutoSavePolicy {
            interval: Duration::from_secs(30),
        };
        let mut saver = AutoSaver::new(policy);
        let mut doc = doc_with("uno");
        let start = Instant::now();
        saver.mark_saved(&doc);

        assert!(!saver.tick_at(&file, &doc, start).unwrap(), "sin cambios");
        doc.revision += 1;
        assert!(
            !saver.tick_at(&file, &doc, start + Duration::from_secs(1)).unwrap(),
            "aún no toca el intervalo"
        );
        assert!(saver.tick_at(&file, &doc, start + Duration::from_secs(31)).unwrap());
        assert!(file.has_autosave());
        assert!(
            !saver.tick_at(&file, &doc, start + Duration::from_secs(61)).unwrap(),
            "misma revisión: no reescribe"
        );
        doc.revision += 1;
        assert!(saver.tick_at(&file, &doc, start + Duration::from_secs(62)).unwrap());
    }
}
