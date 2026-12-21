//! Real migration of SearOCR data (`~/.ocr_snap`) to SnapCue.
//!
//! Copy only: the configuration is read, sign captures are copied to the permanent
//! gallery and the Gemini key can be saved in the Windows credential
//! store (only when requested). The original directory is never
//! modified or deleted, and repeating the migration does not duplicate captures.
//!
//! Migrated pieces:
//! - `config.json`: dialogue styles, shortcuts, dialogue region, episode
//!   regex, Gemini model/prompt and (optionally) the API key.
//! - `dialogues.json`: captures linked to episode/style/line time.
//! - `orphan_captures.json`: orphan captures with their date and text.
//! - `carteles/<episode>/*.png`: all captures, by copy, with episode
//!   and an orphan flag when they have no link.

use crate::{t, tf};
use crate::gallery::Gallery;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Gemini API key in the Windows credential store.
pub const GEMINI_SECRET: &str = "snapcue/gemini-api-key";

/// SearOCR configuration (`config.json`), with the fields we migrate.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearOcrConfig {
    #[serde(default)]
    pub screenshot_hotkey: String,
    #[serde(default)]
    pub screenshot_hotkey_enabled: bool,
    #[serde(default)]
    pub ocr_engine: String,
    #[serde(default)]
    pub open_on_startup: bool,
    #[serde(default)]
    pub dialogue_styles: Vec<DialogueStyle>,
    #[serde(default)]
    pub dialogue_region: Option<Region>,
    #[serde(default)]
    pub episode_regex: String,
    #[serde(default)]
    pub sign_region: Option<Region>,
    #[serde(default)]
    pub sign_crop_mode: String,
    #[serde(default)]
    pub sign_capture_dir: String,
    #[serde(default)]
    pub gemini_api_key: String,
    #[serde(default)]
    pub gemini_model: String,
    #[serde(default)]
    pub gemini_auto_analyze: bool,
    #[serde(default)]
    pub gemini_copy_chinese_to_clipboard: bool,
    #[serde(default)]
    pub gemini_prompt: String,
}

/// SearOCR dialogue style (name + shortcut + whether it captures an image).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DialogueStyle {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hotkey: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub capture_image: bool,
}

/// Screen region in virtual desktop coordinates.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Capture linked to a line (dialogues.json).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DialogueEntry {
    #[serde(default)]
    pub episode: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub end: String,
    pub image_path: String,
}

/// Capture without a linked line (orphan_captures.json).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OrphanEntry {
    #[serde(default)]
    pub episode: String,
    #[serde(default)]
    pub style: String,
    pub image_path: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub raw_text: String,
}

/// Data read from SearOCR.
#[derive(Debug, Clone, Default)]
pub struct SearOcrData {
    pub config: Option<SearOcrConfig>,
    pub dialogues: Vec<DialogueEntry>,
    pub orphans: Vec<OrphanEntry>,
}

/// Default SearOCR path (`%USERPROFILE%\.ocr_snap`).
pub fn default_root() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ocr_snap")
}

/// Reads SearOCR data under `root`; missing files are skipped.
pub fn discover(root: &Path) -> Result<SearOcrData, String> {
    if !root.is_dir() {
        return Err(tf!("SearOCR: '{path}' no existe", path = root.display()));
    }
    let mut data = SearOcrData::default();
    if let Some(text) = read_optional(&root.join("config.json"))? {
        data.config = Some(
            serde_json::from_str(&text)
                .map_err(|e| tf!("SearOCR: config.json ilegible: {e}", e = e))?,
        );
    }
    if let Some(text) = read_optional(&root.join("dialogues.json"))? {
        let map: BTreeMap<String, Vec<DialogueEntry>> = serde_json::from_str(&text)
            .map_err(|e| tf!("SearOCR: dialogues.json ilegible: {e}", e = e))?;
        data.dialogues = map.into_values().flatten().collect();
    }
    if let Some(text) = read_optional(&root.join("orphan_captures.json"))? {
        #[derive(Deserialize)]
        struct Orphans {
            #[serde(default)]
            orphans: Vec<OrphanEntry>,
        }
        let parsed: Orphans = serde_json::from_str(&text)
            .map_err(|e| tf!("SearOCR: orphan_captures.json ilegible: {e}", e = e))?;
        data.orphans = parsed.orphans;
    }
    Ok(data)
}

