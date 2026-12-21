//! System fonts on Windows: real catalog from the registry
//! (`HKLM`/`HKCU\...\Fonts`), fonts used by document styles,
//! missing-font detection and collection by copying.
//!
//! The font picker and the font collector of the interface consume this;
//! the native part lives here.
//!
//! Mapping: the registry lists each face as
//! `"Arial Bold Italic (TrueType)" -> "arialbi.ttf"`. The suffixes
//! ` (TrueType)`/` (OpenType)` and the `Bold`/`Italic`/`Oblique` tokens are stripped
//! from the family (the rest are part of the real name: "Arial Narrow", "Segoe UI
//! Semibold"). Entries with several families separated by `&` produce one
//! face per family.

use snapcue_contracts::{error, tf, Document, Result};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, WIN32_ERROR},
        System::Registry::{
            RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
            HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
        },
    },
};

/// Installed font face.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub file: PathBuf,
}

/// Font requested by a document style.
#[derive(Debug, Clone, PartialEq)]
pub struct FontRequest {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
}

/// System font directory (`%SystemRoot%\Fonts`).
pub fn fonts_dir() -> PathBuf {
    let root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string());
    Path::new(&root).join("Fonts")
}

/// Installed fonts (machine and user registry), only existing
/// files, sorted by family.
pub fn installed_fonts() -> Result<Vec<FontFace>> {
    let dir = fonts_dir();
    let mut faces = Vec::new();
    read_font_key(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts",
        &dir,
        &mut faces,
    )?;
    read_font_key(
        HKEY_CURRENT_USER,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts",
        &dir,
        &mut faces,
    )?;
    faces.retain(|face| face.file.is_file());
    faces.sort_by(|a, b| {
        a.family
            .to_lowercase()
            .cmp(&b.family.to_lowercase())
            .then_with(|| a.bold.cmp(&b.bold))
            .then_with(|| a.italic.cmp(&b.italic))
    });
    faces.dedup_by(|a, b| a.family == b.family && a.bold == b.bold && a.italic == b.italic);
    Ok(faces)
}

/// Finds a face: first the exact variant, then any variant of the
/// family (the renderer synthesizes bold/italic if needed).
pub fn find_font<'a>(
    fonts: &'a [FontFace],
    family: &str,
    bold: bool,
    italic: bool,
) -> Option<&'a FontFace> {
    let wanted = family.trim().to_lowercase();
    fonts
        .iter()
        .find(|face| {
            face.family.to_lowercase() == wanted && face.bold == bold && face.italic == italic
        })
        .or_else(|| fonts.iter().find(|face| face.family.to_lowercase() == wanted))
}

/// Fonts requested by the document styles (`[V4+ Styles]` section),
/// without duplicates and in order of appearance.
pub fn style_fonts(document: &Document) -> Vec<FontRequest> {
    let mut requests: Vec<FontRequest> = Vec::new();
    for section in &document.sections {
        if !section.name.to_lowercase().contains("style") {
            continue;
        }
        let mut format: Option<Vec<String>> = None;
        for line in &section.lines {
            if let Some(rest) = line.strip_prefix("Format:") {
                format = Some(rest.split(',').map(|c| c.trim().to_string()).collect());
            } else if let Some(rest) = line.strip_prefix("Style:") {
                let Some(format) = &format else { continue };
                let values: Vec<&str> = rest.split(',').map(str::trim).collect();
                let column = |name: &str| {
                    format
                        .iter()
                        .position(|c| c.eq_ignore_ascii_case(name))
                        .and_then(|i| values.get(i))
                        .copied()
                        .unwrap_or("")
                };
                let family = column("Fontname");
                if family.is_empty() {
                    continue;
                }
                let request = FontRequest {
                    family: family.to_string(),
                    bold: !matches!(column("Bold"), "" | "0"),
                    italic: !matches!(column("Italic"), "" | "0"),
                };
                if !requests.contains(&request) {
                    requests.push(request);
                }
            }
        }
    }
    requests
}

/// Test glyph coverage across all faces of a font collection. This does not
/// predict the font a renderer might choose as a fallback.
pub fn missing_glyphs(path: &Path, characters: &std::collections::BTreeSet<char>) -> Result<Vec<char>> {
    let bytes = std::fs::read(path).map_err(snapcue_contracts::error)?;
    let count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1);
    let faces:Vec<_> = (0..count.min(256)).filter_map(|i|ttf_parser::Face::parse(&bytes,i).ok()).collect();
    if faces.is_empty() { return Err(snapcue_contracts::error(snapcue_contracts::t!("No se pudo leer la fuente."))) }
    Ok(characters.iter().copied().filter(|&c|!c.is_control() && !c.is_whitespace() &&
        !faces.iter().any(|f|f.glyph_index(c).is_some())).collect())
}

/// Document styles whose family is not installed.
pub fn missing_fonts(document: &Document) -> Result<Vec<FontRequest>> {
    let fonts = installed_fonts()?;
    Ok(style_fonts(document)
        .into_iter()
        .filter(|request| {
            find_font(&fonts, &request.family, request.bold, request.italic).is_none()
        })
        .collect())
}

/// Copies the files of the used fonts to `out_dir` (once each) and
/// returns the copied paths. Families with no installed file are skipped.
pub fn collect_fonts(document: &Document, out_dir: &Path) -> Result<Vec<PathBuf>> {
    let fonts = installed_fonts()?;
    std::fs::create_dir_all(out_dir)?;
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut copied = Vec::new();
    for request in style_fonts(document) {
        let Some(face) = find_font(&fonts, &request.family, request.bold, request.italic) else {
            continue;
        };
        if !seen.insert(face.file.clone()) {
            continue;
        }
        let name = face
            .file
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("fuente.ttf"));
        let dest = out_dir.join(name);
        std::fs::copy(&face.file, &dest)?;
        copied.push(dest);
    }
    Ok(copied)
}

