//! "Embedded subtitles": lists the subtitle tracks of the video (Matroska) and opens the
//! chosen one to edit it. It is offered on its own when opening a video that has no subtitles yet.

use crate::t;
use super::*;
use crate::mkv::SubCodec;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SnapCueApp {
    /// When opening a video with subtitle tracks it proposes choosing one: opening it if there are no subtitles, or replacing,
    /// adding or only opening the video if a script is already open.
    pub(super) fn offer_embedded_subtitles(&mut self) {
        let tracks = self.core.embedded_subs();
        if tracks.is_empty() {
            return;
        }
        // By default: the editable track marked as default, or the first editable one.
        self.embedded_choice = tracks
            .iter()
            .find(|t| t.editable() && t.default && !t.forced)
            .or_else(|| tracks.iter().find(|t| t.editable()))
            .map(|t| t.number);
        self.embedded_open = self.embedded_choice.is_some() || (snapcue_hwdec::HWDEC_AVAILABLE
            && tracks.iter().any(|t| matches!(t.codec_id.as_str(), "S_HDMV/PGS" | "S_VOBSUB")));
    }

    pub(super) fn embedded_window(&mut self, ctx: &egui::Context) {
        if !self.embedded_open {
            return;
        }
        let tokens = theme::current(ctx);
        let tracks = self.core.embedded_subs().to_vec();
        let busy = self.core.is_extracting_embedded();
        let has_content = !self.core.subtitles_are_empty();
        let mut choose: Option<(u64, crate::core::EmbeddedMode, bool)> = None;
        let mut cancel_confirm = false;
        let mut close = false;
        let mut bitmap = None;
        let response = widgets::modal(
            ctx,
            "dialog-embedded",
            icon::SUBTITLES,
            t!("Subtítulos incrustados"),
            tokens.accent,
            520.0,
            |ui| {
                if tracks.is_empty() {
                    ui.label(
                        egui::RichText::new(t!("Este vídeo no tiene pistas de subtítulos (o no es un MKV)."))
                            .color(tokens.text_weak),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(
                            if has_content {
                            t!("El vídeo trae subtítulos incrustados y ya tienes un guion abierto. Elige la pista y qué hacer con ella.")
                        } else {
                            t!("El vídeo trae estas pistas de subtítulos. Elige la que quieres editar; se abre como un proyecto nuevo y la guardas donde quieras.")
                        },
                        )
                        .color(tokens.text_weak),
                    );
                    ui.add_space(theme::space::SM);
                    for track in &tracks {
                        let selected = self.embedded_choice == Some(track.number);
                        let mut title = track.label();
                        if track.default {
                            title.push_str(t!("  ·  predeterminada"));
                        }
                        if track.forced {
                            title.push_str(t!("  ·  forzada"));
                        }
                        let response = ui.add_enabled(
                            track.editable(),
                            egui::Button::selectable(
                                selected,
                                egui::RichText::new(format!("#{}   {title}", track.number)).size(14.0),
                            ),
                        );
                        if response.clicked() {
                            self.embedded_choice = Some(track.number);
                        }
                        if response.double_clicked() && !busy && !has_content {
                            choose = Some((track.number, crate::core::EmbeddedMode::Replace, false));
                        }
                        if snapcue_hwdec::HWDEC_AVAILABLE && matches!(track.codec_id.as_str(), "S_HDMV/PGS" | "S_VOBSUB") {
                            if ui.add_enabled(!busy, egui::Button::new(t!("Leer imágenes con OCR local"))).clicked() {
                                let ordinal = tracks.iter().take_while(|t| t.number != track.number)
                                    .filter(|t| t.codec_id == track.codec_id).count();
                                bitmap = Some((track.codec_id == "S_VOBSUB", ordinal));
                                close = true;
                            }
                        } else if track.codec == SubCodec::Other {
                            response.on_disabled_hover_text(
                                t!("Pista de imagen (PGS/VobSub): no se puede editar como texto"),
                            );
                        }
                    }
                }
                ui.add_space(theme::space::MD);
                if let Some(number) = self.embedded_confirm {
                    // Replacing with unsaved changes: confirmation is requested before losing them.
                    egui::Frame::new()
                        .fill(tokens.surface_high)
                        .stroke(egui::Stroke::new(1.0_f32, tokens.warning))
                        .corner_radius(tokens.radius)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(format!("{}  {}", icon::WARNING, t!("Tienes cambios sin guardar en el guion actual. Si lo sustituyes, se perderán."))).color(tokens.warning));
                            ui.add_space(theme::space::SM);
                            ui.horizontal(|ui| {
                                if ui.button(t!("Sustituir de todos modos")).clicked() {
                                    choose = Some((number, crate::core::EmbeddedMode::Replace, true));
                                }
                                if ui.button(t!("Cancelar")).clicked() {
                                    cancel_confirm = true;
                                }
                            });
                        });
                    ui.add_space(theme::space::SM);
                }
                ui.horizontal_wrapped(|ui| {
                    let can_open = !busy && self.embedded_choice.is_some() && self.embedded_confirm.is_none();
                    let accent_button = |text: &str| {
                        egui::Button::new(egui::RichText::new(text).strong().color(tokens.on_accent))
                            .fill(tokens.accent)
                            .min_size(egui::vec2(0.0, 28.0))
                    };
                    if has_content {
                        if ui.add_enabled(can_open, egui::Button::new(t!("Sustituir los subtítulos actuales")).min_size(egui::vec2(0.0, 28.0)))
                            .on_hover_text(t!("Cierra el guion actual y abre esta pista como proyecto nuevo"))
                            .clicked()
                        {
                            choose = self.embedded_choice.map(|n| (n, crate::core::EmbeddedMode::Replace, false));
                        }
                        if ui.add_enabled(can_open, accent_button(t!("Agregar a los actuales")))
                            .on_hover_text(t!("Añade las líneas y los estilos de la pista al guion abierto (un solo Ctrl+Z los quita)"))
                            .clicked()
                        {
                            choose = self.embedded_choice.map(|n| (n, crate::core::EmbeddedMode::Append, false));
                        }
                    } else if ui.add_enabled(can_open, accent_button(t!("Editar esta pista"))).clicked() {
                        choose = self.embedded_choice.map(|n| (n, crate::core::EmbeddedMode::Replace, false));
                    }
                    if busy {
                        ui.spinner();
                        ui.label(egui::RichText::new(t!("Extrayendo…")).color(tokens.text_weak));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(if has_content { t!("Solo abrir el vídeo") } else { t!("Ahora no") }).clicked() {
                            close = true;
                        }
                    });
                });
            },
        );
        if cancel_confirm {
            self.embedded_confirm = None;
        }
        if let Some((number, mode, confirmed)) = choose {
            use crate::core::EmbeddedStart;
            match self.core.begin_extract_embedded_mode(number, mode, confirmed) {
                EmbeddedStart::Started => self.embedded_confirm = None,
                EmbeddedStart::NeedsConfirmation => self.embedded_confirm = Some(number),
                EmbeddedStart::Rejected(message) => {
                    self.embedded_confirm = None;
                    self.core.say(StatusKind::Warning, message);
                }
            }
        }
        // The window closes by itself when extraction finishes (and the subtitles stay open).
        if self.embedded_open && !busy && self.embedded_was_busy {
            self.embedded_open = false;
        }
        self.embedded_was_busy = busy;
        if let Some((dvd, ordinal)) = bitmap {
            self.open_bitmap_ocr(dvd, ordinal);
        }
        if close || response.should_close() {
            self.embedded_open = false;
            self.embedded_confirm = None;
        }
    }
}
