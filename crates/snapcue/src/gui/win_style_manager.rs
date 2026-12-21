//! Style manager: on the left the **global library** of
//! styles (catalogs saved in the user's profile) and on the right the **styles of the current
//! script**. They are copied in both directions, with optional resampling if the resolutions differ, and
//! the styles on each side are managed (new, edit, duplicate, delete, move, import, export).
//! Includes the **resolution resampling** dialog for the script.

use crate::{t, tf};
use super::win_styles::{StyleDraft, draft_editor, outlined_text, trim_number};
use super::*;
use crate::style_library::{self, LibraryStyle, StyleLibrary};
use crate::widgets;
use egui_phosphor::regular as icon;
use snapcue_editor::{
    AspectMode, ConflictPolicy, ResampleOptions, StyleDef, default_style_format, delete_style_reassign, duplicate_style, import_styles,
    move_style, play_res, resample_document, styles_of,
};
use std::path::PathBuf;

/// Conflict policy chosen in the interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Conflict {
    Skip,
    Overwrite,
    Rename,
}

impl Conflict {
    pub(super) fn policy(self) -> ConflictPolicy {
        match self {
            Conflict::Skip => ConflictPolicy::Skip,
            Conflict::Overwrite => ConflictPolicy::Overwrite,
            Conflict::Rename => ConflictPolicy::Rename,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Conflict::Skip => t!("Omitir"),
            Conflict::Overwrite => t!("Sobrescribir"),
            Conflict::Rename => t!("Renombrar"),
        }
    }
}

/// Library style being edited.
pub(super) struct LibEdit {
    pub catalog: String,
    /// `None` = new style.
    original: Option<String>,
    draft: StyleDraft,
    res: (u32, u32),
}

/// Deletion of a script style, pending the choice of its replacement.
pub(super) struct PendingDelete {
    name: String,
    replacement: String,
}

pub(super) struct StyleManager {
    pub open: bool,
    pub catalog: String,
    pub lib_sel: Vec<String>,
    pub doc_sel: Vec<String>,
    lib_anchor: Option<String>,
    doc_anchor: Option<String>,
    pub resample_on_copy: bool,
    pub conflict: Conflict,
    /// Text of the new / renamed catalog name (if one is in progress).
    catalog_name: Option<(bool, String)>,
    lib_edit: Option<LibEdit>,
    pending_delete: Option<PendingDelete>,
    pub message: Option<String>,
}

impl Default for StyleManager {
    fn default() -> Self {
        Self {
            open: false,
            catalog: String::new(),
            lib_sel: Vec::new(),
            doc_sel: Vec::new(),
            lib_anchor: None,
            doc_anchor: None,
            resample_on_copy: true,
            conflict: Conflict::Overwrite,
            catalog_name: None,
            lib_edit: None,
            pending_delete: None,
            message: None,
        }
    }
}

/// Script resolution resampling dialog.
pub(super) struct ResampleDialog {
    pub from: (u32, u32),
    pub to: (u32, u32),
    pub aspect: AspectMode,
    pub scale_borders: bool,
    pub rescale_tags: bool,
}

/// Actions gathered while drawing and executed afterwards (outside the interface borrows).
enum Action {
    CopyToDoc(Vec<String>),
    CopyFromDoc(Vec<String>),
    LibNew,
    LibEdit(String),
    LibDuplicate(String),
    LibDelete(Vec<String>),
    LibMove(String, i32),
    DocNew,
    DocEdit(String),
    DocDuplicate(String),
    DocDelete(String),
    DocMove(String, i32),
    ImportAss,
    ExportAss,
    ImportScript,
    CatalogCreate(String),
    CatalogRename(String),
    CatalogDelete,
    CatalogDuplicate,
    SetDefault(String, bool),
    OpenResample,
}

pub(super) fn to_def(draft: &StyleDraft) -> Option<StyleDef> {
    StyleDef::parse(&draft.to_line(), &default_style_format()).ok()
}

fn to_draft(def: &StyleDef) -> StyleDraft {
    StyleDraft::from_line(&def.to_line(&default_style_format()))
}

/// Selection with Ctrl (toggle) and Shift (range from the anchor).
fn click_select(selection: &mut Vec<String>, anchor: &mut Option<String>, names: &[String], clicked: &str, modifiers: egui::Modifiers) {
    if modifiers.shift {
        if let Some(from) = anchor.as_ref().and_then(|a| names.iter().position(|n| n == a)) {
            if let Some(to) = names.iter().position(|n| n == clicked) {
                let (a, b) = (from.min(to), from.max(to));
                *selection = names[a..=b].to_vec();
                return;
            }
        }
    }
    if modifiers.command || modifiers.ctrl {
        if let Some(i) = selection.iter().position(|n| n == clicked) {
            selection.remove(i);
        } else {
            selection.push(clicked.to_owned());
        }
    } else {
        *selection = vec![clicked.to_owned()];
    }
    *anchor = Some(clicked.to_owned());
}

/// Style row: shows "Aa", the name, font·size and a text on the right.
fn style_row(ui: &mut egui::Ui, def: &StyleDef, right: &str, selected: bool, tokens: &theme::Tokens) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let fill = if selected {
        tokens.accent_soft
    } else if response.hovered() {
        tokens.surface_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    painter.rect_filled(rect, 4.0, fill);
    let sample = egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 3.0), egui::vec2(40.0, 28.0));
    painter.rect_filled(sample, 4.0, egui::Color32::from_rgb(40, 46, 58));
    outlined_text(&painter, sample.center(), "Aa", egui::FontId::proportional(17.0), &to_draft(def));
    painter.text(
        egui::pos2(sample.right() + 10.0, rect.center().y - 8.0),
        egui::Align2::LEFT_CENTER,
        &def.name,
        egui::FontId::proportional(13.5),
        tokens.text,
    );
    painter.text(
        egui::pos2(sample.right() + 10.0, rect.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        format!("{} · {}", def.fontname, trim_number(def.fontsize)),
        egui::FontId::proportional(11.0),
        tokens.text_weak,
    );
    painter.text(
        egui::pos2(rect.right() - 8.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        right,
        egui::FontId::proportional(11.0),
        tokens.text_weak,
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, tf!("Estilo {name}", name = def.name)));
    response
}

