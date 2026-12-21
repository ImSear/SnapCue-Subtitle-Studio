//! Command palette (Ctrl+Shift+P): searches for and runs any command,
//! opens a tool or switches workspace.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Entry {
    Command(Command),
    Tab(DockTab),
    Workspace(Workspace),
}

use crate::subtext::fold;

/// `text` cut with a trailing «…» so that it is at most `max_width` wide (empty when not even the mark fits).
fn ellipsize(painter: &egui::Painter, text: &str, font: &egui::FontId, max_width: f32) -> String {
    let width = |value: &str| painter.layout_no_wrap(value.to_owned(), font.clone(), egui::Color32::WHITE).size().x;
    if width(text) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut low, mut high) = (0usize, chars.len());
    while low < high {
        let middle = (low + high).div_ceil(2);
        let candidate: String = chars[..middle].iter().collect::<String>().trim_end().to_owned() + "…";
        if width(&candidate) <= max_width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    if low == 0 {
        return String::new();
    }
    chars[..low].iter().collect::<String>().trim_end().to_owned() + "…"
}

/// All the search words must appear in the text.
fn matches(query: &str, text: &str) -> bool {
    let text = fold(text);
    fold(query)
        .split_whitespace()
        .all(|word| text.contains(word))
}

impl SnapCueApp {
    pub(super) fn palette_entries(&self) -> Vec<(Entry, String, String)> {
        let mut entries = Vec::new();
        for workspace in Workspace::ALL {
            entries.push((
                Entry::Workspace(workspace),
                tf!(
                    "{icon}  Espacio de trabajo: {name}",
                    icon = workspace.icon(),
                    name = workspace.label()
                ),
                workspace.description().to_owned(),
            ));
        }
        for tab in DockTab::ALL {
            entries.push((
                Entry::Tab(tab),
                tf!(
                    "{icon}  Abrir {title}",
                    icon = tab.icon(),
                    title = tab.title()
                ),
                tab.description().to_owned(),
            ));
        }
        for command in Command::ALL {
            entries.push((
                Entry::Command(command),
                command.label().to_owned(),
                self.shortcuts.label(command),
            ));
        }
        entries
    }

