//! Editing several selected lines at once: add text or tags at the start or the end of each line, replace text and
//! remove override tags. Each action is one undo step.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

/// Text of every line with `add` at its start.
pub(super) fn prepend(text: &str, add: &str) -> String {
    format!("{add}{text}")
}

/// Text of every line with `add` at its end.
pub(super) fn append(text: &str, add: &str) -> String {
    format!("{text}{add}")
}

/// Every occurrence of `find` replaced by `with` (case-sensitive, literal).
pub(super) fn replace_all(text: &str, find: &str, with: &str) -> String {
    if find.is_empty() { text.to_owned() } else { text.replace(find, with) }
}

/// The text without its `{…}` override blocks (line breaks `\N` stay).
pub(super) fn strip_overrides(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// The selected lines' text inside `open … close` (a whole-line format such as `{\i1}…{\i0}`).
pub(super) fn wrap(text: &str, open: &str, close: &str) -> String {
    format!("{open}{text}{close}")
}

/// What the «several lines» row does with its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MultiMode {
    #[default]
    Prepend,
    Append,
    /// Every selected line gets exactly this text.
    SetText,
    Replace,
}

impl MultiMode {
    pub(super) const ALL: [MultiMode; 4] = [Self::Prepend, Self::Append, Self::SetText, Self::Replace];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Prepend => t!("Añadir al principio"),
            Self::Append => t!("Añadir al final"),
            Self::SetText => t!("Sustituir todo el texto"),
            Self::Replace => t!("Buscar y reemplazar"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::SetText => t!("Texto nuevo para todas"),
            _ => t!("Texto o etiqueta, p. ej. {\\an8}"),
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Prepend => t!("añadido al principio"),
            Self::Append => t!("añadido al final"),
            Self::SetText => t!("texto sustituido"),
            Self::Replace => t!("texto reemplazado"),
        }
    }
}

impl SnapCueApp {
    /// Applies `edit` to the text of every selected line (the selection, or the active line) in one undo step.
    pub(super) fn edit_selected_texts(&mut self, edit: impl Fn(&str) -> String) -> usize {
        let ids = self.meta_targets();
        let edits: Vec<(u64, String)> = {
            let Some(document) = self.core.document() else {
                return 0;
            };
            document
                .lines
                .iter()
                .filter(|line| ids.contains(&line.id))
                .filter_map(|line| {
                    let text = edit(&line.text);
                    (text != line.text).then_some((line.id, text))
                })
                .collect()
        };
        if edits.is_empty() {
            return 0;
        }
        if let Some((_, text)) = edits.iter().find(|(id, _)| Some(*id) == self.core.selection.active) {
            self.text_buf = text.clone();
        }
        self.core.update_texts(&edits);
        self.buf_revision = super::doc_stamp(self.core.doc_key());
        edits.len()
    }

