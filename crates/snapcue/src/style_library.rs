//! Global style library: style catalogs saved
//! in `%APPDATA%\SnapCue\styles` that can be copied to and from any script
//! script. Each style stores the **resolution** it was made at, so that when it is copied to a
//! script with a different resolution it can be resampled.
//!
//! Format: one `<slug>.catalog.json` per catalog and a `defaults.json`. Atomic writes
//! (temporary file + rename); an unreadable file is set aside as `.bad` without losing anything.

use crate::{t, tf};
use snapcue_editor::{
    ConflictPolicy, ImportReport, ResampleOptions, StyleDef, default_style_format, import_styles, play_res, resample_style,
    style_format, styles_of,
};
use snapcue_contracts::{Document, Result, error};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Default resolution of new styles.
pub const DEFAULT_RESOLUTION: (u32, u32) = (1920, 1080);
/// Name of the catalog created the first time.
pub const FIRST_CATALOG: &str = "My styles";

/// A library style with the resolution it was made at.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryStyle {
    pub style: StyleDef,
    pub play_res: (u32, u32),
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredStyle {
    line: String,
    play_res: [u32; 2],
    #[serde(default)]
    note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogFile {
    version: u32,
    name: String,
    #[serde(default)]
    created_utc: String,
    #[serde(default)]
    updated_utc: String,
    styles: Vec<StoredStyle>,
}

/// Library settings: which styles go into new scripts, and at which resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Defaults {
    pub version: u32,
    /// Names (from the default catalog) that are copied into each new script.
    pub new_script_styles: Vec<String>,
    pub default_catalog: String,
    pub default_resolution: [u32; 2],
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            version: 1,
            new_script_styles: vec!["Default".to_owned()],
            default_catalog: FIRST_CATALOG.to_owned(),
            default_resolution: [DEFAULT_RESOLUTION.0, DEFAULT_RESOLUTION.1],
        }
    }
}

/// Summary of a catalog for lists.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogInfo {
    pub name: String,
    pub styles: usize,
}

#[derive(Debug, Clone)]
struct Catalog {
    name: String,
    created: String,
    updated: String,
    styles: Vec<LibraryStyle>,
}

/// Result of copying styles between a script and the library.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyReport {
    pub added: Vec<String>,
    pub overwritten: Vec<String>,
    pub skipped: Vec<String>,
    pub renamed: Vec<(String, String)>,
    /// If the style was resampled: source resolution.
    pub resampled_from: Option<(u32, u32)>,
}

impl From<ImportReport> for CopyReport {
    fn from(r: ImportReport) -> Self {
        Self { added: r.added, overwritten: r.overwritten, skipped: r.skipped, renamed: r.renamed, resampled_from: None }
    }
}

/// Library opened over a folder.
pub struct StyleLibrary {
    dir: PathBuf,
    catalogs: BTreeMap<String, Catalog>,
    defaults: Defaults,
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() { "catalog".to_owned() } else { slug }
}

