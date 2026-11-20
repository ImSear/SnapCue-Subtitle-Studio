//! Permanent captures of the SearOCR panel.
//!
//! Each capture (video frame, disk image, screen region or
//! clipboard) is saved as PNG in the user's data
//! (`%LOCALAPPDATA%/SearSubAI/captures`) along with a JSON index sorted from the
//! newest to the oldest. Captures are the user's resources: they are not
//! deleted on their own or when the cache is cleared; only an explicit `remove` deletes them.
//! Old galleries stored in the cache are migrated **by copy** (the
//! original is left untouched).

use crate::{t, tf};
use searsub_ai::ppocr::ColorImage;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const INDEX_FILE: &str = "index.json";
/// Keys of the old gallery (SQLite cache) for the copy migration.
const OLD_INDEX_KEY: &str = "ocr-gallery/index";
const OLD_KEY_PREFIX: &str = "ocr-gallery/";

/// Entry in the gallery index.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GalleryEntry {
    /// Unique identifier (milliseconds + counter).
    pub id: String,
    /// Where the capture came from («frame at 0:00:04.50», «screen capture»…).
    pub source: String,
    /// Time of the capture in milliseconds since the epoch (UTC).
    pub created_ms: u64,
    /// Video position at the time of the capture (ms), if there was one.
    #[serde(default)]
    pub video_ms: Option<u64>,
    /// Size of the stored PNG.
    pub bytes: u64,
    /// Episode it belongs to (e.g. «E4»), if known.
    #[serde(default)]
    pub episode: Option<String>,
    /// Capture with no associated line or time (orphaned).
    #[serde(default)]
    pub orphan: bool,
    /// Original path it was imported from (SearOCR migration), if applicable.
    #[serde(default)]
    pub origin: Option<String>,
}

/// Permanent gallery on disk (PNG + JSON index with atomic writes).
pub struct Gallery {
    root: PathBuf,
    entries: Vec<GalleryEntry>,
    revision: u64,
    migrated: usize,
}

impl Gallery {
    /// Opens (or creates) the gallery under `root`.
    pub fn open(root: &Path) -> Result<Self, String> {
        Self::open_with_migration(root, None)
    }

    /// Opens the permanent gallery; if it is empty and `cache_root` contains an
    /// old gallery, it copies it there without deleting the original.
    pub fn open_with_migration(root: &Path, cache_root: Option<&Path>) -> Result<Self, String> {
        std::fs::create_dir_all(root)
            .map_err(|e| tf!("galería: no se pudo crear {path}: {e}", path = root.display(), e = e))?;
        let mut entries = read_index(root)?;
        let mut migrated = 0;
        if entries.is_empty() {
            if let Some(cache_root) = cache_root {
                migrated = migrate_cache_gallery(cache_root, root, &mut entries)?;
            }
        }
        Ok(Self {
            root: root.to_path_buf(),
            entries,
            revision: 0,
            migrated,
        })
    }

    /// Opens the user's permanent gallery
    /// (`%LOCALAPPDATA%/SearSubAI/captures`), migrating the old gallery
    /// from the cache by copy if needed.
    pub fn open_default() -> Result<Self, String> {
        let root = searsub_platform::paths::data_dir()
            .map_err(|e| e.to_string())?
            .join("captures");
        let cache = searsub_platform::paths::cache_dir()
            .ok()
            .map(|dir| dir.join("ocr-gallery"));
        Self::open_with_migration(&root, cache.as_deref())
    }

    /// Entries, from the newest to the oldest.
    pub fn entries(&self) -> &[GalleryEntry] {
        &self.entries
    }

    /// Revision number: changes with every addition (to keep the UI in sync).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Captures copied from the old gallery in the cache (0 if none).
    pub fn migrated(&self) -> usize {
        self.migrated
    }

    /// Saves a capture as PNG and updates the index (no limit and no purge).
    pub fn add(
        &mut self,
        image: &ColorImage,
        source: String,
        video_ms: Option<u64>,
    ) -> Result<GalleryEntry, String> {
        self.add_with_episode(image, source, video_ms, None)
    }

    /// Saves a capture as PNG, optionally associating it with an episode.
    pub fn add_with_episode(
        &mut self,
        image: &ColorImage,
        source: String,
        video_ms: Option<u64>,
        episode: Option<String>,
    ) -> Result<GalleryEntry, String> {
        let png = encode_png(image)?;
        let id = next_id();
        write_atomic(&self.capture_path(&id), &png)?;
        let entry = GalleryEntry {
            id,
            source,
            created_ms: now_ms(),
            video_ms,
            bytes: png.len() as u64,
            episode: episode.filter(|e| !e.trim().is_empty()),
            orphan: false,
            origin: None,
        };
        self.entries.insert(0, entry.clone());
        self.save_index()?;
        self.revision += 1;
        Ok(entry)
    }

    /// Loads a capture by identifier.
    pub fn load(&mut self, id: &str) -> Result<Option<ColorImage>, String> {        if !safe_id(id) {
            return Ok(None);
        }
        let path = self.capture_path(id);
        if !path.is_file() {
            return Ok(None);
        }
        let bytes =
            std::fs::read(&path).map_err(|e| tf!("galería: {path}: {e}", path = path.display(), e = e))?;
        decode_png(&bytes).map(Some)
    }

