//! "Styles" tab: list of the document's styles and full editor
//! (font, colors, border, shadow, alignment and margins) with preview.
//! It is a first-row tool: create, duplicate, edit, delete and
//! apply a style to the selected lines.

use crate::{t, tf};
use super::color_editor::color_button_alpha;
use super::color_pick::{
    ColorPickTarget, DraftColorActions, StyleColorField, eyedropper_button, style_field_label,
};
use super::*;
use crate::widgets;
use egui::Color32;
use egui_phosphor::regular as icon;

/// An editable ASS style (`[V4+ Styles]` fields).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StyleDraft {
    pub name: String,
    pub font: String,
    pub size: f32,
    pub primary: Color32,
    pub secondary: Color32,
    pub outline_color: Color32,
    pub back: Color32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub scale_x: f32,
    pub scale_y: f32,
    pub spacing: f32,
    pub angle: f32,
    /// 1 = outline and shadow, 3 = opaque box.
    pub border_style: u8,
    pub outline: f32,
    pub shadow: f32,
    pub alignment: u8,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub encoding: i32,
}

impl Default for StyleDraft {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            font: "Arial".to_owned(),
            size: 48.0,
            primary: Color32::WHITE,
            secondary: Color32::from_rgb(255, 0, 0),
            outline_color: Color32::BLACK,
            back: Color32::from_rgba_unmultiplied(0, 0, 0, 127),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            scale_x: 100.0,
            scale_y: 100.0,
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 1.0,
            alignment: 2,
            margin_l: 20,
            margin_r: 20,
            margin_v: 30,
            encoding: 1,
        }
    }
}

/// `&HAABBGGRR` (or `&HBBGGRR`) → color with alpha (in ASS, 00 = opaque).
pub(super) fn parse_ass_color(text: &str, fallback: Color32) -> Color32 {
    let hex = text.trim().trim_start_matches("&H").trim_start_matches("&h").trim_end_matches('&');
    let Ok(value) = u32::from_str_radix(hex, 16) else {
        return fallback;
    };
    let (a, b, g, r) = if hex.len() > 6 {
        ((value >> 24) as u8, (value >> 16) as u8, (value >> 8) as u8, value as u8)
    } else {
        (0, (value >> 16) as u8, (value >> 8) as u8, value as u8)
    };
    Color32::from_rgba_unmultiplied(r, g, b, 255 - a)
}

/// Color → `&HAABBGGRR`.
pub(super) fn ass_color(color: Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    format!("&H{:02X}{b:02X}{g:02X}{r:02X}", 255 - a)
}

fn flag(text: &str) -> bool {
    text.trim().parse::<i32>().map(|v| v != 0).unwrap_or(false)
}

fn number(text: &str, fallback: f32) -> f32 {
    text.trim().parse::<f32>().unwrap_or(fallback)
}

fn flag_text(value: bool) -> &'static str {
    if value {
        "-1"
    } else {
        "0"
    }
}

/// Number without superfluous decimals (`48` and not `48.0`).
pub(super) fn trim_number(value: f32) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.2}")
    }
}

impl StyleDraft {
    /// Parses a `Name,Font,Size,...` line of `[V4+ Styles]`.
    pub(super) fn from_line(line: &str) -> Self {
        let defaults = Self::default();
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        Self {
            name: get(0).to_owned(),
            font: if get(1).is_empty() {
                defaults.font.clone()
            } else {
                get(1).to_owned()
            },
            size: number(get(2), defaults.size),
            primary: parse_ass_color(get(3), defaults.primary),
            secondary: parse_ass_color(get(4), defaults.secondary),
            outline_color: parse_ass_color(get(5), defaults.outline_color),
            back: parse_ass_color(get(6), defaults.back),
            bold: flag(get(7)),
            italic: flag(get(8)),
            underline: flag(get(9)),
            strike: flag(get(10)),
            scale_x: number(get(11), 100.0),
            scale_y: number(get(12), 100.0),
            spacing: number(get(13), 0.0),
            angle: number(get(14), 0.0),
            border_style: if number(get(15), 1.0) as i32 == 3 { 3 } else { 1 },
            outline: number(get(16), defaults.outline),
            shadow: number(get(17), defaults.shadow),
            alignment: (number(get(18), 2.0) as i32).clamp(1, 9) as u8,
            margin_l: number(get(19), 20.0) as i32,
            margin_r: number(get(20), 20.0) as i32,
            margin_v: number(get(21), 30.0) as i32,
            encoding: number(get(22), 1.0) as i32,
        }
    }