/// Migration report.
#[derive(Debug, Clone, Default)]
pub struct MigrationReport {
    /// Captures copied to the gallery.
    pub imported: usize,
    /// Captures already migrated before (skipped without duplicating).
    pub skipped: usize,
    /// Captures linked to a line (known start time).
    pub linked: usize,
    /// Orphan captures.
    pub orphans: usize,
    /// Episodes found, sorted.
    pub episodes: Vec<String>,
    /// Configuration read from SearOCR (if there was one).
    pub config: Option<SearOcrConfig>,
    /// The configuration contained a Gemini key.
    pub key_found: bool,
    /// The key was saved in the Windows store.
    pub key_stored: bool,
    /// Files that could not be imported (with the reason).
    pub errors: Vec<String>,
}

impl std::fmt::Display for MigrationReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            tf!(
                "migración SearOCR: {imported} capturas importadas ({skipped} ya estaban), {linked} asociadas, {orphans} huérfanas",
                imported = self.imported,
                skipped = self.skipped,
                linked = self.linked,
                orphans = self.orphans
            )
        )?;
        if !self.episodes.is_empty() {
            write!(f, "{}", tf!("; episodios: {episodes}", episodes = self.episodes.join(", ")))?;
        }
        if let Some(config) = &self.config {
            write!(
                f,
                "{}",
                tf!(
                    "; configuración: {styles} estilos de diálogo, episodio /{episode}/",
                    styles = config.dialogue_styles.len(),
                    episode = config.episode_regex
                )
            )?;
            if let Some(region) = config.dialogue_region {
                write!(
                    f,
                    "{}",
                    tf!(
                        ", región de diálogo {x},{y} {w}×{h}",
                        x = region.x,
                        y = region.y,
                        w = region.w,
                        h = region.h
                    )
                )?;
            }
            if !config.gemini_model.is_empty() {
                write!(f, "{}", tf!(", modelo Gemini {model}", model = config.gemini_model))?;
            }
        }
        if self.key_found {
            if self.key_stored {
                write!(f, "{}", t!("; clave de Gemini guardada en el almacén de Windows"))?;
            } else {
                write!(f, "{}", t!("; clave de Gemini encontrada (no guardada)"))?;
            }
        }
        if !self.errors.is_empty() {
            write!(f, "{}", tf!("; {count} archivos con error", count = self.errors.len()))?;
        }
        Ok(())
    }
}

/// Migrates SearOCR data to the permanent gallery (by copy) and, if
/// `store_key`, saves the Gemini key in the credential store.
pub fn migrate(
    root: &Path,
    gallery: &mut Gallery,
    store_key: bool,
) -> Result<MigrationReport, String> {
    migrate_with_secret_name(root, gallery, store_key, GEMINI_SECRET)
}

/// Same as [`migrate`] with an explicit credential name (tests).
pub fn migrate_with_secret_name(
    root: &Path,
    gallery: &mut Gallery,
    store_key: bool,
    secret_name: &str,
) -> Result<MigrationReport, String> {
    let data = discover(root)?;
    let mut report = MigrationReport {
        config: data.config.clone(),
        ..MigrationReport::default()
    };

    // Indexes by normalized path to link captures with lines/orphans.
    let mut linked: BTreeMap<String, DialogueEntry> = BTreeMap::new();
    for entry in &data.dialogues {
        linked.insert(normalize_path(&entry.image_path), entry.clone());
    }
    let mut orphan_meta: BTreeMap<String, OrphanEntry> = BTreeMap::new();
    for entry in &data.orphans {
        orphan_meta.insert(normalize_path(&entry.image_path), entry.clone());
    }

    // Sign captures by episode (the folder is the episode).
    let carteles = root.join("carteles");
    let mut episodes = BTreeMap::<String, ()>::new();
    let mut processed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    if carteles.is_dir() {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&carteles)
            .map_err(|e| tf!("SearOCR: {path}: {e}", path = carteles.display(), e = e))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let episode = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .map_err(|e| tf!("SearOCR: {path}: {e}", path = dir.display(), e = e))?
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|path| {
                    path.extension()
                        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("png"))
                        .unwrap_or(false)
                })
                .collect();
            files.sort();
            for file in files {
                episodes.insert(episode.clone(), ());
                processed.insert(normalize_path(&file.display().to_string()));
                import_capture(
                    &file,
                    &episode,
                    &linked,
                    &orphan_meta,
                    gallery,
                    &mut report,
                );
            }
        }
    }

    // Registered orphans whose image is outside carteles (or has
    // been lost): imported when the file exists.
    for orphan in &data.orphans {
        let path = PathBuf::from(&orphan.image_path);
        if processed.contains(&normalize_path(&orphan.image_path)) {
            continue;
        }
        if path.is_file() {
            episodes.insert(orphan.episode.clone(), ());
            import_capture(&path, &orphan.episode, &linked, &orphan_meta, gallery, &mut report);
        } else {
            report
                .errors
                .push(tf!("huérfana sin archivo: {path}", path = orphan.image_path));
        }
    }

    report.episodes = episodes.into_keys().collect();
    if let Some(config) = &data.config {
        report.key_found = !config.gemini_api_key.trim().is_empty();
        if store_key && report.key_found {
            snapcue_platform::secrets::store_secret(secret_name, config.gemini_api_key.trim())
                .map_err(|e| e.to_string())?;
            report.key_stored = true;
        }
    }
    Ok(report)
}