fn read_font_key(root: HKEY, subkey: &str, fonts_dir: &Path, out: &mut Vec<FontFace>) -> Result<()> {
    let subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(subkey.as_ptr()), None, KEY_READ, &mut key) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    status
        .ok()
        .map_err(|e| error(tf!("fuentes: no se pudo abrir el registro: {e}", e = e)))?;
    let guard = KeyGuard(key);

    let mut index = 0u32;
    loop {
        let mut name = [0u16; 1024];
        let mut name_len = name.len() as u32;
        let mut data = [0u8; 4096];
        let mut data_len = data.len() as u32;
        let mut kind = 0u32;
        let status = unsafe {
            RegEnumValueW(
                guard.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != WIN32_ERROR(0) {
            return Err(error(tf!(
                "fuentes: error enumerando el registro: {status}",
                status = format!("{status:?}")
            )));
        }
        index += 1;
        if kind != REG_SZ.0 && kind != REG_EXPAND_SZ.0 {
            continue;
        }
        let registry_name = String::from_utf16_lossy(&name[..name_len as usize]);
        let units: &[u16] = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u16, data_len as usize / 2)
        };
        let path_text = String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if path_text.is_empty() {
            continue;
        }
        let file = resolve_font_path(fonts_dir, &path_text);
        out.extend(parse_font_value(&registry_name, &file));
    }
    Ok(())
}

struct KeyGuard(HKEY);
impl Drop for KeyGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn resolve_font_path(fonts_dir: &Path, value: &str) -> PathBuf {
    let candidate = Path::new(value);
    let absolute = candidate.is_absolute()
        || value
            .find(':')
            .is_some_and(|position| position == 1 && value.as_bytes()[0].is_ascii_alphabetic());
    if absolute {
        candidate.to_path_buf()
    } else {
        fonts_dir.join(value)
    }
}

/// `"Arial Bold Italic (TrueType)"` → `Arial` face(s) in bold+italic.
fn parse_font_value(registry_name: &str, file: &Path) -> Vec<FontFace> {
    let base = match registry_name.rfind(" (") {
        Some(position) => &registry_name[..position],
        None => registry_name,
    };
    let base = base.trim();
    if base.is_empty() {
        return Vec::new();
    }
    let mut bold = false;
    let mut italic = false;
    let mut family_tokens: Vec<&str> = Vec::new();
    for token in base.split_whitespace() {
        match token.to_ascii_lowercase().as_str() {
            "bold" => bold = true,
            "italic" | "oblique" => italic = true,
            _ => family_tokens.push(token),
        }
    }
    if family_tokens.is_empty() {
        return Vec::new();
    }
    let family = family_tokens.join(" ");
    family
        .split(" & ")
        .map(|each| FontFace {
            family: each.trim().to_string(),
            bold,
            italic,
            file: file.to_path_buf(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_registry_names_into_families() {
        let faces = parse_font_value("Arial (TrueType)", Path::new("arial.ttf"));
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].family, "Arial");
        assert!(!faces[0].bold && !faces[0].italic);

        let faces = parse_font_value("Arial Bold Italic (TrueType)", Path::new("arialbi.ttf"));
        assert_eq!(faces[0].family, "Arial");
        assert!(faces[0].bold && faces[0].italic);

        // Suffixes that are part of the real name are preserved.
        let faces = parse_font_value("Arial Narrow (TrueType)", Path::new("arialn.ttf"));
        assert_eq!(faces[0].family, "Arial Narrow");
        assert!(!faces[0].bold);

        let faces = parse_font_value("Segoe UI Semibold (TrueType)", Path::new("seguisb.ttf"));
        assert_eq!(faces[0].family, "Segoe UI Semibold");

        // Several families in one entry.
        let faces = parse_font_value(
            "MS Gothic & MS UI Gothic (TrueType)",
            Path::new("msgothic.ttc"),
        );
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].family, "MS Gothic");
        assert_eq!(faces[1].family, "MS UI Gothic");

        // Without a suffix it also works.
        let faces = parse_font_value("Candara Italic", Path::new("candara_i.ttf"));
        assert_eq!(faces[0].family, "Candara");
        assert!(faces[0].italic);
    }

    #[test]
    fn style_fonts_reads_v4_styles_columns() {
        let mut document = Document::default();
        if let Some(section) = document
            .sections
            .iter_mut()
            .find(|s| s.name.contains("Styles"))
        {
            section.lines.push(
                "Style: Fuerte,Arial,-1,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1"
                    .to_string(),
            );
            section.lines.push(
                "Style: Ausente,Fuente Inexistente XYZ,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,-1,0,0,100,100,0,0,1,2,1,2,20,20,30,1"
                    .to_string(),
            );
        }
        let requests = style_fonts(&document);
        assert_eq!(
            requests,
            vec![
                FontRequest {
                    family: "Arial".to_string(),
                    bold: false,
                    italic: false
                },
                FontRequest {
                    family: "Arial".to_string(),
                    bold: true,
                    italic: false
                },
                FontRequest {
                    family: "Fuente Inexistente XYZ".to_string(),
                    bold: false,
                    italic: true
                },
            ]
        );
    }
}
