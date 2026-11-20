//! Part of the main window: dialogs.

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SearSubApp {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        let tokens = theme::current(ctx);
        if let Some(message) = self.core.error.clone() {
            let response = widgets::modal(
                ctx,
                "dialog-error",
                icon::WARNING_OCTAGON,
                t!("Algo salió mal"),
                tokens.error,
                460.0,
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(message).size(14.0));
                        });
                    ui.add_space(theme::space::LG);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        widgets::primary_button(ui, t!("Cerrar")).clicked()
                    })
                    .inner
                },
            );
            if response.inner || response.should_close() {
                self.core.error = None;
            }
        }

        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.core.any_modified()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Action::Quit);
        }

        let mut keep = None;
        if let Some(action) = self.pending.take() {
            let mut save_and = false;
            let mut discard = false;
            let mut cancel = false;
            let response = widgets::modal(
                ctx,
                "dialog-unsaved",
                icon::FLOPPY_DISK,
                t!("Cambios sin guardar"),
                tokens.warning,
                440.0,
                |ui| {
                    let modified = self.core.modified_tab_indices().len();
                    if modified > 1 {
                        ui.label(tf!("{count} pestañas tienen cambios sin guardar.", count = modified));
                    } else {
                        ui.label(t!("Los subtítulos tienen cambios sin guardar."));
                    }
                    ui.add_space(theme::space::LG);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, t!("Guardar y continuar")).clicked() {
                            save_and = true;
                        }
                        if widgets::danger_button(ui, t!("Descartar cambios")).clicked() {
                            discard = true;
                        }
                        if ui.button(t!("Cancelar")).clicked() {
                            cancel = true;
                        }
                    });
                },
            );
            if response.should_close() {
                cancel = true;
            }
            if save_and {
                let saved = if matches!(action, Action::Quit) { self.save_all_tabs() } else { self.action_save_checked() };
                if saved {
                    self.execute(action, ctx);
                } else {
                    keep = Some(action);
                }
            } else if discard {
                self.execute(action, ctx);
            } else if cancel {
                // action discarded
            } else {
                keep = Some(action);
            }
        }
        self.pending = keep;

        if let Some(path) = self.recover_prompt.clone() {
            let mut recover = false;
            let mut discard_draft = false;
            widgets::modal(
                ctx,
                "dialog-draft",
                icon::CLOCK_COUNTER_CLOCKWISE,
                t!("Borrador de autosalvado"),
                tokens.info,
                480.0,
                |ui| {
                    ui.label(t!("Hay un borrador más reciente que el archivo:"));
                    ui.label(
                        egui::RichText::new(path.display().to_string())
                            .monospace()
                            .size(12.5)
                            .color(tokens.text_weak),
                    );
                    ui.add_space(theme::space::SM);
                    ui.label(t!("¿Quieres recuperarlo?"));
                    ui.add_space(theme::space::LG);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, t!("Recuperar borrador")).clicked() {
                            recover = true;
                        }
                        if widgets::danger_button(ui, t!("Descartar borrador")).clicked() {
                            discard_draft = true;
                        }
                    });
                },
            );
            if recover {
                match self.core.recover_autosave() {
                    Ok(()) => {
                        self.recover_prompt = None;
                        self.bump_ocr_context();
                    }
                    Err(e) => {
                        self.core.error = Some(tf!("No se pudo recuperar:\n{e}", e = e));
                        self.recover_prompt = None;
                    }
                }
            } else if discard_draft {
                let _ = self.core.discard_autosave();
                self.recover_prompt = None;
            }
        }

        let mut run_import = false;
        let mut close_prompt = false;
        if let Some(prompt) = self.migrate_prompt.as_mut() {
            let mut import = false;
            let mut close = false;
            let response = widgets::modal(
                ctx,
                "dialog-import",
                icon::DOWNLOAD_SIMPLE,
                t!("Importar datos de SearOCR"),
                tokens.accent,
                520.0,
                |ui| {
                    ui.label(
                        t!("Copia a la galería permanente los carteles, los diálogos por episodio y los huérfanos de SearOCR. El original (~/.ocr_snap) no se toca."),
                    );
                    ui.add_space(theme::space::MD);
                    widgets::form_row(ui, t!("Carpeta"), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut prompt.path)
                                .desired_width(ui.available_width()),
                        );
                    });
                    ui.checkbox(
                        &mut prompt.store_key,
                        t!("Guardar la clave de Gemini en el almacén de Windows"),
                    );
                    if let Some(report) = &prompt.report {
                        ui.add_space(theme::space::SM);
                        widgets::card(ui, |ui| {
                            ui.label(egui::RichText::new(report).size(13.0));
                        });
                    }
                    ui.add_space(theme::space::LG);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, t!("Importar")).clicked() {
                            import = true;
                        }
                        if ui.button(t!("Cerrar")).clicked() {
                            close = true;
                        }
                    });
                },
            );
            if response.should_close() {
                close = true;
            }
            run_import = import;
            close_prompt = close;
        }
        if close_prompt {
            self.migrate_prompt = None;
        }
        if run_import {
            let path = self
                .migrate_prompt
                .as_ref()
                .map(|prompt| prompt.path.trim().to_owned())
                .unwrap_or_default();
            let store_key = self
                .migrate_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.store_key);
            let root = PathBuf::from(path);
            let message = match self.gallery.as_mut() {
                Some(gallery) => match crate::migrate::migrate(&root, gallery, store_key) {
                    Ok(report) => {
                        if let Some(cfg) = &report.config {
                            self.ocr
                                .apply_migrated_config(&cfg.dialogue_styles, &cfg.episode_regex);
                        }
                        self.core.status = format!("{report}");
                        self.sync_gallery();
                        format!("{report}")
                    }
                    Err(message) => tf!("error: {message}", message = message),
                },
                None => t!("error: no hay galería disponible").to_owned(),
            };
            if let Some(prompt) = self.migrate_prompt.as_mut() {
                prompt.report = Some(message);
            }
        }
    }
}
