//! Part of the main window: about window.

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SearSubApp {
    /// About / quick help (F1).
    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let tokens = theme::current(ctx);
        let whisper = searsub_ai::whisper::discover_whisper_dll().is_some();
        let ocr = searsub_ai::ppocr::discover_models_dir().is_some();
        let mut open_shortcuts = false;
        let mut close = false;
        let now = ctx.input(|i| i.time);
        let elapsed = (now - *self.about_t0.get_or_insert(now)) as f32;
        let response = widgets::modal(
            ctx,
            "dialog-about",
            icon::SUBTITLES,
            crate::brand::FULL_NAME,
            tokens.accent,
            520.0,
            |ui| {
                // Animated header: the mark is built when opened and then "breathes".
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 178.0),
                    egui::Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                let mark = egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, rect.top() + 56.0),
                    egui::Vec2::splat(96.0),
                );
                let pose = crate::brand::Pose {
                    build: crate::brand::stage(elapsed, 0.0, 1.1),
                    time: elapsed,
                    busy: false,
                };
                crate::brand::paint_mark(&painter, mark, pose, true);
                let size = 30.0;
                let width = crate::brand::wordmark_width(ui.ctx(), size);
                crate::brand::paint_wordmark(
                    &painter,
                    egui::pos2(rect.center().x - width / 2.0, mark.bottom() + 28.0),
                    size,
                    tokens.text,
                    crate::brand::stage(elapsed, 0.6, 1.4),
                );
                painter.text(
                    egui::pos2(rect.center().x, rect.bottom() - 4.0),
                    egui::Align2::CENTER_BOTTOM,
                    "S U B T I T L E   S T U D I O",
                    egui::FontId::proportional(11.0),
                    crate::brand::fade(
                        tokens.text_weak,
                        crate::brand::ease_out_cubic(crate::brand::stage(elapsed, 1.0, 1.6)),
                    ),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(33));
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(tf!("Versión {version}", version = env!("CARGO_PKG_VERSION")))
                            .strong()
                            .color(tokens.text),
                    );
                    ui.label(
                        egui::RichText::new(
                            t!("Edita, sincroniza y estiliza subtítulos con precisión de fotograma. OCR y voz locales."),
                        )
                        .color(tokens.text_weak),
                    );
                });
                widgets::section_header(ui, t!("Recorrido básico"));
                for (number, step) in [
                    t!("Abre un vídeo (o arrástralo a la ventana) y sus subtítulos."),
                    t!("Edita en la tabla; doble clic salta a la línea."),
                    t!("Ctrl+3 / Ctrl+4 ajustan inicio y fin a la posición del vídeo."),
                    t!("Arrastra los bloques de la línea de tiempo para sincronizar."),
                    t!("Ctrl+Mayús+P abre la paleta de comandos."),
                    t!("Ctrl+S guarda; el autosalvado protege ante cierres."),
                ]
                .iter()
                .enumerate()
                {
                    ui.horizontal_wrapped(|ui| {
                        widgets::badge(ui, &(number + 1).to_string(), tokens.accent);
                        ui.label(*step);
                    });
                }
                widgets::section_header(ui, t!("Motores locales"));
                ui.horizontal_wrapped(|ui| {
                    widgets::badge(
                        ui,
                        if whisper {
                            t!("whisper.cpp · disponible")
                        } else {
                            t!("whisper.cpp · no instalado")
                        },
                        if whisper {
                            tokens.success
                        } else {
                            tokens.warning
                        },
                    );
                    widgets::badge(
                        ui,
                        if ocr {
                            t!("PP-OCRv5 · disponible")
                        } else {
                            t!("PP-OCRv5 · sin modelos")
                        },
                        if ocr { tokens.success } else { tokens.warning },
                    );
                });
                ui.add_space(theme::space::LG);
                ui.horizontal(|ui| {
                    if ui
                        .button(format!("{}  {}", icon::KEYBOARD, t!("Atajos de teclado…")))
                        .clicked()
                    {
                        open_shortcuts = true;
                    }
                    ui.label(
                        egui::RichText::new(t!("Atajos de fábrica propios de SnapCue"))
                            .size(12.5)
                            .color(tokens.text_weak),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::primary_button(ui, t!("Cerrar")).clicked() {
                            close = true;
                        }
                    });
                });
            },
        );
        if open_shortcuts {
            self.shortcuts_open = true;
        }
        if close || response.should_close() {
            self.about_open = false;
            self.about_t0 = None;
        }
    }

    /// Go to time (Ctrl+G).
    pub(super) fn goto_window(&mut self, ctx: &egui::Context) {
        if !self.goto_open {
            return;
        }
        let tokens = theme::current(ctx);
        let mut go = false;
        let mut cancel = false;
        let response = widgets::modal(
            ctx,
            "dialog-goto",
            icon::CLOCK,
            t!("Ir a tiempo"),
            tokens.accent,
            320.0,
            |ui| {
                widgets::field_label(ui, t!("Tiempo (h:mm:ss.cc)"));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.goto_buf)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width()),
                );
                field.request_focus();
                if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                ui.add_space(theme::space::MD);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, t!("Ir")).clicked() {
                        go = true;
                    }
                    if ui.button(t!("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            },
        );
        if cancel || response.should_close() {
            self.goto_open = false;
        }
        if go {
            match parse_time(&self.goto_buf) {
                Some(time) => {
                    self.apply_transport(Transport::Seek(time));
                    self.core.status = tf!("Posición: {time}", time = time.ass());
                    self.goto_open = false;
                }
                None => self.core.status = t!("Ir a tiempo: formato h:mm:ss.cc").to_owned(),
            }
        }
    }
}