    /// `Name,Font,...` line ready for `upsert_style` (without the `Style:` prefix).
    pub(super) fn to_line(&self) -> String {
        let name = self.name.replace(',', " ");
        let font = self.font.replace(',', " ");
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            name.trim(),
            font.trim(),
            trim_number(self.size),
            ass_color(self.primary),
            ass_color(self.secondary),
            ass_color(self.outline_color),
            ass_color(self.back),
            flag_text(self.bold),
            flag_text(self.italic),
            flag_text(self.underline),
            flag_text(self.strike),
            trim_number(self.scale_x),
            trim_number(self.scale_y),
            trim_number(self.spacing),
            trim_number(self.angle),
            self.border_style,
            trim_number(self.outline),
            trim_number(self.shadow),
            self.alignment.clamp(1, 9),
            self.margin_l,
            self.margin_r,
            self.margin_v,
            self.encoding,
        )
    }
}

/// State of the style editor.
#[derive(Default)]
pub(super) struct StyleEditor {
    /// Name of the style being edited (existing in the document).
    pub selected: Option<String>,
    pub draft: StyleDraft,
    /// `true` if the draft is a new style not yet saved.
    pub is_new: bool,
    loaded: bool,
    /// The style as the document had it the last time the draft was reconciled with it.
    baseline: Option<StyleDraft>,
    /// Document (tab) the editor belongs to: another tab starts from its own active line's style.
    doc_uid: Option<u64>,
}

impl StyleEditor {
    /// Follows the document when it changes the style under the editor (undo, redo, an import…): a draft without
    /// unsaved edits is replaced by the style the document has now. Unsaved edits are never overwritten.
    /// Returns `true` when the style no longer exists in the document.
    fn follow_document(&mut self, lines: &[String]) -> bool {
        if self.is_new {
            self.baseline = None;
            return false;
        }
        let Some(selected) = self.selected.clone() else {
            self.baseline = None;
            return false;
        };
        let saved = lines
            .iter()
            .find(|line| line.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case(&selected))
            .map(|line| StyleDraft::from_line(line));
        let Some(saved) = saved else {
            self.baseline = None;
            return true;
        };
        if self.baseline.as_ref().is_some_and(|base| *base != saved) && self.baseline.as_ref() == Some(&self.draft) {
            self.draft = saved.clone();
        }
        self.baseline = Some(saved);
        false
    }

    /// Prevents the first opening of the tab from replacing the style already chosen.
    pub(super) fn mark_loaded(&mut self) {
        self.loaded = true;
    }

    /// Another document became active: the editor starts again from that document's styles.
    fn follow_tab(&mut self, uid: u64) {
        match self.doc_uid {
            Some(previous) if previous != uid => {
                *self = StyleEditor { doc_uid: Some(uid), ..StyleEditor::default() };
            }
            Some(_) => {}
            None => self.doc_uid = Some(uid),
        }
    }
}

/// Next free name "Style N" / "<base> copy".
fn unique_name(existing: &[String], base: &str) -> String {
    if !existing.iter().any(|n| n.eq_ignore_ascii_case(base)) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !existing.iter().any(|n| n.eq_ignore_ascii_case(candidate)))
        .unwrap_or_else(|| format!("{base} x"))
}