fn import_capture(
    file: &Path,
    episode: &str,
    linked: &BTreeMap<String, DialogueEntry>,
    orphan_meta: &BTreeMap<String, OrphanEntry>,
    gallery: &mut Gallery,
    report: &mut MigrationReport,
) {
    let origin = file.display().to_string();
    if gallery.has_origin(&origin) {
        report.skipped += 1;
        return;
    }
    let key = normalize_path(&origin);
    let (label, video_ms, orphan) = if let Some(entry) = linked.get(&key) {
        let episode = if entry.episode.is_empty() {
            episode.to_owned()
        } else {
            entry.episode.clone()
        };
        let label = tf!("SearOCR {episode} · {style} · {start}", episode = episode, style = entry.style, start = entry.start);
        (label, parse_ass_time(&entry.start), false)
    } else {
        let style = orphan_meta
            .get(&key)
            .map(|entry| entry.style.clone())
            .unwrap_or_else(|| style_from_name(file));
        let label = tf!("SearOCR {episode} · {style} (huérfana)", episode = episode, style = style);
        (label, None, true)
    };
    match gallery.import_png(file, label, video_ms, Some(episode.to_owned()), orphan) {
        Ok(entry) => {
            report.imported += 1;
            if entry.orphan {
                report.orphans += 1;
            } else {
                report.linked += 1;
            }
        }
        Err(message) => report.errors.push(message),
    }
}

/// Style inferred from the name `E4_0-05-02.96_Names.png` → `Names`.
fn style_from_name(file: &Path) -> String {
    let stem = file
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    stem.rsplit('_')
        .next()
        .filter(|part| !part.is_empty() && !part.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(t!("captura"))
        .to_owned()
}

/// Converts "0:05:02.96" (ASS format) to milliseconds.
pub fn parse_ass_time(text: &str) -> Option<u64> {
    let mut parts = text.trim().split(':');
    let hours: u64 = parts.next()?.trim().parse().ok()?;
    let minutes: u64 = parts.next()?.trim().parse().ok()?;
    let seconds: f64 = parts.next()?.trim().replace(',', ".").parse().ok()?;
    Some(hours * 3_600_000 + minutes * 60_000 + (seconds * 1000.0).round() as u64)
}

/// Normalizes a path for comparison (lowercase, `\` separators).
fn normalize_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|e| tf!("SearOCR: {path}: {e}", path = path.display(), e = e))
}

