//! Part of the main window: automation window.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

impl SearSubApp {
    /// Handles the results and the script forms on every
    /// frame, even when the tab is closed (the script keeps running in
    /// its thread).
    pub(super) fn automation_pump(&mut self, ctx: &egui::Context) {
        if self.automation.is_running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.automation_dialog.is_none()
            && let Some(dialog) = self.automation.poll_dialog()
        {
            if self.automation.cancel_requested() {
                // Cancelled: it replies to unblock the thread without showing
                // anything else; the hook cuts in when it returns to Lua.
                self.automation.answer(AutomationDialogResult {
                    button: Some("Cancel".to_owned()),
                    values: Vec::new(),
                });
            } else {
                self.automation_dialog = Some(DialogState::new(dialog));
                ctx.request_repaint();
            }
        }
        while let Some(outcome) = self.automation.poll() {
            if !outcome.log.is_empty() {
                self.automation_log.extend(outcome.log);
                if self.automation_log.len() > 500 {
                    let extra = self.automation_log.len() - 500;
                    self.automation_log.drain(..extra);
                }
            }
            self.automation_message = Some(match outcome.result {
                Ok(result) => match self.core.apply_automation(
                    result.document,
                    result.selection,
                    &outcome.name,
                ) {
                    Ok(true) => {
                        tf!(
                            "{name}: cambios aplicados (deshacer disponible)",
                            name = outcome.name
                        )
                    }
                    Ok(false) => tf!("{name}: sin cambios", name = outcome.name),
                    Err(e) => tf!("{name}: {e}", name = outcome.name, e = e),
                },
                Err(e) => tf!("{name}: {e}", name = outcome.name, e = e),
            });
        }
        self.automation_dialog_window(ctx);
    }