/// UTC date and time `YYYY-MM-DDTHH:MM:SSZ`, without dependencies.
fn now_utc() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-day algorithm (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl StyleLibrary {
    /// Opens (and creates if needed) the library in `dir`.
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut library = Self { dir: dir.to_path_buf(), catalogs: BTreeMap::new(), defaults: Defaults::default() };
        for entry in std::fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if !file_name.ends_with(".catalog.json") {
                continue;
            }
            let slug = file_name.trim_end_matches(".catalog.json").to_owned();
            match std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<CatalogFile>(&t).ok()) {
                Some(file) => {
                    let format = default_style_format();
                    let styles = file
                        .styles
                        .iter()
                        .filter_map(|s| {
                            StyleDef::parse(&s.line, &format).ok().map(|style| LibraryStyle { style, play_res: (s.play_res[0], s.play_res[1]), note: s.note.clone() })
                        })
                        .collect();
                    library.catalogs.insert(slug, Catalog { name: file.name, created: file.created_utc, updated: file.updated_utc, styles });
                }
                None => {
                    // Unreadable: it is set aside so that it is not lost and does not block startup.
                    let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                }
            }
        }
        let defaults_path = dir.join("defaults.json");
        match std::fs::read_to_string(&defaults_path).ok().and_then(|t| serde_json::from_str::<Defaults>(&t).ok()) {
            Some(defaults) => library.defaults = defaults,
            None => {
                if defaults_path.exists() {
                    let _ = std::fs::rename(&defaults_path, defaults_path.with_extension("json.bad"));
                }
                library.save_defaults()?;
            }
        }
        if library.catalogs.is_empty() {
            library.create_catalog(FIRST_CATALOG)?;
            library.save_style(FIRST_CATALOG, StyleDef::default_style(), DEFAULT_RESOLUTION, ConflictPolicy::Overwrite)?;
            library.defaults.default_catalog = FIRST_CATALOG.to_owned();
            library.save_defaults()?;
        }
        Ok(library)
    }

    /// The user's library: `%APPDATA%\SnapCue\styles`.
    pub fn open_default() -> Result<Self> {
        Self::open(&snapcue_platform::paths::config_dir()?.join("styles"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn slug_of(&self, name: &str) -> Result<String> {
        self.catalogs
            .iter()
            .find(|(_, c)| c.name.eq_ignore_ascii_case(name.trim()))
            .map(|(slug, _)| slug.clone())
            .ok_or_else(|| error(tf!("El catálogo «{name}» no existe", name = name)))
    }

    fn save_catalog(&mut self, slug: &str) -> Result<()> {
        let catalog = self.catalogs.get_mut(slug).ok_or_else(|| error(t!("El catálogo no existe")))?;
        catalog.updated = now_utc();
        let format = default_style_format();
        let file = CatalogFile {
            version: 1,
            name: catalog.name.clone(),
            created_utc: catalog.created.clone(),
            updated_utc: catalog.updated.clone(),
            styles: catalog
                .styles
                .iter()
                .map(|s| StoredStyle { line: s.style.to_line(&format), play_res: [s.play_res.0, s.play_res.1], note: s.note.clone() })
                .collect(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(|e| error(e.to_string()))?;
        write_atomic(&self.dir.join(format!("{slug}.catalog.json")), &text)
    }

    fn save_defaults(&self) -> Result<()> {
        let text = serde_json::to_string_pretty(&self.defaults).map_err(|e| error(e.to_string()))?;
        write_atomic(&self.dir.join("defaults.json"), &text)
    }

    /// Catalogs in alphabetical order.
    pub fn catalogs(&self) -> Vec<CatalogInfo> {
        let mut out: Vec<CatalogInfo> = self.catalogs.values().map(|c| CatalogInfo { name: c.name.clone(), styles: c.styles.len() }).collect();
        out.sort_by_key(|c| c.name.to_lowercase());
        out
    }

    pub fn create_catalog(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(error(t!("El catálogo necesita un nombre")));
        }
        if self.slug_of(name).is_ok() {
            return Err(error(tf!("Ya existe un catálogo «{name}»", name = name)));
        }
        let base = slugify(name);
        let mut slug = base.clone();
        let mut n = 2;
        while self.catalogs.contains_key(&slug) {
            slug = format!("{base}-{n}");
            n += 1;
        }
        let now = now_utc();
        self.catalogs.insert(slug.clone(), Catalog { name: name.to_owned(), created: now.clone(), updated: now, styles: Vec::new() });
        self.save_catalog(&slug)
    }

    pub fn rename_catalog(&mut self, old: &str, new: &str) -> Result<()> {
        let slug = self.slug_of(old)?;
        let new = new.trim();
        if new.is_empty() {
            return Err(error(t!("El catálogo necesita un nombre")));
        }
        if !old.trim().eq_ignore_ascii_case(new) && self.slug_of(new).is_ok() {
            return Err(error(tf!("Ya existe un catálogo «{name}»", name = new)));
        }
        if let Some(c) = self.catalogs.get_mut(&slug) {
            c.name = new.to_owned();
        }
        if self.defaults.default_catalog.eq_ignore_ascii_case(old.trim()) {
            self.defaults.default_catalog = new.to_owned();
            self.save_defaults()?;
        }
        self.save_catalog(&slug)
    }

    pub fn delete_catalog(&mut self, name: &str) -> Result<()> {
        if self.catalogs.len() <= 1 {
            return Err(error(t!("Debe quedar al menos un catálogo")));
        }
        let slug = self.slug_of(name)?;
        self.catalogs.remove(&slug);
        let _ = std::fs::remove_file(self.dir.join(format!("{slug}.catalog.json")));
        if self.defaults.default_catalog.eq_ignore_ascii_case(name.trim()) {
            self.defaults.default_catalog = self.catalogs().first().map(|c| c.name.clone()).unwrap_or_default();
            self.save_defaults()?;
        }
        Ok(())
    }

    /// Copies a catalog under the name «X copy» (unique).
    pub fn duplicate_catalog(&mut self, name: &str) -> Result<String> {
        let slug = self.slug_of(name)?;
        let styles = self.catalogs[&slug].styles.clone();
        let source_name = self.catalogs[&slug].name.clone();
        let mut candidate = format!("{source_name} copy");
        let mut n = 2;
        while self.slug_of(&candidate).is_ok() {
            candidate = format!("{source_name} copy {n}");
            n += 1;
        }
        self.create_catalog(&candidate)?;
        let new_slug = self.slug_of(&candidate)?;
        self.catalogs.get_mut(&new_slug).expect("recién creado").styles = styles;
        self.save_catalog(&new_slug)?;
        Ok(candidate)
    }

    /// Styles of the catalog, in order.
    pub fn styles(&self, catalog: &str) -> Vec<LibraryStyle> {
        self.slug_of(catalog).ok().and_then(|s| self.catalogs.get(&s)).map(|c| c.styles.clone()).unwrap_or_default()
    }

    /// Saves a style in the catalog, applying the policy if the name already exists.
    /// Returns the name it was saved under (can be «X copy» with `Rename`), or `None` if it was skipped.
    pub fn save_style(&mut self, catalog: &str, style: StyleDef, play_res: (u32, u32), policy: ConflictPolicy) -> Result<Option<String>> {
        let slug = self.slug_of(catalog)?;
        let mut style = style;
        let entry = |style: StyleDef| LibraryStyle { style, play_res, note: String::new() };
        let c = self.catalogs.get_mut(&slug).expect("existe");
        let existing = c.styles.iter().position(|s| s.style.name.eq_ignore_ascii_case(&style.name));
        let result = match (existing, policy) {
            (None, _) => {
                c.styles.push(entry(style.clone()));
                Some(style.name)
            }
            (Some(_), ConflictPolicy::Skip) => None,
            (Some(i), ConflictPolicy::Overwrite) => {
                let note = c.styles[i].note.clone();
                c.styles[i] = LibraryStyle { note, ..entry(style.clone()) };
                Some(style.name)
            }
            (Some(_), ConflictPolicy::Rename) => {
                let base = style.name.clone();
                let mut candidate = format!("{base} copy");
                let mut n = 2;
                while c.styles.iter().any(|s| s.style.name.eq_ignore_ascii_case(&candidate)) {
                    candidate = format!("{base} copy {n}");
                    n += 1;
                }
                style.name = candidate.clone();
                c.styles.push(entry(style));
                Some(candidate)
            }
        };
        if result.is_some() {
            self.save_catalog(&slug)?;
        }
        Ok(result)
    }

    pub fn remove_style(&mut self, catalog: &str, name: &str) -> Result<()> {
        let slug = self.slug_of(catalog)?;
        let c = self.catalogs.get_mut(&slug).expect("existe");
        let before = c.styles.len();
        c.styles.retain(|s| !s.style.name.eq_ignore_ascii_case(name.trim()));
        if c.styles.len() == before {
            return Err(error(tf!("El estilo «{name}» no está en el catálogo", name = name)));
        }
        self.save_catalog(&slug)
    }

    pub fn move_style(&mut self, catalog: &str, name: &str, new_index: usize) -> Result<()> {
        let slug = self.slug_of(catalog)?;
        let c = self.catalogs.get_mut(&slug).expect("existe");
        let from = c
            .styles
            .iter()
            .position(|s| s.style.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| error(tf!("El estilo «{name}» no está en el catálogo", name = name)))?;
        let moved = c.styles.remove(from);
        c.styles.insert(new_index.min(c.styles.len()), moved);
        self.save_catalog(&slug)
    }

    pub fn rename_style(&mut self, catalog: &str, old: &str, new: &str) -> Result<()> {
        let slug = self.slug_of(catalog)?;
        let new = new.trim();
        if new.is_empty() || new.contains(',') {
            return Err(error(t!("Nombre de estilo inválido (vacío o con comas)")));
        }
        let c = self.catalogs.get_mut(&slug).expect("existe");
        if !old.trim().eq_ignore_ascii_case(new) && c.styles.iter().any(|s| s.style.name.eq_ignore_ascii_case(new)) {
            return Err(error(tf!("Ya existe un estilo «{name}»", name = new)));
        }
        let style = c
            .styles
            .iter_mut()
            .find(|s| s.style.name.eq_ignore_ascii_case(old.trim()))
            .ok_or_else(|| error(tf!("El estilo «{name}» no está en el catálogo", name = old)))?;
        style.style.name = new.to_owned();
        self.save_catalog(&slug)
    }

    /// Changes the note and the resolution of a style already saved.
    pub fn set_style_meta(&mut self, catalog: &str, name: &str, play_res: (u32, u32), note: &str) -> Result<()> {
        let slug = self.slug_of(catalog)?;
        let c = self.catalogs.get_mut(&slug).expect("existe");
        let style = c
            .styles
            .iter_mut()
            .find(|s| s.style.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| error(tf!("El estilo «{name}» no está en el catálogo", name = name)))?;
        style.play_res = play_res;
        style.note = note.to_owned();
        self.save_catalog(&slug)
    }

    /// Imports the styles of an `.ass` file (with the resolution from its `[Script Info]`).
    pub fn import_ass(&mut self, catalog: &str, ass_text: &str, policy: ConflictPolicy) -> Result<CopyReport> {
        let doc = snapcue_editor::parse_ass(ass_text)?;
        let res = play_res(&doc).unwrap_or(DEFAULT_RESOLUTION);
        let mut report = CopyReport::default();
        for style in styles_of(&doc) {
            let name = style.name.clone();
            match self.save_style(catalog, style, res, policy)? {
                None => report.skipped.push(name),
                Some(final_name) if final_name != name => report.renamed.push((name, final_name)),
                Some(final_name) => {
                    // With Overwrite, added is distinguished from replaced by the previous content.
                    report.added.push(final_name);
                }
            }
        }
        Ok(report)
    }

    /// Minimal `.ass` script with the catalog's styles (to export or open in another program).
    pub fn export_ass(&self, catalog: &str) -> String {
        let styles = self.styles(catalog);
        let res = styles.first().map(|s| s.play_res).unwrap_or(DEFAULT_RESOLUTION);
        let format = default_style_format();
        let mut out = format!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: {}\n",
            res.0,
            res.1,
            format.join(", ")
        );
        for s in &styles {
            out.push_str(&format!("Style: {}\n", s.style.to_line(&format)));
        }
        out.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
        out
    }

    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    pub fn set_defaults(&mut self, defaults: Defaults) -> Result<()> {
        self.defaults = defaults;
        self.save_defaults()
    }
}

/// Copies a library style to a script. With `resample` and different resolutions, it
/// resamples it (stretching) to the script's `PlayRes`.
pub fn copy_to_document(item: &LibraryStyle, doc: &mut Document, policy: ConflictPolicy, resample: bool) -> CopyReport {
    let target = play_res(doc);
    let mut style = item.style.clone();
    let mut resampled_from = None;
    if resample {
        if let Some(to) = target {
            if to != item.play_res && item.play_res.0 > 0 && item.play_res.1 > 0 {
                style = resample_style(&style, &ResampleOptions::new(item.play_res, to));
                resampled_from = Some(item.play_res);
            }
        }
    }
    let mut report: CopyReport = import_styles(doc, &[style], policy).into();
    report.resampled_from = resampled_from;
    report
}

/// Copies styles from a script (by name) to a catalog, storing the script's resolution.
pub fn copy_from_document(doc: &Document, names: &[String], lib: &mut StyleLibrary, catalog: &str, policy: ConflictPolicy) -> Result<CopyReport> {
    let res = play_res(doc).unwrap_or(DEFAULT_RESOLUTION);
    let mut report = CopyReport::default();
    for style in styles_of(doc) {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&style.name)) {
            continue;
        }
        let name = style.name.clone();
        let existed = lib.styles(catalog).iter().any(|s| s.style.name.eq_ignore_ascii_case(&name));
        match lib.save_style(catalog, style, res, policy)? {
            None => report.skipped.push(name),
            Some(final_name) if final_name != name => report.renamed.push((name, final_name)),
            Some(final_name) if existed => report.overwritten.push(final_name),
            Some(final_name) => report.added.push(final_name),
        }
    }
    Ok(report)
}

