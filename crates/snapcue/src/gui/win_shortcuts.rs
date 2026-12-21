//! Part of the main window: shortcuts window.

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;

impl SnapCueApp {
    /// Shortcut editor: list by context, key capture and conflicts.
    pub(super) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_open {
            return;
        }
        let tokens = theme::current(ctx);
        let mut open = true;
        let mut save_now = false;
        let mut reset = false;
        let mut assigned: Option<(KeyContext, Command, KeyChord)> = None;
        let mut cleared: Option<(KeyContext, Command)> = None;
        let conflicts = self.shortcuts.effective_conflicts();
        egui::Window::new(t!("Atajos de teclado"))
            .open(&mut open)
            .default_pos([360.0, 90.0])
            .default_size([680.0, 560.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for context in KeyContext::ALL {
                        if widgets::chip(ui, context.file_name(), self.shortcut_context == context)
                            .clicked()
                        {
                            self.shortcut_context = context;
                        }
                    }
                });
                ui.add_space(theme::space::SM);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(icon::MAGNIFYING_GLASS).color(tokens.text_weak));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.shortcut_filter)
                            .desired_width(240.0)
                            .hint_text(t!("Filtrar por comando o tecla…")),
                    );
                    if ui.button(t!("Guardar")).clicked() {
                        save_now = true;
                    }
                    if ui
                        .button(t!("Restaurar todo"))
                        .on_hover_text(t!("Vuelve a los atajos de fábrica"))
                        .clicked()
                    {
                        reset = true;
                    }
                });
                if let Some(message) = &self.shortcut_message {
                    ui.label(
                        egui::RichText::new(message.clone())
                            .size(12.5)
                            .color(tokens.success),
                    );
                }
                if !conflicts.is_empty() {
                    ui.label(
                        egui::RichText::new(tf!(
                            "{icon}  {count} conflicto(s) en los contextos activos",
                            icon = icon::WARNING,
                            count = conflicts.len()
                        ))
                        .color(tokens.warning),
                    );
                }
                ui.add_space(theme::space::SM);
                let filter = self.shortcut_filter.trim().to_owned();
                egui::ScrollArea::vertical()
                    .id_salt("shortcuts_list")
                    .max_height(360.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for command in Command::ALL {
                            let chords = self.shortcuts.chords(self.shortcut_context, command);
                            let labels: Vec<String> =
                                chords.iter().map(|chord| chord.label()).collect();
                            let joined = labels.join(", ");
                            let searchable = format!("{} {} {}", command.label(), command.id(), joined);
                            if !crate::subtext::matches_all_words(&filter, &[&searchable]) {
                                continue;
                            }
                            let capturing = self.shortcut_capture == Some(command);
                            ui.horizontal(|ui| {
                                ui.set_min_height(28.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(230.0, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(230.0, 24.0));
                                        ui.add(egui::Label::new(command.label()).truncate());
                                    },
                                );
                                if capturing {
                                    ui.label(
                                        egui::RichText::new(t!("pulsa una combinación…"))
                                            .color(tokens.accent),
                                    );
                                } else if labels.is_empty() {
                                    ui.label(
                                        egui::RichText::new(t!("sin atajo")).color(tokens.text_faint),
                                    );
                                } else {
                                    for label in &labels {
                                        widgets::keycap(ui, label);
                                    }
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !chords.is_empty()
                                            && widgets::icon_button(
                                                ui,
                                                icon::TRASH,
                                                t!("Quitar el atajo"),
                                                None,
                                                true,
                                            )
                                            .clicked()
                                        {
                                            cleared = Some((self.shortcut_context, command));
                                        }
                                        let (glyph, tip) = if capturing {
                                            (icon::X, t!("Cancelar la captura"))
                                        } else {
                                            (icon::PENCIL_SIMPLE, t!("Asignar un atajo"))
                                        };
                                        if widgets::icon_button(ui, glyph, tip, None, true)
                                            .clicked()
                                        {
                                            self.shortcut_capture =
                                                if capturing { None } else { Some(command) };
                                        }
                                    },
                                );
                            });
                        }
                    });
                ui.add_space(theme::space::SM);
                ui.label(
                    egui::RichText::new(
                        t!("Los atajos se guardan como diferencias sobre los de fábrica en hotkeys.json."),
                    )
                    .size(12.0)
                    .color(tokens.text_weak),
                );
                if let Some(command) = self.shortcut_capture {
                    ctx.input_mut(crate::numpad::synthesize_multiply);
                    let captured = ctx.input(KeyChord::capture);
                    if let Some(chord) = captured {
                        assigned = Some((self.shortcut_context, command, chord));
                    }
                    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                        self.shortcut_capture = None;
                    }
                    ctx.request_repaint();
                }
            });
        self.shortcuts_open = open;
        if let Some((context, command, chord)) = assigned {
            self.shortcuts.assign(context, command, chord);
            self.shortcut_capture = None;
            self.shortcut_message = Some(format!("{}: {}", command.label(), chord.label()));
            save_now = true;
        }
        if let Some((context, command)) = cleared {
            self.shortcuts.clear(context, command);
            self.shortcut_message = Some(tf!("{command}: sin atajo", command = command.label()));
            save_now = true;
        }
        if reset {
            self.shortcuts.reset_to_defaults();
            self.shortcut_message = Some(t!("Atajos restaurados por omisión").to_owned());
            save_now = true;
        }
        if save_now {
            match self.shortcuts.save_default() {
                Ok(path) => {
                    self.shortcut_message = Some(tf!("Guardado en {path}", path = path.display()));
                }
                Err(e) => {
                    self.core.error = Some(tf!("No se pudieron guardar los atajos:\n{e}", e = e))
                }
            }
        }
    }
}