impl SnapCueApp {
    /// Opens the library (once) and returns a readable error if it cannot.
    fn ensure_style_library(&mut self) -> bool {
        if self.style_lib.is_some() {
            return true;
        }
        let opened = match &self.style_lib_dir {
            Some(dir) => StyleLibrary::open(dir),
            None => StyleLibrary::open_default(),
        };
        match opened {
            Ok(lib) => {
                if self.style_mgr.catalog.is_empty() {
                    self.style_mgr.catalog = lib.defaults().default_catalog.clone();
                }
                self.style_lib = Some(lib);
                true
            }
            Err(e) => {
                self.core.error = Some(tf!("No se pudieron abrir los estilos guardados:\n{e}", e = e));
                self.style_mgr.open = false;
                false
            }
        }
    }

    /// Opens the style manager.
    pub(super) fn open_style_manager(&mut self) {
        if self.ensure_style_library() {
            self.style_mgr.open = true;
        }
    }

    /// Opens the resampling dialog with the script's current resolution.
    pub(super) fn open_resample_dialog(&mut self) {
        let from = self.core.script_resolution().unwrap_or((384, 288));
        let to = self
            .core
            .video
            .as_ref()
            .map(|v| (v.info().width, v.info().height))
            .filter(|r| r.0 > 0 && r.1 > 0 && *r != from)
            .unwrap_or((1920, 1080));
        self.resample_dlg = Some(ResampleDialog { from, to, aspect: AspectMode::Stretch, scale_borders: true, rescale_tags: true });
    }