    /// Shortcut of the palette. It must be consumed BEFORE the command shortcuts: with
    /// `matches_logically`, Ctrl+P (play) would also match
    /// Ctrl+Shift+P and take the keypress.
    pub(super) fn palette_hotkey(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| {
            input.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::P,
            )
        }) {
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
            self.palette_index = 0;
            self.palette_fresh = true;
        }
    }

    pub(super) fn palette_window(&mut self, ctx: &egui::Context) {
        if !self.palette_open {
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.palette_open = false;
            return;
        }
        let tokens = theme::current(ctx);
        let query = self.palette_query.clone();
        let visible: Vec<(Entry, String, String)> = self
            .palette_entries()
            .into_iter()
            .filter(|(_, label, detail)| {
                query.trim().is_empty() || matches(&query, &format!("{label} {detail}"))
            })
            .take(10)
            .collect();
        let count = visible.len();
        if count == 0 {
            self.palette_index = 0;
        } else {
            self.palette_index = self.palette_index.min(count - 1);
        }
        let (down, up, enter) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::Enter),
            )
        });
        if down && count > 0 {
            self.palette_index = (self.palette_index + 1) % count;
        }
        if up && count > 0 {
            self.palette_index = (self.palette_index + count - 1) % count;
        }
        let mut chosen: Option<Entry> = None;
        if enter {
            chosen = visible.get(self.palette_index).map(|(entry, _, _)| *entry);
        }
        egui::Area::new(egui::Id::new("command-palette"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 84.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border_strong))
                    .corner_radius(tokens.radius_lg)
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(540.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(icon::MAGNIFYING_GLASS)
                                    .size(18.0)
                                    .color(tokens.text_weak),
                            );
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut self.palette_query)
                                    .hint_text(t!(
                                        "Escribe un comando, herramienta o espacio de trabajo…"
                                    ))
                                    .desired_width(f32::INFINITY),
                            );
                            if self.palette_fresh {
                                edit.request_focus();
                                self.palette_fresh = false;
                            }
                            if edit.changed() {
                                self.palette_index = 0;
                            }
                        });
                        ui.add_space(theme::space::SM);
                        if visible.is_empty() {
                            ui.label(
                                egui::RichText::new(t!("Sin coincidencias"))
                                    .color(tokens.text_weak),
                            );
                        }
                        for (index, (entry, label, detail)) in visible.iter().enumerate() {
                            let selected = index == self.palette_index;
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 30.0),
                                egui::Sense::click(),
                            );
                            let enabled = match entry {
                                Entry::Command(command) => self.command_enabled(*command),
                                _ => true,
                            };
                            if selected || response.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    egui::CornerRadius::same(tokens.radius),
                                    if selected {
                                        tokens.accent_soft
                                    } else {
                                        tokens.surface_hover
                                    },
                                );
                            }
                            let color = if enabled {
                                tokens.text
                            } else {
                                tokens.text_faint
                            };
                            let label_font = egui::FontId::proportional(14.0);
                            let detail_font = egui::FontId::proportional(12.0);
                            let label_width = ui.painter().layout_no_wrap(label.clone(), label_font.clone(), color).size().x;
                            ui.painter().text(
                                egui::pos2(rect.left() + 10.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                label_font,
                                color,
                            );
                            // The description takes what the title leaves free and ends in «…» instead of running over it.
                            let room = (rect.width() - 10.0 - label_width - 10.0 - 16.0).max(0.0);
                            let detail = ellipsize(ui.painter(), detail, &detail_font, room);
                            ui.painter().text(
                                egui::pos2(rect.right() - 10.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                detail,
                                detail_font,
                                tokens.text_weak,
                            );
                            if response.clicked() {
                                chosen = Some(*entry);
                            }
                        }
                        ui.add_space(theme::space::SM);
                        widgets::field_label(
                            ui,
                            t!("↑↓ para moverte · Intro para ejecutar · Esc para cerrar"),
                        );
                    });
            });
        if let Some(entry) = chosen {
            self.palette_open = false;
            match entry {
                Entry::Command(command) => {
                    if self.command_enabled(command) {
                        self.run_command(command, ctx);
                    } else {
                        self.core.status = tf!(
                            "«{command}» no está disponible ahora",
                            command = command.label()
                        );
                    }
                }
                Entry::Tab(tab) => self.focus_tab(tab),
                Entry::Workspace(workspace) => self.apply_workspace(workspace),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_removes_accents_and_case() {
        assert_eq!(fold("Edición Vídeo ÑANDÚ"), "edicion video nandu");
    }

    #[test]
    fn a_long_description_is_cut_with_an_ellipsis_to_the_room_left() {
        let ctx = egui::Context::default();
        let mut checked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let font = egui::FontId::proportional(12.0);
            let width = |text: &str| painter.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE).size().x;
            let text = "Large timeline: dialogue on tracks over the waveform, with time and amplitude zoom";
            assert_eq!(ellipsize(&painter, text, &font, 10_000.0), text, "it fits: untouched");
            let cut = ellipsize(&painter, text, &font, 150.0);
            assert!(cut.ends_with('…') && cut.chars().count() < text.chars().count(), "{cut}");
            assert!(width(&cut) <= 150.0, "{cut} is {}", width(&cut));
            assert_eq!(ellipsize(&painter, text, &font, 2.0), "", "no room, nothing is drawn");
            checked = true;
        });
        assert!(checked);
    }

    #[test]
    fn every_word_must_match_in_any_order() {
        assert!(matches("guardar", "Guardar como…"));
        assert!(matches("como guard", "Guardar como…"));
        assert!(matches("EDICION", "Herramientas de edición"));
        assert!(!matches("zzz", "Guardar"));
        assert!(matches("", "cualquiera"));
    }
}