impl SnapCueApp {
    pub(super) fn styles_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        if !self.core.has_project() {
            widgets::empty_state(
                ui,
                icon::PALETTE,
                t!("Sin proyecto"),
                t!("Abre o crea un documento de subtítulos para gestionar sus estilos."),
            );
            return;
        }
        let lines = self.core.style_lines();
        let names: Vec<String> = lines
            .iter()
            .map(|l| l.split(',').next().unwrap_or("").trim().to_owned())
            .collect();

        // Each tab has its own styles: switching tabs starts from the active line's style of the new document.
        self.styles_ed.follow_tab(self.core.doc_key().0);

        // Undo or redo can change or remove the style being edited: the form follows the document.
        if self.styles_ed.loaded && self.styles_ed.follow_document(&lines) {
            match lines.first().cloned() {
                Some(first) => {
                    let name = first.split(',').next().unwrap_or("").trim().to_owned();
                    self.select_style(&lines, &name);
                }
                None => self.styles_ed.selected = None,
            }
        }

        // First opening: loads the active line's style (or the first one).
        if !self.styles_ed.loaded {
            self.styles_ed.loaded = true;
            let active_style = self
                .core
                .selection
                .active
                .and_then(|id| {
                    self.core
                        .document()
                        .and_then(|d| d.lines.iter().find(|l| l.id == id))
                        .map(|l| l.style.clone())
                })
                .filter(|s| names.iter().any(|n| n.eq_ignore_ascii_case(s)));
            let pick = active_style.or_else(|| names.first().cloned());
            if let Some(name) = pick {
                self.select_style(&lines, &name);
            }
        }

        let mut open_manager = false;
        let mut open_resample = false;
        let mut new_style = false;
        let mut duplicate = false;
        let mut delete = false;
        let mut save = false;
        let mut apply = false;
        let mut chosen: Option<String> = None;
        let mut import_file = false;
        let mut import_tab: Option<usize> = None;
        let other_tabs: Vec<crate::core::TabInfo> = self.core.tab_infos().into_iter().filter(|tab| !tab.active).collect();