    /// Style manager (wide modal window).
    pub(super) fn style_manager_window(&mut self, ctx: &egui::Context) {
        if !self.style_mgr.open || !self.ensure_style_library() {
            return;
        }
        let tokens = theme::current(ctx);
        let catalogs = self.style_lib.as_ref().map(|l| l.catalogs()).unwrap_or_default();
        if !catalogs.iter().any(|c| c.name.eq_ignore_ascii_case(&self.style_mgr.catalog)) {
            self.style_mgr.catalog = catalogs.first().map(|c| c.name.clone()).unwrap_or_default();
        }
        let catalog = self.style_mgr.catalog.clone();
        let lib_styles: Vec<LibraryStyle> = self.style_lib.as_ref().map(|l| l.styles(&catalog)).unwrap_or_default();
        let doc_styles: Vec<StyleDef> = self.core.document().map(styles_of).unwrap_or_default();
        let doc_res = self.core.document().and_then(play_res);
        let defaults = self.style_lib.as_ref().map(|l| l.defaults().clone());
        let usage: Vec<usize> = doc_styles.iter().map(|s| self.core.style_usage(&s.name)).collect();
        let has_doc = self.core.has_project();
        let lib_names: Vec<String> = lib_styles.iter().map(|s| s.style.name.clone()).collect();
        let doc_names: Vec<String> = doc_styles.iter().map(|s| s.name.clone()).collect();

        let mut action: Option<Action> = None;
        let mut close = false;
        let mgr = &mut self.style_mgr;
        let modifiers = ctx.input(|i| i.modifiers);
        let response = widgets::modal(ctx, "dialog-style-manager", icon::PALETTE, t!("Gestor de estilos"), tokens.accent, 880.0, |ui| {
            ui.columns(2, |cols| {
                // ---------------- Library (left)
                let ui = &mut cols[0];
                widgets::section_header(ui, t!("Estilos guardados"));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("mgr-catalog")
                        .width(190.0)
                        .selected_text(format!("{}  ({})", mgr.catalog, lib_styles.len()))
                        .show_ui(ui, |ui| {
                            for c in &catalogs {
                                if ui.selectable_label(c.name.eq_ignore_ascii_case(&mgr.catalog), format!("{} ({})", c.name, c.styles)).clicked() {
                                    mgr.catalog = c.name.clone();
                                    mgr.lib_sel.clear();
                                }
                            }
                        });
                    if widgets::icon_button(ui, icon::PLUS, t!("Catálogo nuevo"), None, true).clicked() {
                        mgr.catalog_name = Some((true, String::new()));
                    }
                    if widgets::icon_button(ui, icon::PENCIL_SIMPLE, t!("Renombrar catálogo"), None, true).clicked() {
                        mgr.catalog_name = Some((false, mgr.catalog.clone()));
                    }
                    if widgets::icon_button(ui, icon::COPY, t!("Duplicar catálogo"), None, true).clicked() {
                        action = Some(Action::CatalogDuplicate);
                    }
                    if widgets::icon_button(ui, icon::TRASH, t!("Borrar catálogo"), None, catalogs.len() > 1).clicked() {
                        action = Some(Action::CatalogDelete);
                    }
                });
                if let Some((is_new, mut text)) = mgr.catalog_name.take() {
                    let mut keep = true;
                    ui.horizontal(|ui| {
                        let field = ui.add(egui::TextEdit::singleline(&mut text).hint_text(t!("Nombre del catálogo")).desired_width(170.0));
                        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.button(if is_new { t!("Crear") } else { t!("Renombrar") }).clicked() || enter {
                            action = Some(if is_new { Action::CatalogCreate(text.clone()) } else { Action::CatalogRename(text.clone()) });
                            keep = false;
                        }
                        if ui.button(t!("Cancelar")).clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        mgr.catalog_name = Some((is_new, text));
                    }
                }
                egui::Frame::new()
                    .fill(tokens.surface_high)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .corner_radius(tokens.radius)
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("mgr-lib-list").max_height(250.0).min_scrolled_height(250.0).auto_shrink([false, false]).show(ui, |ui| {
                            if lib_styles.is_empty() {
                                ui.add_space(30.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(egui::RichText::new(t!("Catálogo vacío. Copia estilos del guion con «←».")).color(tokens.text_weak));
                                });
                            }
                            for item in &lib_styles {
                                let selected = mgr.lib_sel.contains(&item.style.name);
                                let right = format!("{}×{}", item.play_res.0, item.play_res.1);
                                let row = style_row(ui, &item.style, &right, selected, &tokens);
                                if row.clicked() {
                                    click_select(&mut mgr.lib_sel, &mut mgr.lib_anchor, &lib_names, &item.style.name, modifiers);
                                }
                                if row.double_clicked() {
                                    action = Some(Action::LibEdit(item.style.name.clone()));
                                }
                            }
                        });
                    });
                let one = (mgr.lib_sel.len() == 1).then(|| mgr.lib_sel[0].clone());
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t!("Nuevo")).clicked() {
                        action = Some(Action::LibNew);
                    }
                    if ui.add_enabled(one.is_some(), egui::Button::new(t!("Editar"))).clicked() {
                        action = one.clone().map(Action::LibEdit);
                    }
                    if ui.add_enabled(one.is_some(), egui::Button::new(t!("Duplicar"))).clicked() {
                        action = one.clone().map(Action::LibDuplicate);
                    }
                    if ui.add_enabled(!mgr.lib_sel.is_empty(), egui::Button::new(t!("Borrar"))).clicked() {
                        action = Some(Action::LibDelete(mgr.lib_sel.clone()));
                    }
                    if widgets::icon_button(ui, icon::ARROW_UP, t!("Subir"), None, one.is_some()).clicked() {
                        action = one.clone().map(|n| Action::LibMove(n, -1));
                    }
                    if widgets::icon_button(ui, icon::ARROW_DOWN, t!("Bajar"), None, one.is_some()).clicked() {
                        action = one.clone().map(|n| Action::LibMove(n, 1));
                    }
                });
                if ui
                    .add_enabled(
                        has_doc && !mgr.lib_sel.is_empty(),
                        egui::Button::new(format!("{}  {}", t!("Copiar al guion"), icon::ARROW_RIGHT)).min_size(egui::vec2(ui.available_width(), 28.0)),
                    )
                    .on_hover_text(t!("Copia los estilos seleccionados de los estilos guardados al guion abierto"))
                    .clicked()
                {
                    action = Some(Action::CopyToDoc(mgr.lib_sel.clone()));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button(format!("{}  {}", icon::DOWNLOAD_SIMPLE, t!("Importar .ass…"))).on_hover_text(t!("Añade al catálogo los estilos de un guion")).clicked() {
                        action = Some(Action::ImportAss);
                    }
                    if ui.button(format!("{}  {}", icon::UPLOAD_SIMPLE, t!("Exportar .ass…"))).on_hover_text(t!("Guarda el catálogo como un guion con solo sus estilos")).clicked() {
                        action = Some(Action::ExportAss);
                    }
                });
                // Styles of new scripts.
                if let Some(d) = &defaults {
                    ui.add_space(theme::space::SM);
                    egui::CollapsingHeader::new(t!("Estilos de los guiones nuevos")).id_salt("mgr-defaults").show(ui, |ui| {
                        ui.label(egui::RichText::new(tf!("Catálogo por omisión: {catalog}", catalog = d.default_catalog)).size(11.5).color(tokens.text_weak));
                        let default_catalog_styles: Vec<String> = if d.default_catalog.eq_ignore_ascii_case(&mgr.catalog) {
                            lib_names.clone()
                        } else {
                            Vec::new()
                        };
                        if default_catalog_styles.is_empty() {
                            ui.label(egui::RichText::new(t!("Elige ese catálogo para marcar sus estilos.")).size(11.5).color(tokens.text_weak));
                        }
                        for name in &default_catalog_styles {
                            let mut on = d.new_script_styles.iter().any(|n| n.eq_ignore_ascii_case(name));
                            if ui.checkbox(&mut on, name).changed() {
                                action = Some(Action::SetDefault(name.clone(), on));
                            }
                        }
                        if !d.default_catalog.eq_ignore_ascii_case(&mgr.catalog)
                            && ui.small_button(t!("Usar este catálogo por omisión")).clicked()
                        {
                            action = Some(Action::SetDefault(String::new(), true));
                        }
                    });
                }

                // ---------------- Current script (right)
                let ui = &mut cols[1];
                widgets::section_header(
                    ui,
                    &match doc_res {
                        Some((w, h)) => tf!("Guion actual · {w}×{h}", w = w, h = h),
                        None => t!("Guion actual").to_owned(),
                    },
                );
                // Same height as the catalog selector on the left: style count and resampling.
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Button::new(egui::RichText::new(tf!("Guion abierto  ({count})", count = doc_styles.len())).color(tokens.text_weak))
                            .min_size(egui::vec2(190.0, ui.spacing().interact_size.y))
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                            .sense(egui::Sense::hover()),
                    );
                    if ui
                        .add_enabled(has_doc, egui::Button::new(format!("{}  {}", icon::ARROWS_OUT, t!("Remuestrear guion…"))))
                        .on_hover_text(t!("Cambia la resolución del guion (estilos, márgenes y etiquetas)"))
                        .clicked()
                    {
                        action = Some(Action::OpenResample);
                    }
                });
                egui::Frame::new()
                    .fill(tokens.surface_high)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .corner_radius(tokens.radius)
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("mgr-doc-list").max_height(250.0).min_scrolled_height(250.0).auto_shrink([false, false]).show(ui, |ui| {
                            if !has_doc {
                                ui.add_space(30.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(egui::RichText::new(t!("Abre o crea un guion para ver sus estilos.")).color(tokens.text_weak));
                                });
                            }
                            for (index, def) in doc_styles.iter().enumerate() {
                                let selected = mgr.doc_sel.contains(&def.name);
                                let uses = usage[index];
                                let right = if uses == 1 { t!("1 línea").to_owned() } else { tf!("{uses} líneas", uses = uses) };
                                let row = style_row(ui, def, &right, selected, &tokens);
                                if row.clicked() {
                                    click_select(&mut mgr.doc_sel, &mut mgr.doc_anchor, &doc_names, &def.name, modifiers);
                                }
                                if row.double_clicked() {
                                    action = Some(Action::DocEdit(def.name.clone()));
                                }
                            }
                        });
                    });
                let one = (mgr.doc_sel.len() == 1).then(|| mgr.doc_sel[0].clone());
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(has_doc, egui::Button::new(t!("Nuevo"))).clicked() {
                        action = Some(Action::DocNew);
                    }
                    if ui.add_enabled(one.is_some(), egui::Button::new(t!("Editar"))).clicked() {
                        action = one.clone().map(Action::DocEdit);
                    }
                    if ui.add_enabled(one.is_some(), egui::Button::new(t!("Duplicar"))).clicked() {
                        action = one.clone().map(Action::DocDuplicate);
                    }
                    if ui.add_enabled(one.is_some(), egui::Button::new(t!("Borrar"))).clicked() {
                        action = one.clone().map(Action::DocDelete);
                    }
                    if widgets::icon_button(ui, icon::ARROW_UP, t!("Subir"), None, one.is_some()).clicked() {
                        action = one.clone().map(|n| Action::DocMove(n, -1));
                    }
                    if widgets::icon_button(ui, icon::ARROW_DOWN, t!("Bajar"), None, one.is_some()).clicked() {
                        action = one.clone().map(|n| Action::DocMove(n, 1));
                    }
                });
                if ui
                    .add_enabled(
                        has_doc && !mgr.doc_sel.is_empty(),
                        egui::Button::new(format!("{}  {}", icon::ARROW_LEFT, t!("Guardar en estilos guardados"))).min_size(egui::vec2(ui.available_width(), 28.0)),
                    )
                    .on_hover_text(t!("Guarda los estilos seleccionados del guion en el catálogo actual de los estilos guardados"))
                    .clicked()
                {
                    action = Some(Action::CopyFromDoc(mgr.doc_sel.clone()));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(has_doc, egui::Button::new(format!("{}  {}", icon::DOWNLOAD_SIMPLE, t!("Importar de otro guion…")))).on_hover_text(t!("Añade al guion abierto los estilos de otro guion")).clicked() {
                        action = Some(Action::ImportScript);
                    }
                });
            });
            ui.add_space(theme::space::SM);
            egui::Frame::new()
                .fill(tokens.surface_high)
                .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                .corner_radius(tokens.radius)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        widgets::field_label(ui, t!("Si el estilo ya existe en el destino"));
                        for c in [Conflict::Overwrite, Conflict::Rename, Conflict::Skip] {
                            ui.selectable_value(&mut mgr.conflict, c, c.label());
                        }
                    });
                    ui.checkbox(&mut mgr.resample_on_copy, t!("Adaptar a la resolución del destino (remuestrear al copiar)"));
                    // What will happen to the resolution, with numbers.
                    if mgr.conflict == Conflict::Overwrite {
                        for item in &lib_styles {
                            if !mgr.lib_sel.contains(&item.style.name) && !mgr.doc_sel.contains(&item.style.name) { continue }
                            if let Some(dest) = doc_styles.iter().find(|d| d.name.eq_ignore_ascii_case(&item.style.name)) {
                                let fmt = default_style_format();
                                let from = item.style.to_line(&fmt);
                                let to = dest.to_line(&fmt);
                                if from != to {
                                    ui.colored_label(tokens.warning, tf!("Valores distintos en «{name}»",name=item.style.name))
                                        .on_hover_text(tf!("Biblioteca {one}\nGuion {two}",one=from,two=to));
                                }
                            }
                        }
                    }
                    let first_lib = mgr.lib_sel.first().and_then(|n| lib_styles.iter().find(|s| &s.style.name == n));
                    let note = match (first_lib, doc_res) {
                        (Some(item), Some(doc)) if item.play_res != doc && item.play_res.0 > 0 && item.play_res.1 > 0 => {
                            let kx = doc.0 as f32 / item.play_res.0 as f32;
                            let ky = doc.1 as f32 / item.play_res.1 as f32;
                            if mgr.resample_on_copy {
                                tf!("Guardados → guion: {from_w}×{from_h} → {to_w}×{to_h}. Tamaños, márgenes y bordes se multiplicarán por {kx:.2} (horizontal) y {ky:.2} (vertical).", from_w = item.play_res.0, from_h = item.play_res.1, to_w = doc.0, to_h = doc.1, kx = kx, ky = ky)
                            } else {
                                tf!("Se copiará tal cual: los estilos guardados están a {from_w}×{from_h} y el guion a {to_w}×{to_h}.", from_w = item.play_res.0, from_h = item.play_res.1, to_w = doc.0, to_h = doc.1)
                            }
                        }
                        (Some(_), Some(_)) => t!("Guardados → guion: misma resolución, no hace falta remuestrear.").to_owned(),
                        (None, Some(doc)) => tf!("Al guardar estilos del guion se guarda su resolución ({w}×{h}) con cada estilo.", w = doc.0, h = doc.1),
                        _ => t!("Abre un guion y elige estilos para ver qué se hará con su resolución.").to_owned(),
                    };
                    ui.label(egui::RichText::new(note).size(12.0).color(tokens.text_weak));
                });
            if let Some(message) = &mgr.message {
                ui.label(egui::RichText::new(message).size(12.5).color(tokens.text));
            }
            ui.add_space(theme::space::SM);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_button(ui, t!("Cerrar")).clicked() {
                        close = true;
                    }
                });
            });
        });
        if close || response.should_close() {
            self.style_mgr.open = false;
        }
        if let Some(action) = action {
            self.run_style_action(action);
        }
    }

    fn run_style_action(&mut self, action: Action) {
        let catalog = self.style_mgr.catalog.clone();
        let policy = self.style_mgr.conflict.policy();
        let resample = self.style_mgr.resample_on_copy;
        let say = |app: &mut Self, text: String| app.style_mgr.message = Some(text);
        match action {
            Action::CopyToDoc(names) => {
                let items: Vec<LibraryStyle> =
                    self.style_lib.as_ref().map(|l| l.styles(&catalog)).unwrap_or_default().into_iter().filter(|s| names.contains(&s.style.name)).collect();
                let mut summary = (0, 0, 0, None);
                let changed = self.core.transform_document(t!("Copiar estilos guardados"), |doc| {
                    for item in &items {
                        let r = style_library::copy_to_document(item, doc, policy, resample);
                        summary.0 += r.added.len() + r.renamed.len();
                        summary.1 += r.overwritten.len();
                        summary.2 += r.skipped.len();
                        summary.3 = summary.3.or(r.resampled_from);
                    }
                });
                let mut text = tf!("Copiados al guion: {added} nuevo(s), {overwritten} sobrescrito(s), {skipped} omitido(s).", added = summary.0, overwritten = summary.1, skipped = summary.2);
                if let Some((w, h)) = summary.3 {
                    text.push_str(&tf!(" Remuestreados desde {w}×{h}.", w = w, h = h));
                }
                say(self, if changed { text } else { t!("No cambió nada en el guion.").to_owned() });
            }
            Action::CopyFromDoc(names) => {
                let doc = self.core.document().cloned();
                if let (Some(doc), Some(lib)) = (doc, self.style_lib.as_mut()) {
                    match style_library::copy_from_document(&doc, &names, lib, &catalog, policy) {
                        Ok(r) => {
                            say(self, tf!("Guardados en «{catalog}»: {added} nuevo(s), {overwritten} sobrescrito(s), {skipped} omitido(s).", catalog = catalog, added = r.added.len() + r.renamed.len(), overwritten = r.overwritten.len(), skipped = r.skipped.len()))
                        }
                        Err(e) => say(self, tf!("No se pudo guardar: {e}", e = e)),
                    }
                }
            }
            Action::LibNew => {
                let res = self.core.script_resolution().unwrap_or(style_library::DEFAULT_RESOLUTION);
                self.style_mgr.lib_edit = Some(LibEdit { catalog, original: None, draft: StyleDraft { name: "Style".into(), ..StyleDraft::default() }, res });
            }
            Action::LibEdit(name) => {
                if let Some(item) = self.style_lib.as_ref().and_then(|l| l.styles(&catalog).into_iter().find(|s| s.style.name == name)) {
                    self.style_mgr.lib_edit = Some(LibEdit { catalog, original: Some(name), draft: to_draft(&item.style), res: item.play_res });
                }
            }
            Action::LibDuplicate(name) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    if let Some(item) = lib.styles(&catalog).into_iter().find(|s| s.style.name == name) {
                        match lib.save_style(&catalog, item.style, item.play_res, ConflictPolicy::Rename) {
                            Ok(Some(new)) => say(self, tf!("Duplicado como «{name}».", name = new)),
                            Ok(None) => {}
                            Err(e) => say(self, e.to_string()),
                        }
                    }
                }
            }
            Action::LibDelete(names) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    for name in &names {
                        let _ = lib.remove_style(&catalog, name);
                    }
                }
                self.style_mgr.lib_sel.clear();
                say(self, tf!("Borrados {count} estilo(s) de los estilos guardados.", count = names.len()));
            }
            Action::LibMove(name, delta) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    let names: Vec<String> = lib.styles(&catalog).iter().map(|s| s.style.name.clone()).collect();
                    if let Some(i) = names.iter().position(|n| *n == name) {
                        let target = (i as i32 + delta).clamp(0, names.len() as i32 - 1) as usize;
                        let _ = lib.move_style(&catalog, &name, target);
                    }
                }
            }
            Action::DocNew => {
                let mut draft = StyleDraft::default();
                draft.name = "Style".into();
                self.styles_ed.draft = draft;
                self.styles_ed.selected = None;
                self.styles_ed.is_new = true;
                self.styles_ed.mark_loaded();
                self.style_mgr.open = false;
                self.focus_tab(DockTab::Styles);
            }
            Action::DocEdit(name) => {
                let lines = self.core.style_lines();
                self.styles_ed.mark_loaded();
                self.select_style(&lines, &name);
                self.style_mgr.open = false;
                self.focus_tab(DockTab::Styles);
            }
            Action::DocDuplicate(name) => {
                let mut new_name = None;
                self.core.transform_document(t!("Duplicar estilo"), |doc| new_name = duplicate_style(doc, &name).ok());
                match new_name {
                    Some(n) => say(self, tf!("Duplicado como «{name}».", name = n)),
                    None => say(self, t!("No se pudo duplicar el estilo.").to_owned()),
                }
            }
            Action::DocDelete(name) => {
                let others: Vec<String> = self.core.styles().into_iter().filter(|s| !s.eq_ignore_ascii_case(&name)).collect();
                let uses = self.core.style_usage(&name);
                match others.first() {
                    None => say(self, t!("No se puede borrar el único estilo del guion.").to_owned()),
                    Some(first) if uses > 0 => {
                        self.style_mgr.pending_delete = Some(PendingDelete { name, replacement: first.clone() });
                    }
                    Some(first) => {
                        let replacement = first.clone();
                        self.core.transform_document(t!("Borrar estilo"), |doc| {
                            let _ = delete_style_reassign(doc, &name, &replacement);
                        });
                        self.style_mgr.doc_sel.retain(|n| *n != name);
                    }
                }
            }
            Action::DocMove(name, delta) => {
                let names = self.core.styles();
                if let Some(i) = names.iter().position(|n| *n == name) {
                    let target = (i as i32 + delta).clamp(0, names.len() as i32 - 1) as usize;
                    self.core.transform_document(t!("Mover estilo"), |doc| {
                        let _ = move_style(doc, &name, target);
                    });
                }
            }
            Action::ImportAss => {
                if let Some(path) = rfd::FileDialog::new().add_filter(t!("Guiones ASS"), &["ass", "ssa"]).pick_file() {
                    match std::fs::read_to_string(&path) {
                        Ok(text) => {
                            if let Some(lib) = self.style_lib.as_mut() {
                                match lib.import_ass(&catalog, &text, policy) {
                                    Ok(r) => say(self, tf!("Importados {count} estilo(s) a «{catalog}» ({skipped} omitidos).", catalog = catalog, count = r.added.len() + r.renamed.len(), skipped = r.skipped.len())),
                                    Err(e) => say(self, tf!("No se pudo importar: {e}", e = e)),
                                }
                            }
                        }
                        Err(e) => say(self, tf!("No se pudo leer el archivo: {e}", e = e)),
                    }
                }
            }
            Action::ExportAss => {
                if let Some(lib) = self.style_lib.as_ref() {
                    let text = lib.export_ass(&catalog);
                    if let Some(path) = rfd::FileDialog::new().add_filter(t!("Guion ASS"), &["ass"]).set_file_name(format!("{catalog}.ass")).save_file() {
                        match std::fs::write(&path, snapcue_editor::ass_file_bytes(&text)) {
                            Ok(()) => say(self, tf!("Exportado a {path}", path = path.display())),
                            Err(e) => say(self, tf!("No se pudo guardar: {e}", e = e)),
                        }
                    }
                }
            }
            Action::ImportScript => {
                if let Some(path) = rfd::FileDialog::new().add_filter(t!("Guiones ASS"), &["ass", "ssa"]).pick_file() {
                    self.import_styles_from_script(path, policy);
                }
            }
            Action::CatalogCreate(name) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    match lib.create_catalog(&name) {
                        Ok(()) => {
                            self.style_mgr.catalog = name.trim().to_owned();
                            self.style_mgr.lib_sel.clear();
                        }
                        Err(e) => say(self, e.to_string()),
                    }
                }
            }
            Action::CatalogRename(new) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    match lib.rename_catalog(&catalog, &new) {
                        Ok(()) => self.style_mgr.catalog = new.trim().to_owned(),
                        Err(e) => say(self, e.to_string()),
                    }
                }
            }
            Action::CatalogDelete => {
                if let Some(lib) = self.style_lib.as_mut() {
                    match lib.delete_catalog(&catalog) {
                        Ok(()) => {
                            self.style_mgr.catalog = lib.catalogs().first().map(|c| c.name.clone()).unwrap_or_default();
                            self.style_mgr.lib_sel.clear();
                        }
                        Err(e) => say(self, e.to_string()),
                    }
                }
            }
            Action::CatalogDuplicate => {
                if let Some(lib) = self.style_lib.as_mut() {
                    match lib.duplicate_catalog(&catalog) {
                        Ok(new) => self.style_mgr.catalog = new,
                        Err(e) => say(self, e.to_string()),
                    }
                }
            }
            Action::SetDefault(name, on) => {
                if let Some(lib) = self.style_lib.as_mut() {
                    let mut d = lib.defaults().clone();
                    if name.is_empty() {
                        d.default_catalog = catalog.clone();
                        d.new_script_styles.clear();
                    } else if on {
                        if !d.new_script_styles.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                            d.new_script_styles.push(name);
                        }
                    } else {
                        d.new_script_styles.retain(|n| !n.eq_ignore_ascii_case(&name));
                    }
                    let _ = lib.set_defaults(d);
                }
            }
            Action::OpenResample => {
                self.open_resample_dialog();
            }
        }
    }

    /// Imports into the script the styles of another `.ass` (with resampling if the resolution differs).
    pub(super) fn import_styles_from_script(&mut self, path: PathBuf, policy: ConflictPolicy) {
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.style_mgr.message = Some(tf!("No se pudo leer el archivo: {e}", e = e));
                return;
            }
        };
        let other = match snapcue_editor::parse_ass(&text) {
            Ok(d) => d,
            Err(e) => {
                self.style_mgr.message = Some(tf!("Guion no válido: {e}", e = e));
                return;
            }
        };
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.import_styles_from_document(&other, &file, policy);
    }

    /// Imports into the open script the styles of `other` (a file or another tab), with resampling if the resolution
    /// differs. `source` names where they come from in the message.
    pub(super) fn import_styles_from_document(&mut self, other: &Document, source: &str, policy: ConflictPolicy) {
        let from = play_res(other).unwrap_or(style_library::DEFAULT_RESOLUTION);
        let resample = self.style_mgr.resample_on_copy;
        let incoming = styles_of(other);
        let mut count = 0;
        let mut resampled = None;
        self.core.transform_document(t!("Importar estilos de otro guion"), |doc| {
            let to = play_res(doc);
            let styles: Vec<StyleDef> = match (resample, to) {
                (true, Some(to)) if to != from => {
                    resampled = Some(from);
                    incoming.iter().map(|s| snapcue_editor::resample_style(s, &ResampleOptions::new(from, to))).collect()
                }
                _ => incoming.clone(),
            };
            let report = import_styles(doc, &styles, policy);
            count = report.added.len() + report.overwritten.len();
        });
        let mut message = tf!("Importados {count} estilo(s) de {file}.", count = count, file = source);
        if let Some((w, h)) = resampled {
            message.push_str(&tf!(" Remuestreados desde {w}×{h}.", w = w, h = h));
        }
        self.core.say(StatusKind::Info, message.clone());
        self.style_mgr.message = Some(message);
    }

    pub(super) fn library_editor_open(&self) -> bool {
        self.style_mgr.lib_edit.is_some()
    }

    /// Draft open in the library editor, or `None` when that dialog is closed or the draft
    /// already matches the document.
    /// The bool is `true` when the preview must retarget the active line because the
    /// style is not the one those lines already name.
    pub(super) fn library_preview_request(&self) -> Option<(String, bool)> {
        let edit = self.style_mgr.lib_edit.as_ref()?;
        if edit.draft.name.trim().is_empty() {
            return None;
        }
        let mut draft = edit.draft.clone();
        let names = self.core.styles();
        let in_doc = |name: &str| names.iter().any(|existing| existing.eq_ignore_ascii_case(name));
        let retarget = if let Some(original) = &edit.original {
            if in_doc(original) {
                draft.name = original.clone();
                false
            } else {
                true
            }
        } else {
            !in_doc(draft.name.trim())
        };
        if !retarget {
            if let Some(saved) = self.core.style_lines().into_iter().find(|line| {
                line.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(draft.name.trim())
            }) {
                if StyleDraft::from_line(&saved) == draft {
                    return None;
                }
            }
        }
        Some((draft.to_line(), retarget))
    }

    /// Library style editor, deletion with replacement and resampling dialog.
    pub(super) fn style_library_dialogs(&mut self, ctx: &egui::Context) {
        let tokens = theme::current(ctx);
        // --- editor of a library style
        if let Some(mut edit) = self.style_mgr.lib_edit.take() {
            let families = self.font_families();
            let mut recent_colors = self.settings.settings().recent_colors.clone();
            let mut save = false;
            let mut cancel = false;
            let mut color_message = None;
            let response = widgets::modal(ctx, "dialog-lib-style", icon::PENCIL_SIMPLE, t!("Estilo guardado"), tokens.accent, 560.0, |ui| {
                egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                    let actions = draft_editor(
                        ui,
                        &mut edit.draft,
                        &mut self.style_previewer,
                        &families,
                        false,
                        &mut recent_colors,
                    );
                    color_message = actions.message;
                    widgets::form_row(ui, t!("Resolución"), |ui| {
                        ui.add(egui::DragValue::new(&mut edit.res.0).range(1..=16000));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut edit.res.1).range(1..=16000));
                        ui.label(egui::RichText::new(t!("(en la que se hizo el estilo)")).size(11.5).color(tokens.text_weak));
                    });
                });
                ui.add_space(theme::space::SM);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, t!("Guardar")).clicked() {
                        save = true;
                    }
                    if ui.button(t!("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            });
            if recent_colors != self.settings.settings().recent_colors {
                self.settings.settings_mut().recent_colors = recent_colors;
            }
            if let Some(message) = color_message {
                self.style_mgr.message = Some(message);
            }
            if save {
                match (to_def(&edit.draft), self.style_lib.as_mut()) {
                    (Some(def), Some(lib)) => {
                        if let Some(original) = &edit.original {
                            if !original.eq_ignore_ascii_case(&def.name) {
                                let _ = lib.rename_style(&edit.catalog, original, &def.name);
                            }
                        }
                        match lib.save_style(&edit.catalog, def, edit.res, ConflictPolicy::Overwrite) {
                            Ok(_) => self.style_mgr.message = Some(t!("Estilo guardado.").to_owned()),
                            Err(e) => self.style_mgr.message = Some(e.to_string()),
                        }
                    }
                    _ => self.style_mgr.message = Some(t!("El estilo necesita un nombre.").to_owned()),
                }
            } else if !(cancel || response.should_close()) {
                self.style_mgr.lib_edit = Some(edit);
            }
        }
        // --- delete a used style: which style its lines go to
        if let Some(mut pending) = self.style_mgr.pending_delete.take() {
            let others: Vec<String> = self.core.styles().into_iter().filter(|s| !s.eq_ignore_ascii_case(&pending.name)).collect();
            let uses = self.core.style_usage(&pending.name);
            let mut confirm = false;
            let mut cancel = false;
            let response = widgets::modal(ctx, "dialog-style-delete", icon::TRASH, t!("Borrar estilo"), tokens.warning, 420.0, |ui| {
                ui.label(tf!("«{name}» lo usan {uses} línea(s). ¿A qué estilo pasan?", name = pending.name, uses = uses));
                egui::ComboBox::from_id_salt("mgr-replacement").selected_text(pending.replacement.clone()).show_ui(ui, |ui| {
                    for name in &others {
                        ui.selectable_value(&mut pending.replacement, name.clone(), name);
                    }
                });
                ui.add_space(theme::space::MD);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, t!("Borrar y reasignar")).clicked() {
                        confirm = true;
                    }
                    if ui.button(t!("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            });
            if confirm {
                let (name, replacement) = (pending.name.clone(), pending.replacement.clone());
                self.core.transform_document(t!("Borrar estilo y reasignar líneas"), |doc| {
                    let _ = delete_style_reassign(doc, &name, &replacement);
                });
                self.style_mgr.doc_sel.retain(|n| *n != pending.name);
            } else if !(cancel || response.should_close()) {
                self.style_mgr.pending_delete = Some(pending);
            }
        }
        self.resample_dialog(ctx);
    }

    /// "Resample resolution" dialog.
    fn resample_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.resample_dlg.take() else {
            return;
        };
        let tokens = theme::current(ctx);
        let video_res = self.core.video.as_ref().map(|v| (v.info().width, v.info().height));
        let mut apply = false;
        let mut cancel = false;
        let n_styles = self.core.styles().len();
        let n_lines = self.core.document().map(|d| d.lines.len()).unwrap_or(0);
        let response = widgets::modal(ctx, "dialog-resample", icon::ARROWS_OUT, t!("Remuestrear resolución"), tokens.accent, 480.0, |ui| {
            widgets::form_row(ui, t!("Origen"), |ui| {
                ui.add(egui::DragValue::new(&mut dlg.from.0).range(1..=16000));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut dlg.from.1).range(1..=16000));
                ui.label(egui::RichText::new(t!("(PlayRes actual)")).size(11.5).color(tokens.text_weak));
            });
            widgets::form_row(ui, t!("Destino"), |ui| {
                ui.add(egui::DragValue::new(&mut dlg.to.0).range(1..=16000));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut dlg.to.1).range(1..=16000));
            });
            ui.horizontal_wrapped(|ui| {
                widgets::field_label(ui, t!("Preajustes"));
                for (label, res) in [("640×360", (640, 360)), ("1280×720", (1280, 720)), ("1920×1080", (1920, 1080)), ("3840×2160", (3840, 2160))] {
                    if widgets::chip(ui, label, dlg.to == res).clicked() {
                        dlg.to = res;
                    }
                }
                if let Some(res) = video_res {
                    if widgets::chip(ui, &tf!("Del vídeo {w}×{h}", w = res.0, h = res.1), dlg.to == res).clicked() {
                        dlg.to = res;
                    }
                }
            });
            ui.add_space(theme::space::SM);
            widgets::field_label(ui, t!("Relación de aspecto"));
            for (mode, label, tip) in [
                (AspectMode::Stretch, t!("Estirar"), t!("Escala cada eje por separado (las letras se deforman si cambia el aspecto)")),
                (AspectMode::KeepAspectAddBars, t!("Añadir barras"), t!("Conserva las proporciones y centra el contenido (sobra espacio a los lados)")),
                (AspectMode::KeepAspectCrop, t!("Recortar"), t!("Conserva las proporciones y llena la pantalla (se recorta por los lados)")),
                (AspectMode::Symmetrical, t!("Simétrico"), t!("Letras con el mismo aspecto y posiciones repartidas por el ancho nuevo")),
            ] {
                ui.radio_value(&mut dlg.aspect, mode, label).on_hover_text(tip);
            }
            ui.add_space(theme::space::SM);
            ui.checkbox(&mut dlg.scale_borders, t!("Escalar bordes y sombras"));
            ui.checkbox(&mut dlg.rescale_tags, t!("Reescalar las etiquetas del texto (\\pos, \\fs, \\clip…)"));
            ui.add_space(theme::space::SM);
            ui.label(
                egui::RichText::new(tf!("Cambiará {styles} estilo(s) y hasta {lines} línea(s). Un solo paso de deshacer.", styles = n_styles, lines = n_lines))
                    .size(12.0)
                    .color(tokens.text_weak),
            );
            ui.add_space(theme::space::MD);
            ui.horizontal(|ui| {
                if ui.add_enabled(dlg.from != dlg.to, egui::Button::new(egui::RichText::new(t!("Aplicar")).strong().color(tokens.on_accent)).fill(tokens.accent).min_size(egui::vec2(0.0, 28.0))).clicked() {
                    apply = true;
                }
                if ui.button(t!("Cancelar")).clicked() {
                    cancel = true;
                }
            });
        });
        if apply {
            let opts = ResampleOptions { from: dlg.from, to: dlg.to, aspect: dlg.aspect, scale_borders: dlg.scale_borders, rescale_tags: dlg.rescale_tags };
            let mut report = None;
            self.core.transform_document(&tf!("Remuestrear a {w}×{h}", w = dlg.to.0, h = dlg.to.1), |doc| report = Some(resample_document(doc, &opts)));
            if let Some(r) = report {
                self.core.say(
                    StatusKind::Success,
                    tf!("Remuestreado a {w}×{h}: {styles} estilo(s), {lines} línea(s), {tags} etiqueta(s)", w = dlg.to.0, h = dlg.to.1, styles = r.styles_changed, lines = r.lines_changed, tags = r.tags_scaled),
                );
            }
        } else if !(cancel || response.should_close()) {
            self.resample_dlg = Some(dlg);
        }
    }
}
