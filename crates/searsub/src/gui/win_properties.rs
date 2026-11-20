//! Part of the main window: project properties (data deduced from the script and the video).

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SearSubApp {
    /// Opens "Project properties" with the data at that moment.
    pub(super) fn open_properties(&mut self) {
        self.properties = self.core.project_info();
        self.properties_open = self.properties.is_some();
    }

    pub(super) fn properties_window(&mut self, ctx: &egui::Context) {
        if !self.properties_open {
            return;
        }
        let Some(info) = self.properties.clone() else {
            self.properties_open = false;
            return;
        };
        let tokens = theme::current(ctx);
        let mut close = false;
        let mut refresh = false;
        let response = widgets::modal(
            ctx,
            "dialog-properties",
            icon::INFO,
            t!("Propiedades del proyecto"),
            tokens.accent,
            520.0,
            |ui| {
                let row = |ui: &mut egui::Ui, label: &str, value: String| {
                    ui.horizontal_top(|ui| {
                        ui.add_sized(
                            [120.0, 18.0],
                            egui::Label::new(egui::RichText::new(label).color(tokens.text_weak)),
                        );
                        ui.add(egui::Label::new(value).wrap());
                    });
                };
                widgets::section_header(ui, t!("Guion"));
                widgets::card(ui, |ui| {
                    row(ui, t!("Nombre"), info.title.clone());
                    row(
                        ui,
                        t!("Archivo"),
                        info.path.as_ref().map_or(t!("Sin guardar").to_owned(), |p| p.display().to_string()),
                    );
                    row(ui, t!("Líneas"), tf!("{lines} · {styles} estilo(s)", lines = info.lines, styles = info.styles));
                    row(ui, t!("Hasta"), info.script_end.ass());
                    row(
                        ui,
                        t!("Resolución"),
                        info.script_size.map_or(t!("Sin declarar").to_owned(), |(w, h)| format!("{w} × {h}")),
                    );
                    if let Some(matrix) = info.color_matrix {
                        row(ui, t!("Matriz de color"), matrix.to_owned());
                    }
                });
                widgets::section_header(ui, t!("Vídeo"));
                widgets::card(ui, |ui| match &info.video {
                    Some(video) => {
                        row(ui, t!("Archivo"), video.path.display().to_string());
                        row(ui, t!("Tamaño"), format!("{} × {} · {:.2} fps", video.size.0, video.size.1, video.fps));
                        row(ui, t!("Duración"), video.duration.ass());
                        row(ui, "Audio", tf!("{count} pista(s)", count = video.audio_tracks));
                        if let Some(hdr) = video.hdr {
                            row(ui, "HDR", hdr.to_owned());
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new(t!("No hay vídeo abierto.")).color(tokens.text_weak));
                    }
                });
                widgets::section_header(ui, t!("Fuentes"));
                widgets::card(ui, |ui| {
                    row(
                        ui,
                        t!("Usadas"),
                        if info.fonts_used.is_empty() { t!("Ninguna").to_owned() } else { info.fonts_used.join(", ") },
                    );
                    if info.fonts_missing.is_empty() {
                        row(ui, t!("Faltan"), t!("Ninguna").to_owned());
                    } else {
                        ui.horizontal_top(|ui| {
                            ui.add_sized([120.0, 18.0], egui::Label::new(egui::RichText::new(t!("Faltan")).color(tokens.text_weak)));
                            ui.add(egui::Label::new(egui::RichText::new(info.fonts_missing.join(", ")).color(tokens.warning)).wrap());
                        });
                    }
                });
                ui.add_space(theme::space::MD);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t!("Estos datos se calculan al abrir; no se guardan en el archivo."))
                            .size(12.0)
                            .color(tokens.text_weak),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::primary_button(ui, t!("Cerrar")).clicked() {
                            close = true;
                        }
                        if ui.button(t!("Actualizar")).clicked() {
                            refresh = true;
                        }
                    });
                });
            },
        );
        if refresh {
            self.properties = self.core.project_info();
        }
        if close || response.should_close() {
            self.properties_open = false;
            self.properties = None;
        }
    }
}