        // With a narrow panel the label gets its own row (the buttons would overlap it) and the two window shortcuts
        // move into a «⋯» menu so the row never widens the panel.
        let narrow = ui.available_width() < 300.0;
        let styles_title = tf!("Estilos · {count}", count = names.len());
        if narrow {
            widgets::section_header(ui, &styles_title);
        }
        ui.horizontal_wrapped(|ui| {
            if !narrow {
                widgets::section_header(ui, &styles_title);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if narrow {
                    ui.menu_button(icon::DOTS_THREE, |ui| {
                        if ui.button(t!("Remuestrear la resolución del guion")).clicked() {
                            open_resample = true;
                            ui.close();
                        }
                        if ui.button(t!("Abrir el Gestor de estilos")).clicked() {
                            open_manager = true;
                            ui.close();
                        }
                    });
                } else {
                    if widgets::icon_button(ui, icon::ARROWS_OUT, t!("Remuestrear la resolución del guion"), None, true).clicked() {
                        open_resample = true;
                    }
                    if widgets::icon_button(ui, icon::BOOKS, t!("Abrir el Gestor de estilos"), None, true).clicked() {
                        open_manager = true;
                    }
                }
                ui.menu_button(icon::DOWNLOAD_SIMPLE, |ui| {
                    if ui.button(t!("Desde un archivo .ass…")).clicked() {
                        import_file = true;
                        ui.close();
                    }
                    for tab in &other_tabs {
                        if ui.button(tf!("Desde la pestaña {name}", name = tab.title)).clicked() {
                            import_tab = Some(tab.index);
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(t!("Importar estilos de otro guion"));
                let has_selected = self.styles_ed.selected.is_some() && !self.styles_ed.is_new;
                if widgets::icon_button(ui, icon::TRASH, t!("Eliminar estilo"), None, has_selected).clicked() {
                    delete = true;
                }
                if widgets::icon_button(ui, icon::COPY, t!("Duplicar estilo"), None, has_selected).clicked() {
                    duplicate = true;
                }
                if widgets::icon_button(ui, icon::PLUS, t!("Nuevo estilo"), None, true).clicked() {
                    new_style = true;
                }
            });
        });

        // Styles list.
        egui::Frame::new()
            .fill(tokens.surface_high)
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .corner_radius(tokens.radius)
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("styles-list")
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for line in &lines {
                            let saved = StyleDraft::from_line(line);
                            let selected = self.styles_ed.selected.as_deref() == Some(saved.name.as_str())
                                && !self.styles_ed.is_new;
                            // The row being edited shows the draft (font, size, colours, outline, shadow).
                            let draft = if selected {
                                self.styles_ed.draft.clone()
                            } else {
                                saved.clone()
                            };
                            let uses = self.core.style_usage(&saved.name);
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 34.0),
                                egui::Sense::click(),
                            );
                            let painter = ui.painter_at(rect);
                            let fill = if selected {
                                tokens.accent_soft
                            } else if response.hovered() {
                                tokens.surface_hover
                            } else {
                                Color32::TRANSPARENT
                            };
                            painter.rect_filled(rect, 4.0, fill);
                            // Shows "Aa" with the style's colors on a neutral background.
                            let sample = egui::Rect::from_min_size(
                                rect.min + egui::vec2(4.0, 3.0),
                                egui::vec2(40.0, 28.0),
                            );
                            painter.rect_filled(sample, 4.0, Color32::from_rgb(40, 46, 58));
                            outlined_text(
                                &painter,
                                sample.center(),
                                "Aa",
                                egui::FontId::proportional(17.0),
                                &draft,
                            );
                            painter.text(
                                egui::pos2(sample.right() + 10.0, rect.center().y - 8.0),
                                egui::Align2::LEFT_CENTER,
                                &saved.name,
                                egui::FontId::proportional(14.0),
                                tokens.text,
                            );
                            painter.text(
                                egui::pos2(sample.right() + 10.0, rect.center().y + 8.0),
                                egui::Align2::LEFT_CENTER,
                                format!("{} · {}", draft.font, trim_number(draft.size)),
                                egui::FontId::proportional(11.5),
                                tokens.text_weak,
                            );
                            painter.text(
                                egui::pos2(rect.right() - 8.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                if uses == 1 {
                                    t!("1 línea").to_owned()
                                } else {
                                    tf!("{uses} líneas", uses = uses)
                                },
                                egui::FontId::proportional(11.5),
                                tokens.text_weak,
                            );
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::SelectableLabel,
                                    true,
                                    selected,
                                    tf!("Estilo {name}", name = saved.name),
                                )
                            });
                            if response.clicked() {
                                chosen = Some(saved.name.clone());
                            }
                        }
                        if self.styles_ed.is_new {
                            ui.label(
                                egui::RichText::new(tf!("＋ {name} (sin guardar)", name = self.styles_ed.draft.name))
                                    .color(tokens.accent),
                            );
                        }
                    });
            });
        ui.add_space(theme::space::SM);

        if self.styles_ed.selected.is_none() && !self.styles_ed.is_new {
            widgets::empty_state(
                ui,
                icon::PALETTE,
                t!("Sin estilos"),
                t!("Crea el primero con «Nuevo estilo»."),
            );
        } else {
            self.style_form(ui, &mut save, &mut apply);
        }

        // Deferred actions (outside the interface borrows).
        if import_file {
            if let Some(path) = rfd::FileDialog::new().add_filter(t!("Guiones ASS"), &["ass", "ssa"]).pick_file() {
                let policy = self.style_mgr.conflict.policy();
                self.import_styles_from_script(path, policy);
                self.styles_ed.loaded = false;
            }
        }
        if let Some(index) = import_tab {
            if let Some(other) = self.core.tab_document(index) {
                let name = other_tabs.iter().find(|tab| tab.index == index).map(|tab| tab.title.clone()).unwrap_or_default();
                let policy = self.style_mgr.conflict.policy();
                self.import_styles_from_document(&other, &name, policy);
                self.styles_ed.loaded = false;
            }
        }
        if open_manager {
            self.open_style_manager();
        }
        if open_resample {
            self.open_resample_dialog();
        }
        if let Some(name) = chosen {
            self.select_style(&lines, &name);
        }
        if new_style {
            let draft = StyleDraft {
                name: unique_name(&names, "Style"),
                ..StyleDraft::default()
            };
            self.styles_ed.draft = draft;
            self.styles_ed.selected = None;
            self.styles_ed.is_new = true;
        }
        if duplicate {
            let mut draft = self.styles_ed.draft.clone();
            draft.name = unique_name(&names, &format!("{} copy", draft.name));
            self.styles_ed.draft = draft;
            self.styles_ed.selected = None;
            self.styles_ed.is_new = true;
        }
        if delete {
            if let Some(name) = self.styles_ed.selected.clone() {
                let uses = self.core.style_usage(&name);
                match self.core.remove_style(&name) {
                    Ok(()) => {
                        if uses > 0 {
                            self.core.say(
                                StatusKind::Warning,
                                tf!("Estilo «{name}» eliminado: {uses} línea(s) lo siguen nombrando", name = name, uses = uses),
                            );
                        }
                        self.styles_ed.selected = None;
                        self.styles_ed.is_new = false;
                        let remaining = self.core.style_lines();
                        if let Some(first) = remaining
                            .first()
                            .map(|l| l.split(',').next().unwrap_or("").trim().to_owned())
                        {
                            self.select_style(&remaining, &first);
                        }
                    }
                    Err(e) => self.core.error = Some(tf!("Estilos:\n{e}", e = e)),
                }
            }
        }
        if save {
            let draft = self.styles_ed.draft.clone();
            if draft.name.trim().is_empty() {
                self.core.say(StatusKind::Warning, t!("El estilo necesita un nombre"));
            } else {
                match self.core.upsert_style(draft.to_line()) {
                    Ok(()) => {
                        self.styles_ed.selected = Some(draft.name.trim().to_owned());
                        self.styles_ed.is_new = false;
                    }
                    Err(e) => self.core.error = Some(tf!("Estilos:\n{e}", e = e)),
                }
            }
        }
        if apply {
            let target = self.styles_ed.draft.name.trim().to_owned();
            let ids = self.meta_targets();
            self.style_buf = target.clone();
            self.style_dirty = false;
            self.core.update_meta_many(&ids, Some(target.clone()), None, None, None, None);
            self.buf_revision = super::doc_stamp(self.core.doc_key());
            self.buf_selection = self.selection_stamp();
            self.core.say(
                StatusKind::Success,
                tf!("Estilo «{target}» aplicado a {count} línea(s)", target = target, count = ids.len()),
            );
        }
    }

    pub(super) fn select_style(&mut self, lines: &[String], name: &str) {
        if let Some(line) = lines
            .iter()
            .find(|l| l.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case(name))
        {
            self.styles_ed.draft = StyleDraft::from_line(line);
            self.styles_ed.selected = Some(self.styles_ed.draft.name.clone());
            self.styles_ed.is_new = false;
            self.styles_ed.baseline = Some(self.styles_ed.draft.clone());
        }
    }

    /// Form of the style being edited + preview + actions.
    fn style_form(&mut self, ui: &mut egui::Ui, save: &mut bool, apply: &mut bool) {
        let has_lines = !self.core.selection.selected.is_empty() || self.core.selection.active.is_some();
        let is_new = self.styles_ed.is_new;
        // The main actions go at the top: always in view, even when the form is long.
        ui.horizontal_wrapped(|ui| {
            let label = if is_new { t!("Crear estilo") } else { t!("Guardar estilo") };
            if widgets::primary_button(ui, label).clicked() {
                *save = true;
            }
            if ui
                .add_enabled(!is_new && has_lines, egui::Button::new(t!("Aplicar a la selección")))
                .on_hover_text(t!("Asigna este estilo a las líneas seleccionadas (o a la activa)"))
                .clicked()
            {
                *apply = true;
            }
        });
        ui.add_space(theme::space::SM);
        let families = self.font_families();
        let mut recent_colors = self.settings.settings().recent_colors.clone();
        let actions = draft_editor(
            ui,
            &mut self.styles_ed.draft,
            &mut self.style_previewer,
            &families,
            true,
            &mut recent_colors,
        );
        if recent_colors != self.settings.settings().recent_colors {
            self.settings.settings_mut().recent_colors = recent_colors;
        }
        if let Some(field) = actions.arm {
            self.arm_color_pick(ColorPickTarget::StyleDraft(field));
        }
        if let Some(message) = actions.message {
            self.core.say(StatusKind::Warning, message);
        }
    }

    /// Sends the style draft to the video, or drops that preview when editing stops or the draft
    /// matches the document again. One call per frame, after both style editors have run.
    pub(super) fn flush_style_preview(&mut self) {
        // The library dialog sits on top of the Styles tab: its draft owns the video while it is open.
        let request = if self.library_editor_open() {
            self.library_preview_request()
        } else {
            self.styles_panel_preview()
        };
        let Some((line, retarget)) = request else {
            if self.style_preview_sig.take().is_some() {
                self.core.clear_preview();
                self.core.sync_subtitles();
            }
            return;
        };
        let signature = format!("{retarget}|{line}");
        if self.style_preview_sig.as_deref() == Some(signature.as_str()) {
            return;
        }
        self.core.preview_style(&line, retarget);
        self.style_preview_sig = Some(signature);
    }

    /// Draft of the Styles tab, kept under the saved name so existing lines still match.
    /// `None` when that tab is not the one on screen or the draft already matches the document.
    fn styles_panel_preview(&self) -> Option<(String, bool)> {
        if !(self.styles_open && self.dock_active == DockTab::Styles && self.core.has_project()) {
            return None;
        }
        if self.styles_ed.selected.is_none() && !self.styles_ed.is_new {
            return None;
        }
        let mut draft = self.styles_ed.draft.clone();
        if draft.name.trim().is_empty() {
            return None;
        }
        let retarget = self.styles_ed.is_new || self.styles_ed.selected.is_none();
        if !retarget {
            let original = self.styles_ed.selected.clone()?;
            draft.name = original.clone();
            if let Some(saved) = self.core.style_lines().into_iter().find(|line| {
                line.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(&original)
            }) {
                if StyleDraft::from_line(&saved) == draft {
                    return None;
                }
            }
        }
        Some((draft.to_line(), retarget))
    }
}