    /// Automation tab: script library, execution and log.
    pub(super) fn automation_tab(&mut self, ui: &mut egui::Ui) {
        let running = self.automation.is_running();
        let entries_ready = self
            .scripts
            .as_ref()
            .and_then(|library| library.scripts().get(self.script_choice))
            .is_some_and(|script| script.entries().get(self.entry_choice).is_some());
        let has_document = self.core.document().is_some();
        let mut reload = false;
        let (mut run, mut cancel) = (false, false);
        let tokens = theme::current(ui.ctx());
        if !self.scripts_scanned {
            reload = true;
        }
        ui.horizontal_wrapped(|ui| {
            // The folder is shown by its last two names (the start of a long path says nothing); the whole path is in the tooltip.
            let folder = automation_dir();
            let full = folder.to_string_lossy().into_owned();
            let sep = std::path::MAIN_SEPARATOR;
            let shown = match (folder.parent().and_then(|parent| parent.file_name()), folder.file_name()) {
                (Some(parent), Some(name)) => format!("…{sep}{}{sep}{}", parent.to_string_lossy(), name.to_string_lossy()),
                _ => full.clone(),
            };
            ui.label(egui::RichText::new(shown).monospace().size(12.0).color(tokens.text_weak))
                .on_hover_text(format!("{}\n{full}", t!("Carpeta de guiones .lua y .moon del usuario")));
            if widgets::icon_button(
                ui,
                icon::ARROWS_CLOCKWISE,
                t!("Volver a leer la carpeta de guiones"),
                None,
                true,
            )
            .clicked()
            {
                reload = true;
            }
        });

        widgets::section_header(ui, t!("Guiones"));
        match self.scripts.as_ref() {
            None => {
                ui.label(egui::RichText::new(t!("Sin explorar todavía.")).color(tokens.text_weak));
            }
            Some(library) => {
                if library.scripts().is_empty() {
                    widgets::empty_state(
                        ui,
                        icon::LIGHTNING,
                        t!("Sin guiones"),
                        t!("Copia archivos .lua o .moon a la carpeta de guiones y pulsa recargar."),
                    );
                }
                for (index, script) in library.scripts().iter().enumerate() {
                    let name = script
                        .path()
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let selected = self.script_choice == index;
                    let response = egui::Frame::new()
                        .fill(if selected {
                            tokens.accent_soft
                        } else {
                            tokens.surface_high
                        })
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if selected {
                                tokens.accent
                            } else {
                                tokens.border
                            },
                        ))
                        .corner_radius(tokens.radius)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(&name).strong());
                                if script.is_moonscript() {
                                    widgets::badge(ui, "MoonScript", tokens.info);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(tf!(
                                                "{count} entradas",
                                                count = script.entries().len()
                                            ))
                                            .size(12.0)
                                            .color(tokens.text_weak),
                                        );
                                    },
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        self.script_choice = index;
                        self.entry_choice = 0;
                    }
                    ui.add_space(theme::space::XS);
                }
                for (path, message) in library.errors() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default();
                    ui.label(
                        egui::RichText::new(tf!(
                            "{icon} {name}: {message}",
                            icon = icon::WARNING,
                            name = name,
                            message = message
                        ))
                        .size(12.5)
                        .color(tokens.error),
                    );
                }
            }
        }

        widgets::section_header(ui, t!("Entradas"));
        match self
            .scripts
            .as_ref()
            .and_then(|library| library.scripts().get(self.script_choice))
        {
            None => {
                ui.label(egui::RichText::new(t!("Elige un guion.")).color(tokens.text_weak));
            }
            Some(script) => {
                if script.entries().is_empty() {
                    ui.label(
                        egui::RichText::new(t!("El guion no declara macros ni filtros."))
                            .color(tokens.text_weak),
                    );
                }
                for (index, entry) in script.entries().iter().enumerate() {
                    let kind = match entry.kind {
                        AutomationKind::Macro => t!("macro"),
                        AutomationKind::Filter => t!("filtro"),
                    };
                    let selected = self.entry_choice == index;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(selected, &entry.name)
                            .on_hover_text(&entry.description)
                            .clicked()
                        {
                            self.entry_choice = index;
                        }
                        widgets::badge(ui, kind, tokens.text_weak);
                    });
                    if selected && !entry.description.is_empty() {
                        ui.label(
                            egui::RichText::new(&entry.description)
                                .size(12.5)
                                .color(tokens.text_weak),
                        );
                    }
                }
            }
        }

        ui.add_space(theme::space::LG);
        ui.horizontal_wrapped(|ui| {
            let can_run = !running && entries_ready && has_document;
            let run_button = ui.add_enabled(
                can_run,
                egui::Button::new(
                    egui::RichText::new(tf!("{icon}  Ejecutar", icon = icon::PLAY))
                        .color(if can_run {
                            tokens.on_accent
                        } else {
                            tokens.text_faint
                        })
                        .strong(),
                )
                .fill(if can_run {
                    tokens.accent
                } else {
                    tokens.surface_high
                })
                .min_size(egui::vec2(0.0, 28.0)),
            );
            if run_button
                .on_hover_text(t!(
                    "Corre la entrada en segundo plano sobre el documento actual"
                ))
                .clicked()
            {
                run = true;
            }
            if ui
                .add_enabled(
                    running,
                    egui::Button::new(tf!("{icon}  Cancelar", icon = icon::STOP)),
                )
                .clicked()
            {
                cancel = true;
            }
            if ui.button(t!("Limpiar registro")).clicked() {
                self.automation_log.clear();
            }
        });
        ui.add_space(theme::space::SM);
        widgets::form_row(ui, t!("Traza"), |ui| {
            egui::ComboBox::from_id_salt("automation_trace")
                .selected_text(trace_level_label(self.automation_trace))
                .show_ui(ui, |ui| {
                    for (level, label) in trace_levels() {
                        ui.selectable_value(&mut self.automation_trace, level, label);
                    }
                })
                .response
                .on_hover_text(t!("Los scripts descartan los mensajes de registro por encima de este nivel (se aplica al siguiente lanzamiento)"));
        });
        if running {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                let name = self.automation.active_name().unwrap_or(t!("macro"));
                let state = if self.automation.cancel_requested() {
                    t!("cancelando…")
                } else {
                    t!("en ejecución")
                };
                ui.label(tf!("{name} — {state}", name = name, state = state));
            });
        } else if let Some(message) = &self.automation_message {
            ui.label(
                egui::RichText::new(message.clone())
                    .size(12.5)
                    .color(tokens.text_weak),
            );
        }

        widgets::section_header(ui, t!("Registro de los scripts"));
        egui::Frame::new()
            .fill(tokens.wave_bg)
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .corner_radius(tokens.radius)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("automation_log")
                    .max_height(220.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.automation_log.is_empty() {
                            ui.label(
                                egui::RichText::new(t!("(vacío)"))
                                    .monospace()
                                    .color(tokens.text_faint),
                            );
                        }
                        for line in &self.automation_log {
                            ui.label(egui::RichText::new(line).monospace().size(12.5));
                        }
                    });
            });
        if reload {
            self.reload_scripts();
        }
        if run {
            self.start_automation();
        }
        if cancel {
            self.automation.cancel();
        }
    }

    /// Reads the user's scripts directory again.
    pub(super) fn reload_scripts(&mut self) {
        let dir = automation_dir();
        self.scripts_scanned = true;
        match ScriptLibrary::scan(&dir, &Cancellation::default()) {
            Ok(library) => {
                let total = library.scripts().len();
                let errors = library.errors().len();
                self.script_choice = self.script_choice.min(total.saturating_sub(1));
                self.entry_choice = 0;
                self.scripts = Some(library);
                self.automation_message = Some(tf!(
                    "{total} guion(es) cargados; {errors} con errores",
                    total = total,
                    errors = errors
                ));
            }
            Err(e) => self.automation_message = Some(tf!("guiones: {e}", e = e)),
        }
    }

    /// Runs the chosen entry over the current document and selection.
    pub(super) fn start_automation(&mut self) {
        let Some(document) = self.core.document().cloned() else {
            self.automation_message =
                Some(t!("abre un proyecto de subtítulos antes de ejecutar").to_owned());
            return;
        };
        let selection = self.core.selected_indices();
        let entry = match self
            .scripts
            .as_ref()
            .and_then(|library| library.scripts().get(self.script_choice))
            .and_then(|script| script.entries().get(self.entry_choice))
        {
            Some(entry) => entry.name.clone(),
            None => {
                self.automation_message =
                    Some(t!("elige una entrada antes de ejecutar").to_owned());
                return;
            }
        };
        let mut request =
            match self.scripts.as_ref().map(|library| {
                library.run_request(self.script_choice, &entry, &document, &selection)
            }) {
                Some(Ok(request)) => request,
                Some(Err(e)) => {
                    self.automation_message = Some(e.to_string());
                    return;
                }
                None => return,
            };
        request.trace_level = self.automation_trace;
        match self.automation.submit(request) {
            Ok(()) => {
                self.automation_message = Some(tf!("ejecutando {entry}…", entry = entry));
                self.automation_log.clear();
            }
            Err(e) => self.automation_message = Some(e.to_string()),
        }
    }

    /// Script form (the thread is blocked until it answers).
    pub(super) fn automation_dialog_window(&mut self, ctx: &egui::Context) {
        if self.automation_dialog.is_none() {
            return;
        }
        ctx.request_repaint();
        // `Some(None)` = the window was closed without pressing any button.
        let mut answer: Option<Option<String>> = None;
        {
            let state = self.automation_dialog.as_mut().expect("formulario");
            let buttons: Vec<(String, String)> = if state.dialog.buttons.is_empty() {
                vec![
                    ("OK".to_owned(), t!("Aceptar").to_owned()),
                    ("Cancel".to_owned(), t!("Cancelar").to_owned()),
                ]
            } else {
                state
                    .dialog
                    .buttons
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let label = state
                            .dialog
                            .button_names
                            .get(index)
                            .cloned()
                            .unwrap_or_else(|| name.clone());
                        (name.clone(), label)
                    })
                    .collect()
            };
            let mut open = true;
            egui::Window::new(t!("Formulario del guion"))
                .collapsible(false)
                .open(&mut open)
                .default_pos([620.0, 280.0])
                .default_size([440.0, 320.0])
                .show(ctx, |ui| {
                    egui::Grid::new("automation_dialog_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            for index in 0..state.dialog.controls.len() {
                                let control = state.dialog.controls[index].clone();
                                let value = &mut state.values[index];
                                match control.class.as_str() {
                                    "label" => {
                                        ui.label(control.label.clone());
                                        ui.end_row();
                                    }
                                    "checkbox" => {
                                        let mut checked = value.eq_ignore_ascii_case("true");
                                        if ui
                                            .checkbox(&mut checked, control.label.clone())
                                            .on_hover_text(control.hint.clone())
                                            .changed()
                                        {
                                            *value = checked.to_string();
                                        }
                                        ui.end_row();
                                    }
                                    "dropdown" => {
                                        ui.label(control.label.clone());
                                        egui::ComboBox::from_id_salt(format!(
                                            "automation_dropdown_{index}"
                                        ))
                                        .selected_text(value.clone())
                                        .show_ui(
                                            ui,
                                            |ui| {
                                                for item in &control.items {
                                                    ui.selectable_value(
                                                        value,
                                                        item.clone(),
                                                        item.clone(),
                                                    );
                                                }
                                            },
                                        );
                                        ui.end_row();
                                    }
                                    "textbox" => {
                                        ui.label(control.label.clone());
                                        ui.add(
                                            egui::TextEdit::multiline(value)
                                                .desired_rows(3)
                                                .desired_width(220.0),
                                        )
                                        .on_hover_text(control.hint.clone());
                                        ui.end_row();
                                    }
                                    _ => {
                                        // `edit`, `intedit`, `floatedit`, `color`,
                                        // `coloralpha` and `alpha` as editable text
                                        // (validated when returning to the script).
                                        ui.label(control.label.clone());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(value)
                                                    .desired_width(200.0),
                                            )
                                            .on_hover_text(control.hint.clone());
                                            if control.name == "__file_open"
                                                && ui.small_button(t!("Examinar…")).clicked()
                                            {
                                                if let Some(p) = rfd::FileDialog::new().pick_file()
                                                {
                                                    *value = p.display().to_string();
                                                }
                                            } else if control.name == "__file_save"
                                                && ui.small_button(t!("Examinar…")).clicked()
                                            {
                                                if let Some(p) = rfd::FileDialog::new().save_file()
                                                {
                                                    *value = p.display().to_string();
                                                }
                                            }
                                        });
                                        ui.end_row();
                                    }
                                }
                            }
                        });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        for (name, label) in &buttons {
                            if ui.button(label).clicked() {
                                answer = Some(Some(name.clone()));
                            }
                        }
                    });
                });
            if !open {
                answer = Some(None);
            }
        }
        if let Some(button) = answer {
            let state = self.automation_dialog.take().expect("formulario");
            let result = match button {
                Some(name) => state.answer(&name),
                None => AutomationDialogResult {
                    button: None,
                    values: state.answer("Cancel").values,
                },
            };
            self.automation.answer(result);
        }
    }
}