    /// Imports an existing PNG **by copy** (SearOCR migration): it keeps
    /// the original bytes, checks that the PNG can be read and records
    /// where it came from. The original file is left untouched.
    pub fn import_png(
        &mut self,
        source: &Path,
        label: String,
        video_ms: Option<u64>,
        episode: Option<String>,
        orphan: bool,
    ) -> Result<GalleryEntry, String> {
        let bytes = std::fs::read(source)
            .map_err(|e| tf!("galería: {path}: {e}", path = source.display(), e = e))?;
        decode_png(&bytes)?;
        let id = next_id();
        write_atomic(&self.capture_path(&id), &bytes)?;
        let entry = GalleryEntry {
            id,
            source: label,
            created_ms: file_created_ms(source).unwrap_or_else(now_ms),
            video_ms,
            bytes: bytes.len() as u64,
            episode,
            orphan,
            origin: Some(source.display().to_string()),
        };
        self.entries.insert(0, entry.clone());
        self.save_index()?;
        self.revision += 1;
        Ok(entry)
    }

    /// `true` if a capture was already imported from that source path (avoids
    /// duplicating it when the migration is repeated).
    pub fn has_origin(&self, origin: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.origin.as_deref() == Some(origin))
    }

    /// Number of captures marked as orphaned.
    pub fn orphan_count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.orphan).count()
    }

    /// Episodes present in the gallery, sorted.
    pub fn episodes(&self) -> Vec<String> {
        let mut episodes: Vec<String> = self
            .entries
            .iter()
            .filter_map(|entry| entry.episode.clone())
            .collect();
        episodes.sort();
        episodes.dedup();
        episodes
    }

    /// Deletes a capture **only when explicitly requested**.
    pub fn remove(&mut self, id: &str) -> Result<bool, String> {
        if !safe_id(id) {
            return Ok(false);
        }
        let path = self.capture_path(id);
        let existed = path.is_file();
        if existed {
            std::fs::remove_file(&path)
                .map_err(|e| tf!("galería: {path}: {e}", path = path.display(), e = e))?;
        }
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        if self.entries.len() != before {
            self.save_index()?;
            self.revision += 1;
        }
        Ok(existed || self.entries.len() != before)
    }

    fn capture_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.png"))
    }

    fn save_index(&mut self) -> Result<(), String> {
        let json = serde_json::to_vec(&self.entries).map_err(|e| e.to_string())?;
        write_atomic(&self.root.join(INDEX_FILE), &json)
    }
}

/// Time of a capture in the «hh:mm:ss UTC» format (for the UI labels).
pub fn clock(created_ms: u64) -> String {
    let seconds = created_ms / 1000 % 86_400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// `true` if the identifier is safe to use as a file name.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn read_index(root: &Path) -> Result<Vec<GalleryEntry>, String> {
    let path = root.join(INDEX_FILE);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(&path).map_err(|e| tf!("galería: {path}: {e}", path = path.display(), e = e))?;
    Ok(serde_json::from_slice(&bytes).unwrap_or_default())
}

/// Copies an old gallery from the SQLite cache into the permanent directory.
fn migrate_cache_gallery(
    cache_root: &Path,
    root: &Path,
    entries: &mut Vec<GalleryEntry>,
) -> Result<usize, String> {
    let mut store = match searsub_storage::SqliteCacheStore::open(cache_root) {
        Ok(store) => store,
        // No old cache (or unreadable): there is nothing to migrate.
        Err(_) => return Ok(0),
    };
    let Some(bytes) = store.load(OLD_INDEX_KEY).map_err(|e| e.to_string())? else {
        return Ok(0);
    };
    let old: Vec<GalleryEntry> = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut migrated = 0;
    for entry in old {
        if !safe_id(&entry.id) {
            continue;
        }
        let key = format!("{OLD_KEY_PREFIX}{}", entry.id);
        let Some(png) = store.load(&key).map_err(|e| e.to_string())? else {
            continue;
        };
        write_atomic(&root.join(format!("{}.png", entry.id)), &png)?;
        entries.push(entry);
        migrated += 1;
    }
    if migrated > 0 {
        let json = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
        write_atomic(&root.join(INDEX_FILE), &json)?;
    }
    Ok(migrated)
}

/// Atomic write: a temporary file in the same directory, then renamed.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| tf!("galería: {path}: {e}", path = tmp.display(), e = e))?;
    std::fs::rename(&tmp, path).map_err(|e| tf!("galería: {path}: {e}", path = path.display(), e = e))
}

fn next_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Modification date of the original file (ms since the epoch), if available.
fn file_created_ms(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
}

pub(crate) fn encode_png(image: &ColorImage) -> Result<Vec<u8>, String> {
    let buffer = image::RgbImage::from_raw(image.width, image.height, image.rgb.clone())
        .ok_or_else(|| t!("galería: tamaño de imagen inválido").to_owned())?;
    let mut bytes = Vec::new();
    buffer
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .map_err(|e| tf!("galería: PNG: {e}", e = e))?;
    Ok(bytes)
}

fn decode_png(bytes: &[u8]) -> Result<ColorImage, String> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|e| tf!("galería: PNG: {e}", e = e))?
        .to_rgb8();
    let (width, height) = decoded.dimensions();
    ColorImage::from_rgb8(width, height, decoded.into_raw()).map_err(|e| e.to_string())
}