    /// One compact row shown above the text box when several lines are selected: what to do, its text and «Apply».
    /// It stays a single row so the text box keeps its room.
    pub(super) fn multi_edit_card(&mut self, ui: &mut egui::Ui) {
        let count = self.meta_targets().len();
        if count < 2 {
            return;
        }
        let tokens = theme::current(ui.ctx());
        let mut action: Option<Box<dyn Fn(&str) -> String>> = None;
        let mut description = String::new();
        egui::Frame::new()
            .fill(tokens.surface_high)
            .stroke(egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.55)))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                // Below about 300 px the mode list keeps its own row and the text, «Apply» and the eraser go below.
                let narrow = ui.available_width() < 300.0;
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(tf!("{count} líneas", count = count)).strong().color(tokens.accent))
                        .on_hover_text(t!(
                            "Lo que apliques aquí cambia todas las líneas seleccionadas a la vez (un solo paso de deshacer)."
                        ));
                    // The mode list gives up width first, so the text, «Apply» and the eraser stay on this row in a
                    // narrow area (the row used to push past the panel's edge and hide «Apply»).
                    let combo_width = if narrow {
                        (ui.available_width() - 12.0).clamp(60.0, 150.0)
                    } else {
                        (ui.available_width() - 200.0).clamp(70.0, 150.0)
                    };
                    widgets::bounded(ui, combo_width, |ui| {
                        egui::ComboBox::from_id_salt("multi-mode")
                            .width(combo_width)
                            .truncate()
                            .selected_text(self.multi_mode.label())
                            .show_ui(ui, |ui| {
                                for mode in MultiMode::ALL {
                                    ui.selectable_value(&mut self.multi_mode, mode, mode.label());
                                }
                            });
                    });
                    if narrow {
                        ui.end_row();
                    }
                    let mode = self.multi_mode;
                    let apply_label = t!("Aplicar");
                    let ready = match mode {
                        MultiMode::Replace => !self.multi_find.is_empty(),
                        _ => !self.multi_add.is_empty(),
                    };
                    // Laid out from the right: eraser, «Apply», then the field(s) take exactly what is left.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(
                            ui,
                            icon::ERASER,
                            t!("Quitar etiquetas {…}"),
                            None,
                            true,
                        )
                        .clicked()
                        {
                            action = Some(Box::new(strip_overrides));
                            description = t!("etiquetas quitadas").to_owned();
                        }
                        let clicked = ui
                            .add_enabled(ready, egui::Button::new(apply_label))
                            .on_hover_text(tf!("{what} en las {count} líneas", what = mode.label(), count = count))
                            .clicked();
                        let room = ui.available_width().max(40.0);
                        let submitted = if mode == MultiMode::Replace {
                            let half = (room / 2.0 - 4.0).max(20.0);
                            let with = ui.add(
                                egui::TextEdit::singleline(&mut self.multi_replace)
                                    .id_salt("multi-replace")
                                    .desired_width(half)
                                    .hint_text(t!("Reemplazar por")),
                            );
                            let find = ui.add(
                                egui::TextEdit::singleline(&mut self.multi_find)
                                    .id_salt("multi-find")
                                    .desired_width(half)
                                    .hint_text(t!("Buscar")),
                            );
                            (find.lost_focus() || with.lost_focus())
                                && ui.input(|input| input.key_pressed(egui::Key::Enter))
                        } else {
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut self.multi_add)
                                    .id_salt("multi-add")
                                    .desired_width(room)
                                    .hint_text(mode.hint()),
                            );
                            field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
                        };
                        if ready && (clicked || submitted) {
                            let add = self.multi_add.clone();
                            let (find, with) = (self.multi_find.clone(), self.multi_replace.clone());
                            action = Some(match mode {
                                MultiMode::Prepend => Box::new(move |text| prepend(text, &add)),
                                MultiMode::Append => Box::new(move |text| append(text, &add)),
                                MultiMode::SetText => Box::new(move |_| add.clone()),
                                MultiMode::Replace => Box::new(move |text| replace_all(text, &find, &with)),
                            });
                            description = mode.done().to_owned();
                        }
                    });
                });
            });
        ui.add_space(theme::space::XS);
        if let Some(edit) = action {
            let changed = self.edit_selected_texts(edit);
            self.core.say(
                StatusKind::Success,
                tf!("{count} línea(s): {what}", count = changed, what = description),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_operations() {
        assert_eq!(prepend("Hola", "{\\an1}"), "{\\an1}Hola");
        assert_eq!(append("Hola", "!"), "Hola!");
        assert_eq!(replace_all("a-b-c", "-", "+"), "a+b+c");
        assert_eq!(replace_all("abc", "", "x"), "abc");
        assert_eq!(strip_overrides("{\\an8\\pos(1,2)}Ho{\\i1}la{\\i0}\\Nmundo"), "Hola\\Nmundo");
        assert_eq!(wrap("Hola", "{\\i1}", "{\\i0}"), "{\\i1}Hola{\\i0}");
    }
}