/// Puts the library's default styles into a new script (resampled to its resolution).
pub fn apply_new_script_defaults(doc: &mut Document, lib: &StyleLibrary) -> CopyReport {
    let mut total = CopyReport::default();
    let catalog = lib.defaults().default_catalog.clone();
    for name in &lib.defaults().new_script_styles {
        if let Some(item) = lib.styles(&catalog).into_iter().find(|s| s.style.name.eq_ignore_ascii_case(name)) {
            let r = copy_to_document(&item, doc, ConflictPolicy::Overwrite, true);
            total.added.extend(r.added);
            total.overwritten.extend(r.overwritten);
            total.resampled_from = total.resampled_from.or(r.resampled_from);
        }
    }
    let _ = style_format(doc);
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::AssSection;

    fn open() -> (tempfile::TempDir, StyleLibrary) {
        let dir = tempfile::tempdir().unwrap();
        let lib = StyleLibrary::open(dir.path()).unwrap();
        (dir, lib)
    }

    fn styled(name: &str, size: f32) -> StyleDef {
        StyleDef { name: name.into(), fontsize: size, ..StyleDef::default_style() }
    }

    fn doc_with(res: (u32, u32), styles: &[StyleDef]) -> Document {
        let format = default_style_format();
        let mut doc = Document::default();
        doc.sections = vec![
            AssSection { name: "Script Info".into(), lines: vec![format!("PlayResX: {}", res.0), format!("PlayResY: {}", res.1)] },
            AssSection {
                name: "V4+ Styles".into(),
                lines: std::iter::once(format!("Format: {}", format.join(", "))).chain(styles.iter().map(|s| format!("Style: {}", s.to_line(&format)))).collect(),
            },
        ];
        doc
    }

    #[test]
    fn first_run_creates_a_catalog_with_the_default_style_and_the_defaults_file() {
        let (dir, lib) = open();
        assert_eq!(lib.catalogs(), [CatalogInfo { name: FIRST_CATALOG.into(), styles: 1 }]);
        let styles = lib.styles(FIRST_CATALOG);
        assert_eq!((styles[0].style.name.as_str(), styles[0].play_res), ("Default", (1920, 1080)));
        assert_eq!(lib.defaults().new_script_styles, ["Default"]);
        assert!(dir.path().join("defaults.json").is_file());
        assert!(dir.path().join("my-styles.catalog.json").is_file());
    }

    #[test]
    fn everything_survives_closing_and_reopening() {
        let (dir, mut lib) = open();
        lib.save_style(FIRST_CATALOG, styled("Opening", 70.0), (1280, 720), ConflictPolicy::Skip).unwrap();
        lib.create_catalog("Cartel").unwrap();
        lib.set_style_meta(FIRST_CATALOG, "Opening", (1280, 720), "para el OP").unwrap();
        drop(lib);
        let again = StyleLibrary::open(dir.path()).unwrap();
        assert_eq!(again.catalogs().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Cartel", FIRST_CATALOG]);
        let opening = again.styles(FIRST_CATALOG).into_iter().find(|s| s.style.name == "Opening").unwrap();
        assert_eq!((opening.style.fontsize, opening.play_res, opening.note.as_str()), (70.0, (1280, 720), "para el OP"));
    }

    #[test]
    fn conflicts_follow_the_policy() {
        let (_d, mut lib) = open();
        assert_eq!(lib.save_style(FIRST_CATALOG, styled("Default", 99.0), (1920, 1080), ConflictPolicy::Skip).unwrap(), None);
        assert_eq!(lib.styles(FIRST_CATALOG)[0].style.fontsize, 48.0);
        assert_eq!(lib.save_style(FIRST_CATALOG, styled("default", 99.0), (1920, 1080), ConflictPolicy::Overwrite).unwrap(), Some("default".into()));
        assert_eq!(lib.styles(FIRST_CATALOG).len(), 1);
        assert_eq!(lib.styles(FIRST_CATALOG)[0].style.fontsize, 99.0);
        assert_eq!(lib.save_style(FIRST_CATALOG, styled("Default", 10.0), (1920, 1080), ConflictPolicy::Rename).unwrap(), Some("Default copy".into()));
        assert_eq!(lib.save_style(FIRST_CATALOG, styled("Default", 10.0), (1920, 1080), ConflictPolicy::Rename).unwrap(), Some("Default copy 2".into()));
        assert_eq!(lib.styles(FIRST_CATALOG).len(), 3);
    }

    #[test]
    fn styles_can_be_moved_renamed_and_removed() {
        let (_d, mut lib) = open();
        lib.save_style(FIRST_CATALOG, styled("B", 1.0), (1920, 1080), ConflictPolicy::Skip).unwrap();
        lib.save_style(FIRST_CATALOG, styled("C", 1.0), (1920, 1080), ConflictPolicy::Skip).unwrap();
        lib.move_style(FIRST_CATALOG, "C", 0).unwrap();
        let names = |lib: &StyleLibrary| lib.styles(FIRST_CATALOG).iter().map(|s| s.style.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&lib), ["C", "Default", "B"]);
        lib.rename_style(FIRST_CATALOG, "B", "Bonus").unwrap();
        assert!(lib.rename_style(FIRST_CATALOG, "Bonus", "default").is_err());
        assert!(lib.rename_style(FIRST_CATALOG, "Bonus", "a,b").is_err());
        lib.remove_style(FIRST_CATALOG, "C").unwrap();
        assert_eq!(names(&lib), ["Default", "Bonus"]);
        assert!(lib.remove_style(FIRST_CATALOG, "Nada").is_err());
    }

    #[test]
    fn catalogs_are_created_renamed_duplicated_and_deleted_with_care() {
        let (dir, mut lib) = open();
        lib.create_catalog("Carteles").unwrap();
        assert!(lib.create_catalog("carteles").is_err(), "sin distinguir mayúsculas");
        assert!(lib.create_catalog("  ").is_err());
        lib.save_style("Carteles", styled("Sign", 30.0), (1280, 720), ConflictPolicy::Skip).unwrap();
        assert_eq!(lib.duplicate_catalog("Carteles").unwrap(), "Carteles copy");
        assert_eq!(lib.styles("Carteles copy")[0].style.name, "Sign");
        lib.rename_catalog("Carteles copy", "Rótulos").unwrap();
        assert!(dir.path().join("carteles-copy.catalog.json").is_file(), "el archivo conserva su nombre interno");
        assert!(lib.rename_catalog("Rótulos", "carteles").is_err());
        // The default catalog follows its name.
        lib.rename_catalog(FIRST_CATALOG, "Principal").unwrap();
        assert_eq!(lib.defaults().default_catalog, "Principal");
        lib.delete_catalog("Rótulos").unwrap();
        lib.delete_catalog("Carteles").unwrap();
        assert!(lib.delete_catalog("Principal").is_err(), "debe quedar uno");
    }

    #[test]
    fn a_corrupt_catalog_is_set_aside_not_lost_and_does_not_block_opening() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut lib = StyleLibrary::open(dir.path()).unwrap();
            lib.create_catalog("Roto").unwrap();
        }
        std::fs::write(dir.path().join("roto.catalog.json"), "{ esto no es json").unwrap();
        std::fs::write(dir.path().join("defaults.json"), "tampoco").unwrap();
        let lib = StyleLibrary::open(dir.path()).unwrap();
        assert_eq!(lib.catalogs().len(), 1, "solo el catálogo sano");
        assert!(dir.path().join("roto.catalog.json.bad").is_file(), "el roto se conserva aparte");
        assert!(dir.path().join("defaults.json.bad").is_file());
        assert_eq!(lib.defaults().new_script_styles, ["Default"], "defaults regenerados");
    }

    #[test]
    fn copying_to_a_script_of_another_resolution_resamples_when_asked() {
        let (_d, mut lib) = open();
        lib.save_style(FIRST_CATALOG, StyleDef { margin_v: 20, ..styled("Opening", 40.0) }, (1280, 720), ConflictPolicy::Skip).unwrap();
        let item = lib.styles(FIRST_CATALOG).into_iter().find(|s| s.style.name == "Opening").unwrap();
        let mut hd = doc_with((1920, 1080), &[]);
        let report = copy_to_document(&item, &mut hd, ConflictPolicy::Skip, true);
        assert_eq!(report.added, ["Opening"]);
        assert_eq!(report.resampled_from, Some((1280, 720)));
        let copied = styles_of(&hd).remove(0);
        assert_eq!((copied.fontsize, copied.margin_v), (60.0, 30));
        // Without resampling, as is.
        let mut plain = doc_with((1920, 1080), &[]);
        let report = copy_to_document(&item, &mut plain, ConflictPolicy::Skip, false);
        assert_eq!(report.resampled_from, None);
        assert_eq!(styles_of(&plain)[0].fontsize, 40.0);
        // Same resolution: nothing to resample.
        let mut same = doc_with((1280, 720), &[]);
        assert_eq!(copy_to_document(&item, &mut same, ConflictPolicy::Skip, true).resampled_from, None);
        // Conflict with Skip: does not overwrite.
        assert_eq!(copy_to_document(&item, &mut hd, ConflictPolicy::Skip, true).skipped, ["Opening"]);
    }

    #[test]
    fn copying_from_a_script_stores_its_resolution() {
        let (_d, mut lib) = open();
        let doc = doc_with((1280, 720), &[styled("Titulo", 55.0), styled("Otro", 20.0)]);
        let report = copy_from_document(&doc, &["titulo".to_owned()], &mut lib, FIRST_CATALOG, ConflictPolicy::Skip).unwrap();
        assert_eq!(report.added, ["Titulo"]);
        let stored = lib.styles(FIRST_CATALOG).into_iter().find(|s| s.style.name == "Titulo").unwrap();
        assert_eq!(stored.play_res, (1280, 720));
        assert!(lib.styles(FIRST_CATALOG).iter().all(|s| s.style.name != "Otro"));
        let again = copy_from_document(&doc, &["Titulo".to_owned()], &mut lib, FIRST_CATALOG, ConflictPolicy::Overwrite).unwrap();
        assert_eq!(again.overwritten, ["Titulo"]);
    }

    #[test]
    fn exporting_and_importing_an_ass_round_trips_styles_and_resolution() {
        let (_d, mut lib) = open();
        lib.save_style(FIRST_CATALOG, styled("Sign", 33.0), (1920, 1080), ConflictPolicy::Skip).unwrap();
        let ass = lib.export_ass(FIRST_CATALOG);
        assert!(ass.contains("PlayResX: 1920") && ass.contains("Style: Sign,"));
        let (_d2, mut other) = open();
        other.create_catalog("Importados").unwrap();
        let report = other.import_ass("Importados", &ass, ConflictPolicy::Skip).unwrap();
        assert_eq!(report.added.len(), 2);
        let sign = other.styles("Importados").into_iter().find(|s| s.style.name == "Sign").unwrap();
        assert_eq!((sign.style.fontsize, sign.play_res), (33.0, (1920, 1080)));
        // A second import without changes skips everything.
        assert_eq!(other.import_ass("Importados", &ass, ConflictPolicy::Skip).unwrap().skipped.len(), 2);
    }

    #[test]
    fn new_scripts_get_the_default_styles_resampled_to_their_resolution() {
        let (_d, mut lib) = open();
        let mut defaults = lib.defaults().clone();
        defaults.new_script_styles = vec!["Default".into(), "Rotulo".into()];
        lib.set_defaults(defaults).unwrap();
        lib.save_style(FIRST_CATALOG, styled("Rotulo", 90.0), (1920, 1080), ConflictPolicy::Skip).unwrap();
        let mut doc = doc_with((1280, 720), &[styled("Default", 1.0)]);
        let report = apply_new_script_defaults(&mut doc, &lib);
        assert_eq!(report.resampled_from, Some((1920, 1080)));
        let styles = styles_of(&doc);
        assert_eq!(styles.len(), 2);
        let default = styles.iter().find(|s| s.name == "Default").unwrap();
        assert_eq!(default.fontsize, 32.0, "48 a 1080p → 32 a 720p");
        assert_eq!(styles.iter().find(|s| s.name == "Rotulo").unwrap().fontsize, 60.0);
    }

    #[test]
    fn timestamps_are_valid_utc() {
        let now = now_utc();
        assert_eq!(now.len(), 20);
        assert!(now.starts_with("20") && now.ends_with('Z') && now.contains('T'), "{now}");
        assert_eq!(slugify("Mis estilos"), "mis-estilos");
        assert_eq!(slugify("¡¡¡"), "catalog");
        assert_eq!(slugify("Rótulos 2"), "rótulos-2");
    }
}