/// `snapcue --import-ocr-snap [path] [--with-key]`: migrates without opening a window and
/// returns the report.
pub fn import_cli(args: &[String]) -> Result<String, String> {
    let mut root: Option<PathBuf> = None;
    let mut store_key = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--import-ocr-snap" => {
                if let Some(next) = args.get(index + 1) {
                    if !next.starts_with("--") {
                        root = Some(PathBuf::from(next));
                        index += 1;
                    }
                }
            }
            "--with-key" => store_key = true,
            _ => {}
        }
        index += 1;
    }
    let root = root.unwrap_or_else(default_root);
    let mut gallery = Gallery::open_default()?;
    let report = migrate(&root, &mut gallery, store_key)?;
    Ok(tf!(
        "{report}\ncarteles leídos de: {root}\ngalería: {count} capturas en total",
        report = report,
        root = root.display(),
        count = gallery.entries().len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_ai::ppocr::ColorImage;
    use tempfile::TempDir;

    fn write_png(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("crear directorio");
        }
        let image = ColorImage::from_rgb8(2, 2, vec![90; 12]).expect("imagen");
        let buffer = image::RgbImage::from_raw(2, 2, image.rgb).expect("rgb");
        buffer.save(path).expect("guardar png");
    }

    fn fixture(root: &Path) -> Vec<PathBuf> {
        let e4 = root.join("carteles").join("E4");
        let e173 = root.join("carteles").join("E173");
        let linked_a = e4.join("E4_0-05-02.96_Names.png");
        let linked_b = e173.join("E173_0-17-07.46_Names.png");
        let orphan = e4.join("E4_sinlinea_085916_Names.png");
        let loose = e4.join("E4_0-01-00.00_Song.png");
        for path in [&linked_a, &linked_b, &orphan, &loose] {
            write_png(path);
        }
        std::fs::write(
            root.join("config.json"),
            format!(
                r#"{{
  "screenshot_hotkey": "ctrl+shift+t",
  "dialogue_styles": [
    {{"name": "Names", "hotkey": ".+6", "enabled": true, "capture_image": true}},
    {{"name": "Sign", "hotkey": "ctrl+shift+c", "enabled": true, "capture_image": false}}
  ],
  "dialogue_region": {{"x": 89, "y": 761, "w": 155, "h": 41}},
  "episode_regex": "E(\\d+)",
  "gemini_api_key": "clave-de-prueba",
  "gemini_model": "gemini-3.0-flash",
  "gemini_prompt": "prompt"
}}"#
            ),
        )
        .expect("config");
        std::fs::write(
            root.join("dialogues.json"),
            format!(
                r#"{{
  "E4": [
    {{"episode": "E4", "style": "Names", "start": "0:05:02.96", "end": "0:05:02.96",
      "image_path": {} }}
  ],
  "E173": [
    {{"episode": "E173", "style": "Names", "start": "0:17:07.46", "end": "0:17:07.46",
      "image_path": {} }}
  ]
}}"#,
                serde_json::to_string(&linked_a.display().to_string()).expect("json"),
                serde_json::to_string(&linked_b.display().to_string()).expect("json")
            ),
        )
        .expect("dialogues");
        std::fs::write(
            root.join("orphan_captures.json"),
            format!(
                r#"{{"orphans": [{{"episode": "E4", "style": "Names",
  "image_path": {}, "created": "2026-09-23T08:59:16", "raw_text": ""}}]}}"#,
                serde_json::to_string(&orphan.display().to_string()).expect("json")
            ),
        )
        .expect("orphans");
        vec![linked_a, linked_b, orphan, loose]
    }

    #[test]
    fn parse_ass_time_handles_hours_minutes_and_centiseconds() {
        assert_eq!(parse_ass_time("0:05:02.96"), Some(302_960));
        assert_eq!(parse_ass_time("1:00:00.00"), Some(3_600_000));
        assert_eq!(parse_ass_time("0:17:07.46"), Some(1_027_460));
        assert_eq!(parse_ass_time("mal"), None);
    }

    #[test]
    fn migrates_dialogues_orphans_and_carteles_by_copy() {
        let ocr = TempDir::new().expect("SearOCR temporal");
        let data = TempDir::new().expect("datos temporales");
        let files = fixture(ocr.path());
        let mut gallery = Gallery::open(data.path()).expect("galería");

        let report = migrate(ocr.path(), &mut gallery, false).expect("migrar");
        assert_eq!(report.imported, 4, "todas las capturas se copian");
        assert_eq!(report.linked, 2, "dos asociadas a líneas");
        assert_eq!(report.orphans, 2, "huérfana registrada y sin asociación");
        assert_eq!(report.episodes, vec!["E173".to_owned(), "E4".to_owned()]);
        assert!(report.key_found);
        assert!(!report.key_stored, "sin --with-key no se guarda la clave");
        let config = report.config.as_ref().expect("config leída");
        assert_eq!(config.dialogue_styles.len(), 2);
        assert_eq!(config.dialogue_region.map(|r| r.w), Some(155));

        // Linked captures keep their line time.
        let linked = gallery
            .entries()
            .iter()
            .find(|entry| entry.source.contains("0:05:02.96"))
            .expect("entrada asociada");
        assert_eq!(linked.video_ms, Some(302_960));
        assert_eq!(linked.episode.as_deref(), Some("E4"));
        assert!(!linked.orphan);
        assert_eq!(gallery.orphan_count(), 2);

        // The originals remain intact.
        for file in &files {
            assert!(file.is_file(), "original intacto: {}", file.display());
        }

        // Repeating the migration does not duplicate.
        let again = migrate(ocr.path(), &mut gallery, false).expect("remigrar");
        assert_eq!(again.imported, 0);
        assert_eq!(again.skipped, 4);
        assert_eq!(gallery.entries().len(), 4);
    }

    #[test]
    fn stores_the_gemini_key_in_the_windows_store_only_when_asked() {
        let ocr = TempDir::new().expect("SearOCR temporal");
        let data = TempDir::new().expect("datos temporales");
        fixture(ocr.path());
        let mut gallery = Gallery::open(data.path()).expect("galería");
        let secret = format!("snapcue/test-migrate-{}", std::process::id());

        let report =
            migrate_with_secret_name(ocr.path(), &mut gallery, true, &secret).expect("migrar");
        assert!(report.key_stored);
        let stored = snapcue_platform::secrets::read_secret(&secret).expect("leer credencial");
        assert_eq!(stored.as_deref(), Some("clave-de-prueba"));
        snapcue_platform::secrets::delete_secret(&secret).expect("borrar credencial");
    }
}
