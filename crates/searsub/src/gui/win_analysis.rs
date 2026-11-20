//! Part of the main window: analysis window.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

impl SearSubApp {
    pub(super) fn spectrum_tab(&mut self, ui: &mut egui::Ui) {
        let position = self
            .core
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default();
        let spectrum = self.core.spectrum(position, 1024);
        let tokens = theme::current(ui.ctx());
        widgets::field_label(ui, t!("Espectro FFT (1024) en la posición del vídeo"));
        ui.add_space(theme::space::SM);
        let Some(bins) = spectrum else {
            widgets::empty_state(
                ui,
                icon::CHART_BAR,
                t!("Sin audio analizado"),
                t!("Abre un vídeo con pista de audio para ver su espectro."),
            );
            return;
        };
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 220.0),
            egui::Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            egui::CornerRadius::same(tokens.radius),
            tokens.wave_bg,
            egui::Stroke::new(1.0_f32, tokens.border),
            egui::StrokeKind::Inside,
        );
        // Only the useful half of the spectrum (up to Nyquist), on a square-root scale.
        let max = bins.iter().cloned().fold(0.0f32, f32::max).max(1e-6);
        let count = bins.len().max(1);
        let step = (rect.width() - 8.0) / count as f32;
        for (index, value) in bins.iter().enumerate() {
            let height = (value / max).sqrt().clamp(0.0, 1.0) * (rect.height() - 8.0);
            let x = rect.left() + 4.0 + index as f32 * step;
            painter.line_segment(
                [
                    egui::pos2(x, rect.bottom() - 4.0),
                    egui::pos2(x, rect.bottom() - 4.0 - height),
                ],
                egui::Stroke::new(step.max(1.0), tokens.wave_fg),
            );
        }
    }

    /// Timecodes panel (v1/v2): PTS substitution, export and jumps
    /// to keyframes/limits.
    pub(super) fn timecodes_tab(&mut self, ui: &mut egui::Ui) {
        let summary = self.core.timecodes_summary();
        if self.timecodes_fps.is_empty() {
            if let Some(fps) = summary.as_ref().and_then(|summary| summary.fps) {
                self.timecodes_fps = format!("{fps:.3}");
            }
        }
        let (mut load, mut clear, mut export_v2, mut export_v1) = (false, false, false, false);
        let (mut keyframe, mut boundary) = (None, None);
        (|ui: &mut egui::Ui| {
            let Some(summary) = &summary else {
                widgets::empty_state(
                    ui,
                    icon::CLOCK,
                    t!("Sin vídeo"),
                    t!("Abre un vídeo para ver, sustituir y exportar sus timecodes."),
                );
                return;
            };
            widgets::section_header(ui, t!("Resumen"));
            widgets::card(ui, |ui| {
                egui::Grid::new("timecodes_grid")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(t!("Fotogramas:"));
                        ui.monospace(summary.frames.to_string());
                        ui.end_row();
                        ui.label(t!("Velocidad:"));
                        let speed = match (summary.vfr, summary.fps) {
                            (true, Some(fps)) => tf!("VFR (~{fps:.3} fps de media)", fps = fps),
                            (true, None) => "VFR".to_owned(),
                            (false, Some(fps)) => format!("CFR {fps:.3} fps"),
                            (false, None) => "—".to_owned(),
                        };
                        ui.monospace(speed);
                        ui.end_row();
                        ui.label(t!("Primer/último PTS:"));
                        let first = summary
                            .first
                            .map(|time| time.ass())
                            .unwrap_or_else(|| "—".to_owned());
                        let last = summary
                            .last
                            .map(|time| time.ass())
                            .unwrap_or_else(|| "—".to_owned());
                        ui.monospace(format!("{first}  →  {last}"));
                        ui.end_row();
                        ui.label(t!("Sustitución:"));
                        ui.monospace(if summary.override_active {
                            t!("activa (fichero cargado)")
                        } else {
                            t!("no (PTS del archivo)")
                        });
                        ui.end_row();
                    });
            });
            widgets::section_header(ui, t!("Sustituir y exportar"));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(t!("Cargar timecodes…"))
                    .on_hover_text(t!("Sustituye los PTS por un fichero de tiempos v1/v2"))
                    .clicked()
                {
                    load = true;
                }
                if ui
                    .add_enabled(
                        summary.override_active,
                        egui::Button::new(t!("Restaurar del archivo")),
                    )
                    .on_hover_text(t!("Vuelve a los PTS originales del vídeo"))
                    .clicked()
                {
                    clear = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(t!("Guardar v2…"))
                    .on_hover_text(t!("Un PTS por fotograma, en milisegundos"))
                    .clicked()
                {
                    export_v2 = true;
                }
                let fps_ok = self
                    .timecodes_fps
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|fps| fps.is_finite() && fps > 0.0);
                if ui
                    .add_enabled(fps_ok, egui::Button::new(t!("Guardar v1 (CFR)…")))
                    .on_hover_text(t!("Assume <fps>: velocidad constante para todo el vídeo"))
                    .clicked()
                {
                    export_v1 = true;
                }
                ui.label(t!("fps:"));
                ui.add(egui::TextEdit::singleline(&mut self.timecodes_fps).desired_width(70.0));
            });
            widgets::section_header(ui, t!("Navegar"));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(tf!("{icon} keyframe", icon = icon::SKIP_BACK))
                    .on_hover_text("Shift+←")
                    .clicked()
                {
                    keyframe = Some(false);
                }
                if ui
                    .button(tf!("keyframe {icon}", icon = icon::SKIP_FORWARD))
                    .on_hover_text("Shift+→")
                    .clicked()
                {
                    keyframe = Some(true);
                }
                if ui
                    .button(tf!("{icon} límite", icon = icon::CARET_LEFT))
                    .on_hover_text("Ctrl+←")
                    .clicked()
                {
                    boundary = Some(false);
                }
                if ui
                    .button(tf!("límite {icon}", icon = icon::CARET_RIGHT))
                    .on_hover_text("Ctrl+→")
                    .clicked()
                {
                    boundary = Some(true);
                }
            });
        })(ui);
        if load {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Timecodes", &["txt", "tc"])
                .set_title(t!("Cargar timecodes (v1/v2)"))
                .pick_file()
            {
                match self.core.load_timecodes(&path) {
                    Ok(frames) => {
                        self.core.status = tf!(
                            "Timecodes sustituidos: {frames} fotogramas de {path}",
                            frames = frames,
                            path = path.display()
                        );
                    }
                    Err(e) => self.core.error = Some(tf!("Timecodes: {e}", e = e)),
                }
            }
        }
        if clear {
            self.core.clear_timecodes();
            self.core.say(
                StatusKind::Success,
                t!("Timecodes originales del archivo restaurados"),
            );
        }
        if export_v2 || export_v1 {
            let fps = if export_v1 {
                self.timecodes_fps.trim().parse::<f64>().ok()
            } else {
                None
            };
            let name = if export_v1 { "v1 (CFR)" } else { "v2" };
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Timecodes", &["txt", "tc"])
                .set_file_name("timecodes.txt")
                .set_title(tf!("Guardar timecodes {name}", name = name))
                .save_file()
            {
                match self.core.export_timecodes(&path, fps) {
                    Ok(()) => {
                        self.core.status = tf!(
                            "Timecodes {name} guardados en {path}",
                            name = name,
                            path = path.display()
                        );
                    }
                    Err(e) => self.core.error = Some(tf!("Timecodes: {e}", e = e)),
                }
            }
        }
        if let Some(forward) = keyframe {
            if let Err(e) = self.core.go_to_keyframe(forward) {
                self.core.status = e.to_string();
            }
        }
        if let Some(forward) = boundary {
            if let Err(e) = self.core.go_to_boundary(forward) {
                self.core.status = e.to_string();
            }
        }
    }
}
