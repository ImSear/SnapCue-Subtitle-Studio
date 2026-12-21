//! Interface typefaces: Segoe UI (text), Cascadia/Consolas (times and
//! code), Phosphor (vector icons) and a fallback CJK font.
//!
//! System fonts are read at run time (they are not redistributed);
//! if any is missing, egui's fonts are used and it reports what is missing.

use eframe::egui;
use std::{path::Path, sync::Arc};

/// What could be loaded (to tell the user instead of failing silently).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontReport {
    pub ui_font: Option<&'static str>,
    pub mono_font: Option<&'static str>,
    pub cjk_font: Option<&'static str>,
    pub hangul_font: Option<&'static str>,
}

impl FontReport {
    /// Message for the status bar if CJK coverage is missing.
    pub fn warning(&self) -> Option<String> {
        if self.cjk_font.is_none() {
            Some(
                "Fuentes: no se encontró una fuente CJK del sistema; los caracteres chinos/japoneses \
                 se verán como cuadrados en la interfaz (el render del vídeo no se ve afectado)."
                    .to_owned(),
            )
        } else {
            None
        }
    }
}

const UI_FONTS: [(&str, &str); 2] = [
    (r"C:\Windows\Fonts\segoeui.ttf", "Segoe UI"),
    (r"C:\Windows\Fonts\SegUIVar.ttf", "Segoe UI Variable"),
];
/// Brand typeface family (Segoe UI bold if it exists; otherwise the proportional one).
pub const BRAND_FAMILY: &str = "snapcue";
const BRAND_FONTS: [(&str, &str); 1] = [(r"C:\Windows\Fonts\segoeuib.ttf", "Segoe UI Bold")];

/// Brand family used to draw the logo.
pub fn brand_family() -> egui::FontFamily {
    egui::FontFamily::Name(BRAND_FAMILY.into())
}

const MONO_FONTS: [(&str, &str); 3] = [
    (r"C:\Windows\Fonts\CascadiaMono.ttf", "Cascadia Mono"),
    (r"C:\Windows\Fonts\consola.ttf", "Consolas"),
    (r"C:\Windows\Fonts\lucon.ttf", "Lucida Console"),
];
const CJK_FONTS: [(&str, &str); 4] = [
    (r"C:\Windows\Fonts\msyh.ttc", "Microsoft YaHei"),
    (r"C:\Windows\Fonts\msyh.ttf", "Microsoft YaHei"),
    (r"C:\Windows\Fonts\simhei.ttf", "SimHei"),
    (r"C:\Windows\Fonts\simsun.ttc", "SimSun"),
];

fn first_available(candidates: &[(&'static str, &'static str)]) -> Option<(Vec<u8>, &'static str)> {
    candidates.iter().find_map(|(path, name)| {
        if !Path::new(path).is_file() {
            return None;
        }
        std::fs::read(path).ok().map(|bytes| (bytes, *name))
    })
}

fn add_font(
    fonts: &mut egui::FontDefinitions,
    key: &str,
    bytes: Vec<u8>,
    families: &[egui::FontFamily],
    front: bool,
) {
    fonts
        .font_data
        .insert(key.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
    for family in families {
        let list = fonts.families.entry(family.clone()).or_default();
        if front {
            list.insert(0, key.to_owned());
        } else {
            list.push(key.to_owned());
        }
    }
}

/// Installs the fonts and returns what was loaded.
pub fn install(ctx: &egui::Context) -> FontReport {
    let mut fonts = egui::FontDefinitions::default();
    let mut report = FontReport::default();

    if let Some((bytes, name)) = first_available(&UI_FONTS) {
        add_font(
            &mut fonts,
            "ui-text",
            bytes,
            &[egui::FontFamily::Proportional],
            true,
        );
        report.ui_font = Some(name);
    }
    if let Some((bytes, name)) = first_available(&MONO_FONTS) {
        add_font(
            &mut fonts,
            "ui-mono",
            bytes,
            &[egui::FontFamily::Monospace],
            true,
        );
        report.mono_font = Some(name);
    }

    // The brand family starts with the bold face (if it exists) and continues with the proportional one.
    let mut brand: Vec<String> = Vec::new();
    if let Some((bytes, _)) = first_available(&BRAND_FONTS) {
        fonts
            .font_data
            .insert("brand-bold".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        brand.push("brand-bold".to_owned());
    }
    // Phosphor icons: they are added as a fallback for the proportional family.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);

    let both = [egui::FontFamily::Proportional, egui::FontFamily::Monospace];
    if let Some((bytes, name)) = first_available(&CJK_FONTS) {
        add_font(&mut fonts, "cjk", bytes, &both, false);
        report.cjk_font = Some(name);
    }
    let proportional = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    brand.extend(proportional);
    fonts.families.insert(brand_family(), brand);
    ctx.set_fonts(fonts);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_cjk_font_produces_a_warning() {
        let report = FontReport::default();
        assert!(report.warning().is_some());
        let ok = FontReport {
            cjk_font: Some("Microsoft YaHei"),
            ..FontReport::default()
        };
        assert!(ok.warning().is_none());
    }

    #[test]
    fn install_does_not_panic_and_reports_what_it_found() {
        let ctx = egui::Context::default();
        let report = install(&ctx);
        // On Windows at least Segoe UI must exist; on other systems it is None.
        if cfg!(windows) {
            assert!(report.ui_font.is_some(), "{report:?}");
        }
    }
}
