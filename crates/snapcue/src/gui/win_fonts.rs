//! Part of the main window: fonts window.

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SnapCueApp {
    /// Fonts panel (phase 3): audit of the fonts used or missing in the
    /// document, collector that copies them to a folder, and libass provider selector.
    pub(super) fn fonts_tab(&mut self, ui: &mut egui::Ui) {
        let doc_rev = self.core.document().map(|_| super::doc_stamp(self.core.doc_key()));
        if self.font_audit.is_none() || self.font_audit_rev != doc_rev {
            self.font_audit = self.core.audit_fonts().ok();
            self.font_audit_rev = doc_rev;
            self.glyph_report = None;
        }
        ui.small(t!("Comprueba los permisos de redistribución antes de compartir las fuentes."));
        if ui.button(t!("Comprobar glifos del guion")).clicked() && let Some(doc)=self.core.document() {
            self.glyph_report=Some(crate::core::review::font_coverage(doc).unwrap_or_else(|e|vec![e.to_string()]));
        }
        if let Some(messages)=&self.glyph_report {
            if messages.is_empty(){ui.label(t!("Sin glifos ausentes en los archivos analizados."));}
            for message in messages{ui.label(message);}
        }
        let mut refresh_audit = false;
        let mut collect_fonts = false;
        let mut apply_provider: Option<(FontProvider, Option<PathBuf>)> = None;
        let mut pick_fonts_dir = false;
        let mut clear_fonts_dir = false;
        let current_provider = self.core.font_provider;
        let current_fonts_dir = self.core.fonts_dir.clone();
        let has_document = self.core.has_project();

        let tokens = theme::current(ui.ctx());
        widgets::section_header(ui, t!("Proveedor de renderizado (libass)"));
        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (provider, label) in [
                    (FontProvider::Auto, "Auto (DirectWrite)"),
                    (FontProvider::DirectWrite, "DirectWrite"),
                    (FontProvider::Fontconfig, "Fontconfig"),
                ] {
                    if widgets::chip(ui, label, current_provider == provider).clicked()
                        && current_provider != provider
                    {
                        apply_provider = Some((provider, current_fonts_dir.clone()));
                    }
                }
            });
            ui.add_space(theme::space::SM);
            widgets::field_label(ui, t!("Carpeta extra (Fontconfig)"));
            let dir_label = current_fonts_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| t!("(ninguna)").to_owned());
            ui.label(
                egui::RichText::new(truncate(&dir_label, 56))
                    .monospace()
                    .size(12.5),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(format!("{}  {}", icon::FOLDER_OPEN, t!("Elegir carpeta…")))
                    .on_hover_text(t!("Añade un directorio de fuentes al proveedor de libass"))
                    .clicked()
                {
                    pick_fonts_dir = true;
                }
                if current_fonts_dir.is_some() && ui.button(t!("Limpiar")).clicked() {
                    clear_fonts_dir = true;
                }
            });
        });

        widgets::section_header(ui, t!("Auditoría de fuentes ([V4+ Styles])"));
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(format!("{}  {}", icon::ARROWS_CLOCKWISE, t!("Actualizar")))
                .clicked()
            {
                refresh_audit = true;
            }
            if ui
                .add_enabled(
                    has_document,
                    egui::Button::new(format!("{}  {}", icon::DOWNLOAD_SIMPLE, t!("Recolectar a carpeta…"))),
                )
                .on_hover_text(
                    t!("Copia una sola vez los archivos .ttf/.otf de las fuentes usadas por el ASS"),
                )
                .clicked()
            {
                collect_fonts = true;
            }
        });
        if let Some(msg) = &self.font_collect_message {
            ui.label(
                egui::RichText::new(msg.as_str())
                    .size(12.5)
                    .color(tokens.text_weak),
            );
        }
        ui.add_space(theme::space::SM);
        match &self.font_audit {
            None => {
                widgets::empty_state(
                    ui,
                    icon::TEXT_AA,
                    t!("Sin catálogo"),
                    t!("No se pudo leer el catálogo de fuentes del registro de Windows."),
                );
            }
            Some(report) => {
                ui.horizontal_wrapped(|ui| {
                    widgets::badge(
                        ui,
                        &tf!("{count} instaladas", count = report.installed_total),
                        tokens.text_weak,
                    );
                    widgets::badge(
                        ui,
                        &tf!("{count} solicitadas", count = report.entries.len()),
                        tokens.info,
                    );
                    if report.missing_count > 0 {
                        widgets::badge(
                            ui,
                            &tf!("{count} faltantes", count = report.missing_count),
                            tokens.error,
                        );
                    } else if !report.entries.is_empty() {
                        widgets::badge(ui, t!("todas disponibles"), tokens.success);
                    }
                });
                ui.add_space(theme::space::SM);
                if report.entries.is_empty() {
                    ui.label(
                        egui::RichText::new(t!("El documento no declara estilos con Fontname."))
                            .color(tokens.text_weak),
                    );
                }
                for entry in &report.entries {
                    let variant = match (entry.bold, entry.italic) {
                        (false, false) => "Regular",
                        (true, false) => "Bold",
                        (false, true) => "Italic",
                        (true, true) => "Bold Italic",
                    };
                    widgets::card(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let (glyph, color) = if entry.installed_file.is_some() {
                                (icon::CHECK_CIRCLE, tokens.success)
                            } else {
                                (icon::WARNING_OCTAGON, tokens.error)
                            };
                            ui.label(egui::RichText::new(glyph).color(color));
                            ui.label(egui::RichText::new(&entry.family).strong());
                            widgets::badge(ui, variant, tokens.text_weak);
                            if entry.variant_substituted { widgets::badge(ui, t!("Variante sustituida"), tokens.warning); }
                        });
                        match &entry.installed_file {
                            Some(file) => {
                                let name = file
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| file.display().to_string());
                                ui.label(
                                    egui::RichText::new(tf!("Instalada · {name}", name = name))
                                        .size(12.5)
                                        .color(tokens.text_weak),
                                )
                                .on_hover_text(file.display().to_string());
                            }
                            None => {
                                ui.label(
                                    egui::RichText::new(
                                        t!("Falta en Windows: se sustituirá por otra fuente"),
                                    )
                                    .size(12.5)
                                    .color(tokens.error),
                                );
                            }
                        }
                    });
                    ui.add_space(theme::space::XS);
                }
            }
        }

        if refresh_audit {
            self.font_audit = self.core.audit_fonts().ok();
            self.font_audit_rev = self.core.document().map(|_| super::doc_stamp(self.core.doc_key()));
        }
        if pick_fonts_dir {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title(t!("Carpeta de fuentes para libass"))
                .pick_folder()
            {
                apply_provider = Some((current_provider, Some(folder)));
            }
        }
        if clear_fonts_dir {
            apply_provider = Some((current_provider, None));
        }
        if let Some((provider, dir)) = apply_provider {
            if let Err(e) = self.core.set_font_provider(provider, dir) {
                self.core.error = Some(tf!("Proveedor de fuentes libass:\n{e}", e = e));
            }
        }
        if collect_fonts {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title(t!("Seleccionar carpeta donde recolectar las fuentes usadas"))
                .pick_folder()
            {
                match self.core.collect_fonts_to(&folder) {
                    Ok(copied) => {
                        self.font_collect_message = Some(tf!(
                            "Copiados {count} archivo(s) de fuentes en {folder}",
                            count = copied.len(),
                            folder = folder.display()
                        ));
                    }
                    Err(e) => {
                        self.font_collect_message = Some(tf!("Error: {e}", e = e));
                    }
                }
            }
        }
    }
}
