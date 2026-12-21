//! Part of the main window: tools window.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

impl SnapCueApp {
    /// "Editing tools" window: Shift times, Find
    /// and replace, `[V4+ Styles]` style manager and resolution resampling
    /// (`PlayResX`×`PlayResY`).
    pub(super) fn tools_tab(&mut self, ui: &mut egui::Ui) {
        let has_project = self.core.has_project();
        let current_res = self.core.script_resolution();
        let mut do_find = false;
        let mut do_next = false;
        let mut do_prev = false;
        let mut do_replace_one = false;
        let mut do_replace_all = false;
        let mut preview = false;
        let mut do_resample = false;

        if !has_project {
            widgets::empty_state(
                ui,
                icon::WRENCH,
                t!("Sin proyecto"),
                t!("Abre o crea un documento de subtítulos para usar las herramientas."),
            );
            return;
        }
        widgets::collapsible(
            ui,
            "tools-find",
            icon::MAGNIFYING_GLASS,
            t!("Buscar y reemplazar"),
            true,
            |ui| {
                widgets::form_row(ui, t!("Buscar"), |ui| {
                    let find = ui.add(
                        egui::TextEdit::singleline(&mut self.tools.find_text)
                            .id(egui::Id::new("subtitle-find-text"))
                            .desired_width(ui.available_width()),
                    );
                    if std::mem::take(&mut self.tools.focus_find) {
                        find.request_focus();
                    }
                });
                widgets::form_row(ui, t!("Reemplazar"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tools.replace_text)
                            .id(egui::Id::new("subtitle-replace-text"))
                            .desired_width(ui.available_width()),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    for (field, label) in [
                        (snapcue_editor::SearchField::Text, t!("Texto")),
                        (snapcue_editor::SearchField::Style, t!("Estilo")),
                        (snapcue_editor::SearchField::Actor, t!("Actor")),
                        (snapcue_editor::SearchField::Effect, t!("Efecto")),
                    ] {
                        if widgets::chip(ui, label, self.tools.search_field == field).clicked() {
                            self.tools.search_field = field;
                        }
                    }
                });
                ui.add_space(theme::space::SM);
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.tools.match_case, t!("Mayús/minús"));
                    ui.checkbox(&mut self.tools.ignore_accents, t!("Ignorar acentos"));
                    ui.checkbox(&mut self.tools.whole_word, t!("Palabra completa"));
                    ui.checkbox(&mut self.tools.use_regex, t!("Regex"));
                    ui.checkbox(&mut self.tools.skip_tags, t!("Omitir tags {\\...}"))
                        .on_hover_text(t!(
                            "Si se desmarca, la búsqueda incluye el texto crudo, como \\pos o \\an8."
                        ));
                    ui.checkbox(&mut self.tools.search_selected_only, t!("Solo selección"));
                });
                ui.add_space(theme::space::SM);
                match self.search_feedback() {
                    Ok(label) if !label.is_empty() => {
                        ui.label(egui::RichText::new(label).strong());
                    }
                    Err(message) => {
                        ui.label(
                            egui::RichText::new(message)
                                .color(theme::current(ui.ctx()).warning),
                        );
                    }
                    _ => {}
                }
                ui.horizontal_wrapped(|ui| {
                    let can_search = !self.tools.find_text.is_empty();
                    if ui
                        .add_enabled(can_search, egui::Button::new(t!("Anterior")))
                        .clicked()
                    {
                        do_prev = true;
                    }
                    if ui
                        .add_enabled(can_search, egui::Button::new(t!("Siguiente")))
                        .clicked()
                    {
                        do_next = true;
                    }
                    if ui
                        .add_enabled(can_search, egui::Button::new(t!("Buscar y seleccionar")))
                        .clicked()
                    {
                        do_find = true;
                    }
                    if ui
                        .add_enabled(can_search, egui::Button::new(t!("Reemplazar actual")))
                        .clicked()
                    {
                        do_replace_one = true;
                    }
                    if ui
                        .add_enabled(can_search, egui::Button::new(t!("Reemplazar todas")))
                        .clicked()
                    {
                        do_replace_all = true;
                    }
                    if ui.add_enabled(can_search, egui::Button::new(icon::EYE))
                        .on_hover_text(t!("Previsualizar cambios")).clicked() {
                        preview = true;
                    }
                });
            },
        );

        widgets::collapsible(
            ui,
            "tools-shift",
            icon::CLOCK_COUNTER_CLOCKWISE,
            t!("Desplazar tiempos"),
            true,
            |ui| self.shift_section(ui),
        );

        widgets::collapsible(
            ui,
            "tools-resample",
            icon::ARROWS_OUT,
            t!("Remuestrear resolución"),
            false,
            |ui| {
                if let Some((rx, ry)) = current_res {
                    ui.label(
                        egui::RichText::new(tf!(
                            "Resolución actual del script: {rx} × {ry}",
                            rx = rx,
                            ry = ry
                        ))
                        .color(theme::current(ui.ctx()).text_weak),
                    );
                }
                widgets::form_row(ui, t!("Destino"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tools.resample_x)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(64.0),
                    );
                    ui.label("×");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tools.resample_y)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(64.0),
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    for (px, py, label) in [
                        ("1280", "720", "720p"),
                        ("1920", "1080", "1080p"),
                        ("3840", "2160", "4K"),
                    ] {
                        if widgets::chip(ui, label, false).clicked() {
                            self.tools.resample_x = px.to_owned();
                            self.tools.resample_y = py.to_owned();
                        }
                    }
                });
                ui.add_space(theme::space::SM);
                if ui.button(t!("Remuestrear")).clicked() {
                    do_resample = true;
                }
            },
        );

        if do_next {
            self.search_step(true);
        }
        if do_prev {
            self.search_step(false);
        }
        if do_find {
            self.search_find_all();
        }
        if do_replace_one {
            self.search_replace(false);
        }
        if preview {
            let query = self.search_query();
            let scope = self.take_search_scope();
            if let Some(doc) = self.core.document() {
                match snapcue_editor::preview_changes(&doc.lines, &query, &self.tools.replace_text, scope.as_deref()) {
                    Ok(changes) => self.review.preview(self.core.doc_key(), &doc.lines, changes, query.field),
                    Err(e) => self.core.error = Some(e.to_string()),
                }
            }
        }
        if do_replace_all {
            self.search_replace(true);
        }
        if do_resample {
            match (
                self.tools.resample_x.trim().parse::<u32>(),
                self.tools.resample_y.trim().parse::<u32>(),
            ) {
                (Ok(tx), Ok(ty)) => {
                    if let Err(e) = self.core.resample_resolution(tx, ty) {
                        self.core.error = Some(tf!("Remuestreo:\n{e}", e = e));
                    }
                }
                _ => {
                    self.core.status = t!("Remuestreo: resolución inválida").to_owned();
                }
            }
        }
    }

    fn search_query(&self) -> snapcue_editor::SearchQuery {
        snapcue_editor::SearchQuery {
            find: self.tools.find_text.clone(),
            field: self.tools.search_field,
            match_case: self.tools.match_case,
            use_regex: self.tools.use_regex,
            skip_tags: self.tools.skip_tags,
            exact: false,
            whole_word: self.tools.whole_word,
            ignore_accents: self.tools.ignore_accents,
        }
    }

    fn selection_fingerprint(&self) -> u64 {
        let mut hash = self.core.selection.active.unwrap_or(0);
        hash = hash.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for id in &self.core.selection.selected {
            hash = hash.wrapping_mul(0x1000_0000_01B3).wrapping_add(*id);
        }
        hash ^ ((self.core.selection.selected.len() as u64) << 32)
    }

    /// `None` searches the whole document. A selection scope stays put while next/previous
    /// reduces the visible selection to the current match.
    fn take_search_scope(&mut self) -> Option<Vec<u64>> {
        if !self.tools.search_selected_only {
            self.tools.nav_scope.clear();
            self.tools.nav_scope_stamp = None;
            return None;
        }
        let stamp = self.selection_fingerprint();
        if self.tools.nav_scope_stamp != Some(stamp) {
            self.tools.nav_scope = self.core.selection.selected.iter().copied().collect();
        }
        Some(self.tools.nav_scope.clone())
    }

    fn peek_scope(&self) -> Option<Vec<u64>> {
        if !self.tools.search_selected_only {
            return None;
        }
        let stamp = self.selection_fingerprint();
        if self.tools.nav_scope_stamp == Some(stamp) && !self.tools.nav_scope.is_empty() {
            return Some(self.tools.nav_scope.clone());
        }
        Some(self.core.selection.selected.iter().copied().collect())
    }

    /// Counter «3 de 12», or the reason the query cannot be compiled. Computed again only when the document, the
    /// query, the selection or the scope changed (it used to copy and search every line on every frame).
    fn search_feedback(&mut self) -> Result<String, String> {
        if self.tools.find_text.is_empty() {
            return Ok(String::new());
        }
        let only = self.peek_scope();
        let key = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            self.core.doc_key().hash(&mut hasher);
            self.tools.find_text.hash(&mut hasher);
            (self.tools.search_field as u8).hash(&mut hasher);
            (
                self.tools.match_case,
                self.tools.use_regex,
                self.tools.skip_tags,
                self.tools.whole_word,
                self.tools.ignore_accents,
            )
                .hash(&mut hasher);
            only.hash(&mut hasher);
            self.selection_fingerprint().hash(&mut hasher);
            (crate::i18n::current() as u8).hash(&mut hasher);
            hasher.finish()
        };
        if let Some((cached, result)) = self.tools.feedback.as_ref() {
            if *cached == key {
                return result.clone();
            }
        }
        let result = self.compute_search_feedback(only.as_deref());
        self.tools.feedback = Some((key, result.clone()));
        result
    }

    fn compute_search_feedback(&self, only: Option<&[u64]>) -> Result<String, String> {
        let Some(document) = self.core.document() else {
            return Ok(String::new());
        };
        match snapcue_editor::find_all(&document.lines, &self.search_query(), only) {
            Ok(matches) => {
                let total = matches.len();
                let n = self
                    .core
                    .selection
                    .active
                    .and_then(|id| matches.iter().position(|found| *found == id))
                    .map(|index| index + 1)
                    .unwrap_or(0);
                Ok(tf!("{n} de {total}", n = n, total = total))
            }
            Err(err) => Err(err.to_string()),
        }
    }

    pub(super) fn search_step(&mut self, forward: bool) {
        if self.tools.find_text.is_empty() {
            self.core.status = if forward {
                t!("Buscar siguiente: escribe algo en Buscar").to_owned()
            } else {
                t!("Buscar anterior: escribe algo en Buscar").to_owned()
            };
            return;
        }
        let query = self.search_query();
        let scope = self.take_search_scope();
        match self.core.select_match_step_in(&query, forward, scope.as_deref()) {
            Ok(1) => {
                self.tools.nav_scope_stamp = Some(self.selection_fingerprint());
                if let Some(id) = self.core.selection.active {
                    self.grid_center_on = Some(id);
                }
            }
            Ok(_) => {
                self.tools.nav_scope_stamp = Some(self.selection_fingerprint());
            }
            Err(err) => {
                self.core.error = Some(if forward {
                    tf!("Buscar siguiente:\n{e}", e = err)
                } else {
                    tf!("Buscar anterior:\n{e}", e = err)
                });
            }
        }
    }

    fn search_find_all(&mut self) {
        if self.tools.find_text.is_empty() {
            return;
        }
        let query = self.search_query();
        let scope = self.take_search_scope();
        if let Err(err) = self.core.find_and_select_in(&query, scope.as_deref()) {
            self.core.error = Some(tf!("Buscar / reemplazar:\n{e}", e = err));
            return;
        }
        self.tools.nav_scope.clear();
        self.tools.nav_scope_stamp = None;
        if let Some(id) = self.core.selection.active {
            self.grid_center_on = Some(id);
        }
    }

    fn search_replace(&mut self, all: bool) {
        if self.tools.find_text.is_empty() {
            self.core.status = t!("Buscar siguiente: escribe algo en Buscar").to_owned();
            return;
        }
        let query = self.search_query();
        let scope = self.take_search_scope();
        let replace = self.tools.replace_text.clone();
        let result = if all {
            self.core.replace_all_in(&query, &replace, scope.as_deref())
        } else {
            self.core.replace_current_match(&query, &replace, scope.as_deref())
        };
        if let Err(err) = result {
            self.core.error = Some(tf!("Buscar / reemplazar:\n{e}", e = err));
        }
    }
}