/// Editor for a style: preview, font, colors (with alpha), border, 3×3 alignment, margins,
/// scale, spacing and angle. Used by the Styles tab and the library editor.
pub(super) fn draft_editor(
    ui: &mut egui::Ui,
    d: &mut StyleDraft,
    previewer: &mut super::style_preview::StylePreviewer,
    families: &[String],
    allow_picker: bool,
    recent: &mut Vec<[u8; 3]>,
) -> DraftColorActions {
    let mut actions = DraftColorActions::default();
    let tokens = theme::current(ui.ctx());
        // Preview with libass (the same as the video); if there is no libass, a simple drawing.
        let drawn = previewer.show(ui, &d.to_line(), t!("Texto de ejemplo AaBb 0123"), Color32::from_rgb(52, 62, 76));
        if !drawn {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        // Neutral and uniform background: so the style's outline and shadow can be seen well.
        painter.rect_filled(rect, tokens.radius, Color32::from_rgb(52, 62, 76));
        let font = egui::FontId::proportional((d.size * 0.5).clamp(14.0, 30.0));
        let anchor = match d.alignment {
            1 | 4 | 7 => egui::Align2::LEFT_CENTER,
            3 | 6 | 9 => egui::Align2::RIGHT_CENTER,
            _ => egui::Align2::CENTER_CENTER,
        };
        let x = match anchor {
            egui::Align2::LEFT_CENTER => rect.left() + 12.0,
            egui::Align2::RIGHT_CENTER => rect.right() - 12.0,
            _ => rect.center().x,
        };
        let y = match d.alignment {
            7..=9 => rect.top() + 18.0,
            4..=6 => rect.center().y,
            _ => rect.bottom() - 18.0,
        };
        outlined_text_at(&painter, egui::pos2(x, y), anchor, t!("Texto de ejemplo"), font, d);
        }

        ui.add_space(theme::space::SM);
        widgets::card(ui, |ui| {
            widgets::form_row(ui, t!("Nombre"), |ui| {
                ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(ui.available_width()));
            });
            widgets::form_row(ui, t!("Fuente"), |ui| {
                super::font_picker::font_combo(ui, "style-font", &mut d.font, families);
            });
            widgets::form_row(ui, t!("Tamaño"), |ui| {
                ui.add(egui::DragValue::new(&mut d.size).range(4.0..=400.0).speed(0.5));
                ui.add_space(theme::space::MD);
                for (on, glyph, tip) in [
                    (&mut d.bold, icon::TEXT_B, t!("Negrita")),
                    (&mut d.italic, icon::TEXT_ITALIC, t!("Cursiva")),
                    (&mut d.underline, icon::TEXT_UNDERLINE, t!("Subrayado")),
                    (&mut d.strike, icon::TEXT_STRIKETHROUGH, t!("Tachado")),
                ] {
                    if widgets::icon_toggle(ui, glyph, tip, None, *on).clicked() {
                        *on = !*on;
                    }
                }
            });
            ui.add_space(theme::space::SM);
            widgets::field_label(ui, t!("Colores"));
            ui.horizontal_wrapped(|ui| {
                for field in [
                    StyleColorField::Primary,
                    StyleColorField::Secondary,
                    StyleColorField::Outline,
                    StyleColorField::Back,
                ] {
                    let color = match field {
                        StyleColorField::Primary => &mut d.primary,
                        StyleColorField::Secondary => &mut d.secondary,
                        StyleColorField::Outline => &mut d.outline_color,
                        StyleColorField::Back => &mut d.back,
                    };
                    let label = style_field_label(field);
                    let mut eyedropper = false;
                    let response = color_button_alpha(
                        ui,
                        ui.make_persistent_id(("style-color", label)),
                        color,
                        recent,
                        &mut eyedropper,
                    )
                    .on_hover_text(label);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                    });
                    if allow_picker && (eyedropper || eyedropper_button(ui).clicked()) {
                        actions.arm = Some(field);
                    }
                    ui.label(egui::RichText::new(label).size(12.0).color(tokens.text_weak));
                    ui.add_space(theme::space::SM);
                }
            });
            ui.add_space(theme::space::SM);
            widgets::form_row(ui, t!("Borde"), |ui| {
                ui.selectable_value(&mut d.border_style, 1, t!("Contorno"));
                ui.selectable_value(&mut d.border_style, 3, t!("Caja"));
            });
            widgets::form_row(ui, t!("Grosor"), |ui| {
                ui.add(egui::DragValue::new(&mut d.outline).range(0.0..=20.0).speed(0.1));
                ui.add_space(theme::space::MD);
                widgets::field_label(ui, t!("Sombra"));
                ui.add(egui::DragValue::new(&mut d.shadow).range(0.0..=20.0).speed(0.1));
            });
        });

        widgets::collapsible(ui, "style-position", icon::ARROWS_OUT_CARDINAL, t!("Posición y espaciado"), false, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    widgets::field_label(ui, t!("Alineación"));
                    for row in [[7_u8, 8, 9], [4, 5, 6], [1, 2, 3]] {
                        ui.horizontal_wrapped(|ui| {
                            for n in row {
                                if widgets::chip(ui, &n.to_string(), d.alignment == n).clicked() {
                                    d.alignment = n;
                                }
                            }
                        });
                    }
                });
                ui.add_space(theme::space::LG);
                ui.vertical(|ui| {
                    widgets::field_label(ui, t!("Márgenes (izq · der · vert)"));
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::DragValue::new(&mut d.margin_l).range(0..=2000));
                        ui.add(egui::DragValue::new(&mut d.margin_r).range(0..=2000));
                        ui.add(egui::DragValue::new(&mut d.margin_v).range(0..=2000));
                    });
                });
            });
            widgets::form_row(ui, t!("Escala %"), |ui| {
                ui.add(egui::DragValue::new(&mut d.scale_x).range(1.0..=1000.0));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut d.scale_y).range(1.0..=1000.0));
            });
            widgets::form_row(ui, t!("Espaciado"), |ui| {
                ui.add(egui::DragValue::new(&mut d.spacing).range(-50.0..=200.0).speed(0.1));
                ui.add_space(theme::space::MD);
                widgets::field_label(ui, t!("Ángulo"));
                ui.add(egui::DragValue::new(&mut d.angle).range(-360.0..=360.0));
            });
        });
    actions
}

