//! Status bar: message with tone and icon, opening progress and video
//! and audio data.

use super::*;
use crate::{t, tf};
use egui_phosphor::regular as icon;

impl SnapCueApp {
    pub(super) fn status_bar(&mut self, ctx: &egui::Context) {
        let tone = self.status_tone();
        let tokens = theme::current(ctx);
        egui::TopBottomPanel::bottom("status")
            .exact_height(26.0)
            .frame(
                egui::Frame::new()
                    .fill(tokens.background)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::symmetric(10, 0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (glyph, color) = match tone {
                        StatusTone::Info => (icon::INFO, tokens.text_weak),
                        StatusTone::Success => (icon::CHECK_CIRCLE, tokens.success),
                        StatusTone::Warning => (icon::WARNING, tokens.warning),
                        StatusTone::Error => (icon::WARNING_OCTAGON, tokens.error),
                    };
                    ui.label(egui::RichText::new(glyph).color(color));
                    // The message is trimmed so it does not overlap the information on
                    // the right (position, frame, resolution, device).
                    let available = ui.available_width();
                    let max_chars = ((available - 520.0).max(160.0) / 7.0) as usize;
                    ui.label(
                        egui::RichText::new(truncate(&self.core.status, max_chars))
                            .size(12.5)
                            .color(theme::status_color(&tokens, tone)),
                    )
                    .on_hover_text(self.core.status.clone());
                    if self.core.is_opening() {
                        ui.spinner();
                        if let Some(progress) = self.core.opening_progress() {
                            let text = match self.core.opening_percent() {
                                Some(percent) => format!("{progress} {percent} %"),
                                None => progress.to_owned(),
                            };
                            ui.label(egui::RichText::new(text).size(12.5));
                        }
                        if ui
                            .small_button(t!("Cancelar"))
                            .on_hover_text(t!("Detener la apertura del vídeo"))
                            .clicked()
                        {
                            self.core.cancel_open_video();
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let small = |text: String| {
                            egui::RichText::new(text).size(12.0).color(tokens.text_weak)
                        };
                        let selected = self.core.selection.selected.len();
                        if selected > 1 {
                            ui.label(small(tf!("{selected} seleccionadas", selected = selected)));
                            ui.separator();
                        }
                        if let Some(video) = self.core.video.as_ref() {
                            let device = video
                                .audio_device()
                                .unwrap_or(t!("sin salida de audio"))
                                .to_owned();
                            ui.label(small(format!("{}  {device}", icon::SPEAKER_HIGH)));
                            ui.separator();
                            let decoder = video
                                .direct_label()
                                .map_or(String::new(), |label| format!(" · {label}"));
                            ui.label(small(format!(
                                "{}×{}{decoder}",
                                video.info().width,
                                video.info().height
                            )));
                        } else {
                            ui.label(small(t!("sin vídeo").to_owned()));
                        }
                    });
                });
            });
    }

    /// Tone of the status message according to its text (to color the bar).
    pub(super) fn status_tone(&self) -> StatusTone {
        match self.core.status_kind() {
            Some(StatusKind::Success) => return StatusTone::Success,
            Some(StatusKind::Warning) => return StatusTone::Warning,
            Some(StatusKind::Error) => return StatusTone::Error,
            Some(StatusKind::Info) => return StatusTone::Info,
            None => {}
        }
        // No explicit tone: it is inferred from the text (older messages).
        let status = self.core.status.to_lowercase();
        if status.contains(t!("error"))
            || status.contains(t!("no se pudo"))
            || status.contains(t!("falló"))
        {
            StatusTone::Error
        } else if status.contains(t!("aviso"))
            || status.contains(t!("cancelad"))
            || status.contains(t!("no se encontró"))
        {
            StatusTone::Warning
        } else if status.contains(t!("guardado"))
            || status.contains(t!("guardadas"))
            || status.contains(t!("insertad"))
            || status.contains(t!("recolectad"))
            || status.contains(t!("restaurad"))
            || status.contains(t!("aplicad"))
        {
            StatusTone::Success
        } else {
            StatusTone::Info
        }
    }
}
