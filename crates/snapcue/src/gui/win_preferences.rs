//! Part of the main window: preferences.

use crate::{t, tf};
use super::*;
use crate::widgets;

/// Offered interface scales (percentage).
const SCALE_PRESETS: [(u32, &str); 6] = [
    (85, "85 %"),
    (100, "100 %"),
    (115, "115 %"),
    (130, "130 %"),
    (150, "150 %"),
    (175, "175 %"),
];

impl SnapCueApp {
    /// Preferences (Alt+O): appearance, panels, playback and shortcuts.
    pub(super) fn preferences_window(&mut self, ctx: &egui::Context) {
        if !self.prefs_open {
            return;
        }
        let tokens = theme::current(ctx);
        let mut open = true;
        let mut apply_look_now = false;
        let mut save_now = false;
        let mut open_shortcuts = false;
        egui::Window::new(t!("Preferencias"))
            .open(&mut open)
            .default_pos([420.0, 100.0])
            .default_size([500.0, 520.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        widgets::section_header(ui, t!("Apariencia"));
                        widgets::card(ui, |ui| {
                            ui.horizontal(|ui| {
                                widgets::field_label(ui, t!("Tema"));
                                let current = self.settings.settings().theme;
                                for choice in ThemeChoice::ALL {
                                    if widgets::chip(ui, choice.label(), current == choice)
                                        .clicked()
                                        && current != choice
                                    {
                                        self.settings.settings_mut().theme = choice;
                                        apply_look_now = true;
                                    }
                                }
                            });
                            ui.add_space(theme::space::SM);
                            ui.horizontal(|ui| {
                                widgets::field_label(ui, t!("Tamaño de la interfaz"));
                                let current =
                                    (self.settings.settings().ui_scale * 100.0).round() as u32;
                                for (percent, label) in SCALE_PRESETS {
                                    if widgets::chip(ui, label, current == percent).clicked()
                                        && current != percent
                                    {
                                        self.settings.settings_mut().ui_scale =
                                            percent as f32 / 100.0;
                                        apply_look_now = true;
                                    }
                                }
                            });
                            ui.add_space(theme::space::SM);
                            let mut high = self.settings.settings().high_contrast;
                            if ui
                                .checkbox(&mut high, t!("Alto contraste (tema oscuro)"))
                                .on_hover_text(
                                    t!("Bordes y textos más marcados para mejorar la legibilidad"),
                                )
                                .changed()
                            {
                                self.settings.settings_mut().high_contrast = high;
                                apply_look_now = true;
                            }
                        });

                        widgets::section_header(ui, t!("Paneles"));
                        widgets::card(ui, |ui| {
                            let panels = &mut self.settings.settings_mut().panels;
                            ui.checkbox(&mut panels.subtitles, t!("Subtítulos (izquierda)"));
                            ui.checkbox(
                                &mut panels.edit,
                                t!("Panel lateral: inspector y herramientas"),
                            );
                            ui.checkbox(&mut panels.video, t!("Área de vídeo"));
                            ui.checkbox(&mut panels.waveform, t!("Línea de tiempo y onda"));
                            ui.add_space(theme::space::SM);
                            widgets::form_row(ui, t!("Subtítulos"), |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.0).max(80.0);
                                // The rail must read against the card even when the knob sits at the minimum.
                                ui.visuals_mut().widgets.inactive.bg_fill = theme::current(ui.ctx()).border_strong;
                                ui.add(
                                    egui::Slider::new(&mut panels.subtitles_width, 280.0..=900.0)
                                        .fixed_decimals(0)
                                        .suffix(" px"),
                                )
                                .on_hover_text(t!("Ancho del panel de subtítulos"));
                            });
                            widgets::form_row(ui, t!("Lateral"), |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.0).max(80.0);
                                // The rail must read against the card even when the knob sits at the minimum.
                                ui.visuals_mut().widgets.inactive.bg_fill = theme::current(ui.ctx()).border_strong;
                                ui.add(
                                    egui::Slider::new(&mut panels.edit_width, 300.0..=900.0)
                                        .fixed_decimals(0)
                                        .suffix(" px"),
                                )
                                .on_hover_text(t!("Ancho del panel lateral"));
                            });
                            widgets::form_row(ui, t!("Línea de tiempo"), |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.0).max(80.0);
                                // The rail must read against the card even when the knob sits at the minimum.
                                ui.visuals_mut().widgets.inactive.bg_fill = theme::current(ui.ctx()).border_strong;
                                ui.add(
                                    egui::Slider::new(&mut panels.waveform_height, 120.0..=640.0)
                                        .fixed_decimals(0)
                                        .suffix(" px"),
                                )
                                .on_hover_text(t!("Alto de la línea de tiempo"));
                            });
                        });

                        widgets::section_header(ui, t!("Reproducción"));
                        widgets::card(ui, |ui| {
                            widgets::form_row(ui, t!("Volumen"), |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.0).max(80.0);
                                // The rail must read against the card even when the knob sits at the minimum.
                                ui.visuals_mut().widgets.inactive.bg_fill = theme::current(ui.ctx()).border_strong;
                                let volume = &mut self.settings.settings_mut().volume;
                                ui.add(
                                    egui::Slider::new(volume, 0.0..=1.0)
                                        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                                );
                            });
                            widgets::form_row(ui, t!("Zoom vídeo"), |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.0).max(80.0);
                                // The rail must read against the card even when the knob sits at the minimum.
                                ui.visuals_mut().widgets.inactive.bg_fill = theme::current(ui.ctx()).border_strong;
                                let zoom = &mut self.settings.settings_mut().video_zoom;
                                ui.add(
                                    egui::Slider::new(zoom, 0.25..=4.0)
                                        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                                );
                            });
                            ui.checkbox(
                                &mut self.settings.settings_mut().ask_resample,
                                t!("Preguntar si el guion y el vídeo tienen distinta resolución"),
                            )
                            .on_hover_text(t!(
                                "Al abrir un guion cuya resolución no coincide con la del vídeo, ofrece ajustarlo. Lo que decidas para cada guion se recuerda."
                            ));
                            ui.checkbox(
                                &mut self.settings.settings_mut().sign_handle_only,
                                t!("Mover carteles solo desde su punto"),
                            )
                            .on_hover_text(t!(
                                "Con la herramienta Posición, el cartel solo se mueve al arrastrar su punto de anclaje; arrastrar el texto no lo mueve. Desmarcado, también se mueve desde el texto."
                            ));
                            ui.checkbox(
                                &mut self.settings.settings_mut().edit_area,
                                t!("Área de edición de subtítulo junto al vídeo"),
                            );
                            widgets::form_row(ui, t!("Idioma / Language"), |ui| {
                                let language = &mut self.settings.settings_mut().language;
                                egui::ComboBox::from_id_salt("interface_language")
                                    .selected_text(language.label())
                                    .show_ui(ui, |ui| {
                                        for option in crate::i18n::Language::ALL {
                                            ui.selectable_value(language, option, option.label());
                                        }
                                    });
                            });
                            widgets::form_row(ui, t!("Vista previa"), |ui| {
                                let width = &mut self.settings.settings_mut().preview_width;
                                let label = match *width {
                                    0 => t!("Completa"),
                                    1280 => t!("Media (1280 px)"),
                                    _ => t!("Alta (1920 px)"),
                                };
                                egui::ComboBox::from_id_salt("preview_width")
                                    .selected_text(label)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(width, 1280, t!("Media (1280 px)"));
                                        ui.selectable_value(width, 1920, t!("Alta (1920 px)"));
                                        ui.selectable_value(width, 0, t!("Completa"));
                                    })
                                    .response
                                    .on_hover_text(t!("Completa mantiene la resolución original. Una vista previa menor reduce el consumo sin modificar el archivo."));
                            });
                            ui.checkbox(
                                &mut self.settings.settings_mut().direct_video,
                                t!("Aceleración de vídeo automática"),
                            )
                            .on_hover_text(t!("Usa la GPU cuando es compatible. Si falla o no sigue el ritmo, continúa por CPU."));
                            {
                                let settings = self.settings.settings_mut();
                                ui.checkbox(
                                    &mut settings.tone_mapping,
                                    t!("Convertir vídeo HDR a SDR (tone mapping)"),
                                )
                                .on_hover_text(t!("Los vídeos HDR (HDR10, HLG de iPhone) se ven planos sin esta conversión"));
                                ui.add_enabled_ui(settings.tone_mapping, |ui| {
                                    widgets::form_row(ui, t!("Pico HDR"), |ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut settings.hdr_peak_nits)
                                                .range(100.0..=10_000.0)
                                                .speed(10.0)
                                                .suffix(" nits"),
                                        )
                                        .on_hover_text(t!("Solo cuenta si el archivo no declara su luminancia máxima"));
                                    });
                                });
                            }
                            widgets::section_header(ui, t!("Indicadores de lectura de las líneas"));
                            {
                                let checks = &mut self.settings.settings_mut().checks;
                                ui.checkbox(&mut checks.enabled, t!("Mostrar indicadores (caracteres, velocidad, duración y solapes)"));
                                ui.add_enabled_ui(checks.enabled, |ui| {
                                    ui.checkbox(&mut checks.long_line, t!("Aviso de línea demasiado larga"));
                                    widgets::form_row(ui, t!("Máx. caracteres por línea"), |ui| {
                                        ui.add(egui::DragValue::new(&mut checks.max_chars).range(10..=200).suffix(t!(" car.")));
                                    });
                                    ui.checkbox(&mut checks.reading_speed, t!("Velocidad de lectura (CPS)"));
                                    widgets::form_row(ui, t!("Avisar / error desde"), |ui| {
                                        ui.add(egui::DragValue::new(&mut checks.cps_warn).range(5.0..=60.0).speed(0.5).suffix(" CPS"));
                                        ui.add(egui::DragValue::new(&mut checks.cps_bad).range(5.0..=80.0).speed(0.5).suffix(" CPS"));
                                    });
                                    ui.checkbox(&mut checks.short_duration, t!("Duración demasiado corta"));
                                    widgets::form_row(ui, t!("Duración mínima"), |ui| {
                                        ui.add(egui::DragValue::new(&mut checks.min_duration_ms).range(50..=5000).suffix(" ms"));
                                    });
                                    ui.checkbox(&mut checks.overlap, t!("Solape con la línea siguiente"));
                                });
                                if checks.cps_bad < checks.cps_warn {
                                    checks.cps_bad = checks.cps_warn;
                                }
                            }
                            ui.checkbox(
                                &mut self.settings.settings_mut().show_splash,
                                t!("Animación de presentación de SnapCue al abrir"),
                            );
                            ui.checkbox(
                                &mut self.settings.settings_mut().seek_on_select,
                                t!("Al elegir una línea, llevar el vídeo a su inicio"),
                            );
                            widgets::form_row(ui, t!("Avance grande"), |ui| {
                                let step = &mut self.settings.settings_mut().large_step_frames;
                                ui.add(
                                    egui::DragValue::new(step)
                                        .range(2..=5000)
                                        .suffix(t!(" fotogramas")),
                                )
                                .on_hover_text(t!("Salto de «Avance grande» y «Retroceso grande»"));
                                ui.label(
                                    egui::RichText::new(t!("Alt+← / Alt+→ o los botones «»» de la barra de reproducción"))
                                        .size(12.0),
                                );
                            });
                        });

                        widgets::section_header(ui, t!("Autoguardado y recuperación"));
                        widgets::card(ui, |ui| self.preferences_safety(ui));

                        widgets::section_header(ui, t!("Atajos de teclado"));
                        widgets::card(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.button(t!("Editar atajos…")).clicked() {
                                    open_shortcuts = true;
                                }
                                if ui
                                    .button(t!("Restaurar por omisión"))
                                    .on_hover_text(t!("Vuelve a los atajos de fábrica"))
                                    .clicked()
                                {
                                    self.shortcuts.reset_to_defaults();
                                    let _ = self.shortcuts.save_default();
                                    self.shortcut_message = Some(t!("Atajos restaurados").to_owned());
                                }
                            });
                        });

                        ui.add_space(theme::space::LG);
                        ui.horizontal(|ui| {
                            if widgets::primary_button(ui, t!("Guardar preferencias")).clicked() {
                                save_now = true;
                            }
                            ui.label(
                                egui::RichText::new(
                                    Settings::default_path()
                                        .map(|path| path.display().to_string())
                                        .unwrap_or_else(|| t!("sin %APPDATA%").to_owned()),
                                )
                                .size(12.0)
                                .color(tokens.text_weak),
                            );
                        });
                    });
            });
        // Esc closes the window like any dialog, unless a text field is being edited (it keeps its own Esc).
        let escape = !ctx.wants_keyboard_input()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        self.prefs_open = open && !escape;
        if open_shortcuts {
            self.shortcuts_open = true;
        }
        if apply_look_now {
            theme::apply_look(ctx, look_from(self.settings.settings()));
            self.settings.touch();
        }
        if save_now {
            self.settings.touch();
            match self.settings.flush(true) {
                Ok(_) => self.core.say(StatusKind::Success, t!("Preferencias guardadas")),
                Err(e) => self.core.error = Some(tf!("No se pudieron guardar:\n{e}", e = e)),
            }
        }
    }
}