/// Text with outline and shadow simulated with the style's colors.
pub(super) fn outlined_text(painter: &egui::Painter, center: egui::Pos2, text: &str, font: egui::FontId, d: &StyleDraft) {
    outlined_text_at(painter, center, egui::Align2::CENTER_CENTER, text, font, d);
}

pub(super) fn outlined_text_at(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: &str,
    font: egui::FontId,
    d: &StyleDraft,
) {
    let reach = (d.outline * 0.5).clamp(0.0, 3.0);
    if d.shadow > 0.0 {
        let offset = egui::vec2(d.shadow * 0.7, d.shadow * 0.7);
        painter.text(pos + offset, anchor, text, font.clone(), d.back.gamma_multiply(1.4));
    }
    if reach > 0.0 {
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (-0.7, -0.7), (0.7, 0.7), (-0.7, 0.7), (0.7, -0.7)] {
            painter.text(
                pos + egui::vec2(dx * reach, dy * reach),
                anchor,
                text,
                font.clone(),
                d.outline_color,
            );
        }
    }
    painter.text(pos, anchor, text, font, d.primary);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "Cartel,Arial,40,&H0000D7FF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,8,20,20,30,1";

    #[test]
    fn a_style_line_round_trips_through_the_draft() {
        let draft = StyleDraft::from_line(LINE);
        assert_eq!(draft.name, "Cartel");
        assert_eq!(draft.size, 40.0);
        assert!(draft.bold && !draft.italic);
        assert_eq!(draft.alignment, 8);
        assert_eq!(draft.primary, Color32::from_rgb(0xFF, 0xD7, 0x00));
        assert_eq!(draft.to_line(), LINE);
    }

    #[test]
    fn ass_colors_keep_alpha_and_channel_order() {
        let c = parse_ass_color("&H80102030", Color32::BLACK);
        assert_eq!(c.to_srgba_unmultiplied(), [0x30, 0x20, 0x10, 127]);
        assert_eq!(ass_color(Color32::from_rgb(1, 2, 3)), "&H00030201");
        assert_eq!(parse_ass_color("basura", Color32::RED), Color32::RED);
    }

    #[test]
    fn short_lines_fall_back_to_defaults_and_commas_never_leak_into_names() {
        let draft = StyleDraft::from_line("Solo,Verdana");
        assert_eq!(draft.font, "Verdana");
        assert_eq!(draft.size, 48.0);
        let mut named = StyleDraft::default();
        named.name = "A,B".into();
        assert!(named.to_line().starts_with("A B,Arial,"));
    }

    #[test]
    fn unique_names_skip_existing_ones() {
        let existing = vec!["Estilo".to_owned(), "estilo 2".to_owned()];
        assert_eq!(unique_name(&existing, "Estilo"), "Estilo 3");
        assert_eq!(unique_name(&existing, "Otro"), "Otro");
    }
}
