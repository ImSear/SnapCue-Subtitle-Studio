//! Subtitle table: action bar with icons, filter and virtualized rows
//! with reading indicators, overlaps and video position.

use super::*;
use crate::subtext::{self, Severity};
use crate::widgets;
use crate::{t, tf};
use egui::text::LayoutJob;
use egui_phosphor::regular as icon;

/// Row height: admits two lines of text (subtitles usually take two).
pub(super) const ROW_H: f32 = 42.0;
const HEADER_H: f32 = 26.0;

pub(super) fn filter_id() -> egui::Id {
    egui::Id::new("subtitle-grid-filter")
}

/// One projection for the visible document. Playback, scrolling and pointer movement do not
/// change the filter or order, so they should never re-sort or re-tokenize the whole script.
#[derive(Default)]
pub(super) struct GridRows {
    document: Option<(u64, u64)>,
    filter: String,
    sort: Option<(snapcue_editor::LineSort, bool)>,
    selection: Option<std::collections::BTreeSet<u64>>,
    rows: Vec<usize>,
}

/// Action requested from a row's context menu.
enum RowAction {
    SeekTo(Time),
    Duplicate,
    Delete,
    ToggleComment(bool),
    Split,
    Cut,
    Copy,
    Paste,
    PasteOver,
    SelectSame(crate::select_by::SelectField),
    OpenSelectBy,
}

/// Click on a row (with the modifiers pressed).
pub(super) struct RowClick {
    id: u64,
    ctrl: bool,
    shift: bool,
}

impl RowClick {
    #[cfg(test)]
    pub(super) fn plain(id: u64) -> Self {
        Self {
            id,
            ctrl: false,
            shift: false,
        }
    }
    #[cfg(test)]
    pub(super) fn ctrl(id: u64) -> Self {
        Self {
            id,
            ctrl: true,
            shift: false,
        }
    }
    #[cfg(test)]
    pub(super) fn shift(id: u64) -> Self {
        Self {
            id,
            ctrl: false,
            shift: true,
        }
    }
}

/// Visible columns according to the available width.
struct Columns {
    number: (f32, f32),
    start: (f32, f32),
    end: Option<(f32, f32)>,
    cps: Option<(f32, f32)>,
    style: Option<(f32, f32)>,
    text: (f32, f32),
}

/// Widths the user can adjust by dragging the header edges.
#[derive(Clone, Copy, PartialEq, Debug)]
struct ColumnWidths {
    time: f32,
    style: f32,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            time: 74.0,
            style: 84.0,
        }
    }
}

/// Minimum width the text must keep to show each optional column.
/// Gap between the "end" column and the next one (CPS or text).
const END_GAP: f32 = 12.0;
const TEXT_MIN_FOR_END: f32 = 92.0;
const TEXT_MIN_FOR_CPS: f32 = 178.0;
const TEXT_MIN_FOR_STYLE: f32 = 178.0;

impl Columns {
    fn for_width(left: f32, width: f32, sizes: ColumnWidths) -> Self {
        let right = left + width - 26.0;
        let mut x = left + 14.0;
        let number = (x, x + 34.0);
        x = number.1 + 4.0;
        let start = (x, x + sizes.time);
        x = start.1 + 14.0;
        let end = (right - (x + sizes.time + END_GAP) >= TEXT_MIN_FOR_END).then(|| {
            let range = (x, x + sizes.time);
            x = range.1 + END_GAP;
            range
        });
        let cps = (end.is_some() && right - (x + 48.0) >= TEXT_MIN_FOR_CPS).then(|| {
            let range = (x, x + 40.0);
            x = range.1 + 8.0;
            range
        });
        let style =
            (cps.is_some() && right - (x + sizes.style + 6.0) >= TEXT_MIN_FOR_STYLE).then(|| {
                let range = (x, x + sizes.style);
                x = range.1 + 6.0;
                range
            });
        let text = (x, right);
        Self {
            number,
            start,
            end,
            cps,
            style,
            text,
        }
    }
}

/// Text in several rows (maximum `rows`), vertically centered on `y`, with "…" if it does not fit.
fn paint_wrapped(
    painter: &egui::Painter,
    cell: (f32, f32),
    y: f32,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    rows: usize,
) {
    let width = (cell.1 - cell.0).max(1.0);
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('…');
    let galley = painter.layout_job(job);
    let pos = egui::pos2(cell.0, y - galley.size().y / 2.0);
    painter.galley(pos, galley, color);
}

pub(super) fn paint_clipped(
    painter: &egui::Painter,
    cell: (f32, f32),
    y: f32,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
) {
    let width = (cell.1 - cell.0).max(1.0);
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let galley = painter.layout_job(job);
    let pos = egui::pos2(cell.0, y - galley.size().y / 2.0);
    painter.galley(pos, galley, color);
}

impl SnapCueApp {
    pub(super) fn subtitle_list(&mut self, ctx: &egui::Context) {
        if !self.settings.settings().panels.subtitles {
            self.subtitle_rect = None;
            if let Some(edge) = self.hidden_tab_edge(ctx, Area::Subtitles) {
                self.hidden_strip(ctx, "subtitles-hidden", edge, &[Area::Subtitles]);
            }
            return;
        }
        let tokens = theme::current(ctx);
        let width = self.settings.settings().panels.subtitles_width;
        let max = self
            .side_panel_room(ctx, Area::Subtitles)
            .max(areas::SUBTITLES_MIN_WIDTH);
        let mut panel = egui::SidePanel::left("subtitles")
            .default_width(width.clamp(areas::SUBTITLES_MIN_WIDTH, max))
            .width_range(areas::SUBTITLES_MIN_WIDTH..=max)
            .resizable(true);
        if let Some((forced_width, _, _)) = self.forced {
            panel = panel.exact_width(forced_width.clamp(areas::SUBTITLES_MIN_WIDTH, max));
        }
        let response = panel
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| self.subtitle_list_contents(ui));
        self.subtitle_rect = Some(response.response.rect);
        let width = response.response.rect.width();
        if (width - self.settings.settings().panels.subtitles_width).abs() > 1.0 {
            self.settings.settings_mut().panels.subtitles_width = width;
        }
    }

    /// The subtitle list taking the whole central area (the video is hidden).
    pub(super) fn subtitle_list_central(&mut self, ctx: &egui::Context) {
        // The hidden video's tab, on the side of the centre where the video was.
        if let Some(edge) = self.hidden_tab_edge(ctx, Area::Video) {
            self.hidden_strip(ctx, "video-hidden", edge, &[Area::Video]);
        }
        let tokens = theme::current(ctx);
        let response = egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| self.subtitle_list_contents(ui));
        self.subtitle_rect = Some(response.response.rect);
        self.video_rect = None;
    }

    /// Toolbar, filter and table, in a box of exactly the panel's size (nothing in it can widen the panel).
    fn subtitle_list_contents(&mut self, ui: &mut egui::Ui) {
        areas::fixed_area(ui, |ui| {
            self.grid_toolbar(ui);
            ui.add(egui::Separator::default().spacing(0.0));
            self.grid_table(ui);
        });
    }

    /// Review mode: the subtitles go in a bottom panel (like the track of a video
    /// editor) and all the rest of the space is for the video.
    pub(super) fn review_panel(&mut self, ctx: &egui::Context) {
        if !self.settings.settings().panels.subtitles {
            self.subtitle_rect = None;
            if let Some(edge) = self.hidden_tab_edge(ctx, Area::Subtitles) {
                self.hidden_strip(ctx, "review-subs-hidden", edge, &[Area::Subtitles]);
            }
            return;
        }
        let tokens = theme::current(ctx);
        let height = self.settings.settings().panels.review_height;
        let max = (ctx.content_rect().height() * 0.8).max(areas::REVIEW_MIN_HEIGHT);
        let response = egui::TopBottomPanel::bottom("review-subs")
            .default_height(height.clamp(areas::REVIEW_MIN_HEIGHT, max))
            .height_range(areas::REVIEW_MIN_HEIGHT..=max)
            .resizable(true)
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| self.subtitle_list_contents(ui));
        self.subtitle_rect = Some(response.response.rect);
        let measured = response.response.rect.height();
        if (measured - self.settings.settings().panels.review_height).abs() > 1.0 {
            self.settings.settings_mut().panels.review_height = measured;
        }
    }

    fn grid_toolbar(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let mut sort_document: Option<(snapcue_editor::LineSort, bool)> = None;
        let mut apply_view_order = false;
        // The filter row stays up in every layout, so selecting lines never adds or removes a row.
        egui::Frame::new()
            .fill(tokens.surface)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
                    let has_project = self.core.has_project();
                    let sel_count = self.core.selection.selected.len();
                    let any_selected = sel_count > 0;
                    if widgets::icon_button(
                        ui,
                        icon::PLUS,
                        t!("Nueva línea (2 s desde la posición actual)"),
                        None,
                        has_project,
                    )
                    .clicked()
                    {
                        self.core.insert_line();
                    }
                    if widgets::icon_button(
                        ui,
                        icon::COPY,
                        t!("Duplicar las líneas seleccionadas"),
                        Some(&self.shortcuts.label(Command::LineDuplicate)),
                        any_selected,
                    )
                    .clicked()
                    {
                        self.core.duplicate_selected();
                    }
                    if widgets::icon_button(
                        ui,
                        icon::SCISSORS,
                        t!("Dividir la línea activa (por el vídeo o a la mitad)"),
                        None,
                        self.core.selection.active.is_some(),
                    )
                    .clicked()
                    {
                        self.core.split_active_line();
                    }
                    if widgets::icon_button(
                        ui,
                        icon::LINK,
                        t!("Unir las líneas seleccionadas con \\N"),
                        Some(&self.shortcuts.label(Command::LineJoin)),
                        sel_count >= 2,
                    )
                    .clicked()
                    {
                        self.core.join_selected("\\N");
                    }
                    ui.add_enabled_ui(has_project, |ui| {
                        ui.menu_button(egui::RichText::new(icon::SORT_ASCENDING).size(17.0), |ui| {
                            use snapcue_editor::LineSort;
                            ui.label(egui::RichText::new(t!("Ordenar el documento por…")).strong());
                            for key in [
                                LineSort::Start,
                                LineSort::End,
                                LineSort::Duration,
                                LineSort::Style,
                                LineSort::Actor,
                                LineSort::Text,
                                LineSort::Layer,
                            ] {
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [70.0, 20.0],
                                        egui::Label::new(egui::RichText::new(key.label()).size(13.0)),
                                    );
                                    if ui
                                        .button(icon::SORT_ASCENDING)
                                        .on_hover_text(tf!("Ordenar por {key} (ascendente)", key = key.label()))
                                        .clicked()
                                    {
                                        sort_document = Some((key, false));
                                        ui.close();
                                    }
                                    if ui
                                        .button(icon::SORT_DESCENDING)
                                        .on_hover_text(tf!("Ordenar por {key} (descendente)", key = key.label()))
                                        .clicked()
                                    {
                                        sort_document = Some((key, true));
                                        ui.close();
                                    }
                                });
                            }
                            ui.separator();
                            if ui
                                .add_enabled(
                                    self.grid_sort.is_some(),
                                    egui::Button::new(t!("Aplicar el orden de la vista al documento")),
                                )
                                .on_hover_text(t!("Reordena el documento como se ve la tabla (clic en una cabecera)"))
                                .clicked()
                            {
                                apply_view_order = true;
                                ui.close();
                            }
                        })
                        .response
                        .on_hover_text(t!("Ordenar: la tabla (clic en las cabeceras) o el documento"));
                    });
                    if widgets::icon_button(
                        ui,
                        icon::TRASH,
                        t!("Eliminar las líneas seleccionadas"),
                        Some(&self.shortcuts.label(Command::LineDelete)),
                        any_selected,
                    )
                    .clicked()
                    {
                        self.core.remove_selected();
                    }
                    if sel_count > 1 {
                        if widgets::icon_button(
                            ui,
                            icon::CARET_UP,
                            t!("Ir a la anterior seleccionada"),
                            Some(&self.shortcuts.label(Command::SelectionPrev)),
                            true,
                        )
                        .clicked()
                        {
                            self.focus_selected_step(false);
                        }
                        if widgets::icon_button(
                            ui,
                            icon::CARET_DOWN,
                            t!("Ir a la siguiente seleccionada"),
                            Some(&self.shortcuts.label(Command::SelectionNext)),
                            true,
                        )
                        .clicked()
                        {
                            self.focus_selected_step(true);
                        }
                    }
                    // The hide button sits at the right end of the row (on its own row when the panel is very narrow).
                    let room = ui.available_size_before_wrap().x;
                    if room >= 24.0 {
                        ui.add_space((room - 24.0).max(0.0));
                    }
                    self.area_hide_button(ui, Area::Subtitles);
                });
                ui.add_space(theme::space::SM);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new(icon::MAGNIFYING_GLASS).color(tokens.text_weak));
                    // The buttons after the box are laid out first, from the right, so the box takes exactly what is
                    // left: with text in it the clear button appears without making the row wider than the panel.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let only_selected = widgets::icon_toggle(
                            ui,
                            icon::LIST_CHECKS,
                            t!("Solo seleccionadas"),
                            None,
                            self.grid_selected_only,
                        );
                        if only_selected.clicked() && !self.core.selection.selected.is_empty() {
                            self.grid_selected_only = !self.grid_selected_only;
                        }
                        let clear = !self.grid_filter.is_empty()
                            && widgets::icon_button(ui, icon::X, t!("Borrar el filtro"), None, true).clicked();
                        let filter = ui
                            .add(
                                egui::TextEdit::singleline(&mut self.grid_filter)
                                    // Inserting the clear button above changes the automatic widget ID.
                                    .id(filter_id())
                                    .hint_text(t!("Filtrar por texto, actor o estilo…"))
                                    .desired_width(ui.available_width().max(24.0)),
                            )
                            .on_hover_text(t!(
                                "Cada palabra busca en el texto visible, el actor y el estilo, sin distinguir mayúsculas ni acentos. Una palabra con \\ también busca en el texto crudo: \\pos deja las líneas con esa etiqueta, y hola sigue encontrando {\\b1}hola."
                            ));
                        if clear {
                            self.grid_filter.clear();
                            filter.request_focus();
                        }
                    });
                });
            });
        if let Some((key, descending)) = sort_document {
            self.core.sort_lines_by(key, descending);
            self.grid_sort = None;
        }
        if apply_view_order {
            if let Some((key, descending)) = self.grid_sort {
                let mut lines = self
                    .core
                    .document()
                    .map(|d| d.lines.clone())
                    .unwrap_or_default();
                lines.sort_by(|a, b| snapcue_editor::compare_lines(a, b, key, descending));
                let ids: Vec<u64> = lines.iter().map(|l| l.id).collect();
                self.core.apply_visible_order(&ids);
                self.grid_sort = None;
            }
        }
    }

    fn grid_table(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let ctx = ui.ctx().clone();
        let Some(document) = self.core.document() else {
            ui.add_space(theme::space::XL);
            widgets::empty_state(
                ui,
                icon::SUBTITLES,
                t!("Sin proyecto"),
                t!("Crea un subtítulo nuevo o abre un archivo .ass/.srt."),
            );
            ui.add_space(theme::space::LG);
            let mut command = None;
            ui.vertical_centered(|ui| {
                if widgets::primary_button(ui, t!("Nuevo subtítulo")).clicked() {
                    command = Some(Command::SubtitleNew);
                }
                if ui.button(t!("Abrir subtítulos…")).clicked() {
                    command = Some(Command::SubtitleOpen);
                }
            });
            if let Some(command) = command {
                self.run_command(command, &ctx);
            }
            return;
        };
        let position = self
            .core
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default();
        let active = self.core.selection.active;
        let selected = &self.core.selection.selected;
        let filter = self.grid_filter.trim();
        let lines = &document.lines;
        // A view sort is a temporary look: lines that appear (pasted, inserted, duplicated, split, transcribed, restored by an
        // undo) must show up where they were put, not wherever the sort would take them, and another document starts unsorted.
        let uid = self.core.doc_key().0;
        match self.grid_seen {
            Some((seen_uid, seen_len)) if seen_uid == uid && lines.len() <= seen_len => {}
            Some((seen_uid, _)) if seen_uid == uid => self.grid_sort = None,
            Some(_) => self.grid_sort = None,
            None => {}
        }
        self.grid_seen = Some((uid, lines.len()));
        if self.grid_selected_only && selected.is_empty() {
            self.grid_selected_only = false;
        }
        let chosen = self.grid_selected_only.then_some(selected);
        let key = self.core.doc_key();
        let view = &mut self.grid_rows;
        if view.document != Some(key) || view.sort != self.grid_sort || view.filter != filter
            || view.selection.as_ref() != chosen
        {
            view.document = Some(key);
            view.sort = self.grid_sort;
            view.filter.clear();
            view.filter.push_str(filter);
            view.selection = chosen.cloned();
            view.rows.clear();
            view.rows.extend((0..lines.len()).filter(|&index| {
                let line = &lines[index];
                chosen.is_none_or(|ids| ids.contains(&line.id))
                    && (filter.is_empty() || subtext::matches_all_words(filter, &[&line.text, &line.actor, &line.style]))
            }));
            if let Some((column, descending)) = self.grid_sort {
                view.rows.sort_by(|a, b| snapcue_editor::compare_lines(&lines[*a], &lines[*b], column, descending));
            }
            self.grid_view_ids.clear();
            self.grid_view_ids.extend(view.rows.iter().map(|&index| lines[index].id));
        }
        let rows = &self.grid_rows.rows;

        // Column header.
        let panels = &self.settings.settings().panels;
        let sizes = ColumnWidths {
            time: panels.grid_time_width,
            style: panels.grid_style_width,
        };
        let width = ui.available_width();
        let (header, _) = ui.allocate_exact_size(egui::vec2(width, HEADER_H), egui::Sense::hover());
        let cols = Columns::for_width(header.left(), header.width(), sizes);
        {
            let painter = ui.painter_at(header);
            painter.rect_filled(header, 0.0, tokens.background);
            let font = egui::FontId::proportional(12.0);
            let y = header.center().y;
            paint_clipped(
                &painter,
                cols.number,
                y,
                "#",
                font.clone(),
                tokens.text_weak,
            );
            paint_clipped(
                &painter,
                cols.start,
                y,
                t!("INICIO"),
                font.clone(),
                tokens.text_weak,
            );
            if let Some(end) = cols.end {
                paint_clipped(&painter, end, y, t!("FIN"), font.clone(), tokens.text_weak);
            }
            if let Some(cps) = cols.cps {
                paint_clipped(&painter, cps, y, "CPS", font.clone(), tokens.text_weak);
            }
            if let Some(style) = cols.style {
                paint_clipped(
                    &painter,
                    style,
                    y,
                    t!("ESTILO"),
                    font.clone(),
                    tokens.text_weak,
                );
            }
            let selected_count = self.core.selection.selected.len();
            let off = self.selected_rows_offscreen();
            let header_text = if off > 0 {
                tf!(
                    "TEXTO  ·  {shown} de {total}  ·  {selected} sel. · {off} fuera de la vista",
                    shown = rows.len(),
                    total = lines.len(),
                    selected = selected_count,
                    off = off
                )
            } else {
                tf!(
                    "TEXTO  ·  {shown} de {total}  ·  {selected} sel.",
                    shown = rows.len(),
                    total = lines.len(),
                    selected = selected_count
                )
            };
            paint_clipped(
                &painter,
                cols.text,
                y,
                &header_text,
                font,
                tokens.text_weak,
            );
        }
        // Sortable headers: click = ascending, another click = descending, another = document order.
        {
            use snapcue_editor::LineSort;
            let mut cells: Vec<((f32, f32), Option<LineSort>, &str)> = vec![
                (cols.number, None, "#"),
                (cols.start, Some(LineSort::Start), t!("INICIO")),
            ];
            if let Some(end) = cols.end {
                cells.push((end, Some(LineSort::End), t!("FIN")));
            }
            if let Some(style) = cols.style {
                cells.push((style, Some(LineSort::Style), t!("ESTILO")));
            }
            cells.push((cols.text, Some(LineSort::Text), t!("TEXTO")));
            let font = egui::FontId::proportional(12.0);
            let mut new_sort = self.grid_sort;
            for (cell, key, label) in cells {
                let rect = egui::Rect::from_min_max(
                    egui::pos2(cell.0 - 3.0, header.top()),
                    egui::pos2(cell.1.max(cell.0 + 24.0), header.bottom()),
                );
                let id = ui.id().with(("grid-sort", label));
                let response = ui
                    .interact(rect, id, egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(match key {
                        Some(k) => tf!(
                            "Ordenar la vista por {key} (clic: ascendente · otro clic: descendente · otro: orden del documento)",
                            key = k.label()
                        ),
                        None => t!("Quitar el orden de la vista (vuelve al orden del documento)").to_owned(),
                    });
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        tf!("Ordenar por {label}", label = label),
                    )
                });
                let sorted = key.is_some() && self.grid_sort.map(|(k, _)| k) == key;
                if response.hovered() && !sorted {
                    ui.painter().text(
                        egui::pos2(cell.0, header.center().y),
                        egui::Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        tokens.text,
                    );
                }
                if sorted {
                    let descending = self.grid_sort.map(|(_, d)| d).unwrap_or(false);
                    ui.painter().text(
                        egui::pos2(cell.0, header.center().y),
                        egui::Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        tokens.accent,
                    );
                    // The arrow goes to the right edge of the cell (it does not overwrite "· N of M").
                    ui.painter().text(
                        egui::pos2(cell.1.max(cell.0 + 24.0) - 8.0, header.center().y),
                        egui::Align2::RIGHT_CENTER,
                        if descending {
                            icon::CARET_DOWN
                        } else {
                            icon::CARET_UP
                        },
                        egui::FontId::proportional(12.0),
                        tokens.accent,
                    );
                }
                if response.clicked() {
                    new_sort = match (key, self.grid_sort) {
                        (None, _) => None,
                        (Some(k), Some((cur, false))) if cur == k => Some((k, true)),
                        (Some(k), Some((cur, true))) if cur == k => None,
                        (Some(k), _) => Some((k, false)),
                    };
                }
            }
            self.grid_sort = new_sort;
        }
        // Legend of the warning dot that appears at the end of each row.
        {
            let dot = egui::pos2(header.right() - 12.0, header.center().y);
            ui.painter().text(
                dot,
                egui::Align2::CENTER_CENTER,
                icon::WARNING_CIRCLE,
                egui::FontId::proportional(13.0),
                tokens.text_faint,
            );
            ui.interact(
                egui::Rect::from_center_size(dot, egui::vec2(20.0, header.height())),
                ui.id().with("grid-legend"),
                egui::Sense::hover(),
            )
            .on_hover_text(t!("Un punto al final de la fila indica un aviso: lectura rápida, línea demasiado larga, solape o duración corta."));
        }
        // Draggable edges: adjust the width of the time and style columns.
        let mut resized = sizes;
        let time_edge = cols.end.unwrap_or(cols.start).1 + 2.0;
        resized.time = column_handle(
            ui,
            header,
            time_edge,
            sizes.time,
            "grid-col-time",
            60.0,
            130.0,
        );
        if let Some(style) = cols.style {
            resized.style = column_handle(
                ui,
                header,
                style.1 + 3.0,
                sizes.style,
                "grid-col-style",
                50.0,
                220.0,
            );
        }
        if resized != sizes {
            let panels = &mut self.settings.settings_mut().panels;
            panels.grid_time_width = resized.time;
            panels.grid_style_width = resized.style;
        }
        let sizes = resized;

        if rows.is_empty() {
            let empty = ui.available_rect_before_wrap();
            widgets::empty_state(
                ui,
                icon::MAGNIFYING_GLASS,
                t!("Sin resultados"),
                t!("Ninguna línea coincide con el filtro."),
            );
            let response = ui.interact(empty, ui.id().with("grid-empty"), egui::Sense::click());
            let mut requested = None;
            response.context_menu(|ui| {
                let paste = egui::Button::new(t!("Pegar"))
                    .shortcut_text(self.shortcuts.label(Command::LinePaste));
                if ui
                    .add_enabled(self.command_enabled(Command::LinePaste), paste)
                    .clicked()
                {
                    requested = Some(Command::LinePaste);
                    ui.close();
                }
            });
            if let Some(command) = requested {
                self.run_command(command, &ctx);
            }
            return;
        }

        // If the active line changed (keyboard, go to…), it brings it into view.
        // A roster click or the next/previous buttons ask to centre that row instead.
        let mut scroll_area = egui::ScrollArea::vertical()
            .id_salt("tabla_subtitulos")
            .auto_shrink([false, false]);
        let mut centered = false;
        if let Some(target) = self.grid_center_on.take() {
            if let Some(row) = rows.iter().position(|index| lines[*index].id == target) {
                let top = row as f32 * ROW_H;
                let view = ui.available_height().max(ROW_H);
                let max_offset = (rows.len() as f32 * ROW_H - view).max(0.0);
                let offset = (top - (view - ROW_H) * 0.5).clamp(0.0, max_offset);
                scroll_area = scroll_area.vertical_scroll_offset(offset);
                centered = true;
            }
        }
        if centered {
            self.grid_last_active = active;
        } else if active != self.grid_last_active {
            if let Some(row) =
                active.and_then(|id| rows.iter().position(|index| lines[*index].id == id))
            {
                let top = row as f32 * ROW_H;
                let view = ui.available_height().max(ROW_H);
                let current = self.grid_scroll_y;
                // The selection counter is an extra toolbar row. It shrinks this view by
                // less than one row on the same frame the active line changes. If that
                // line already fit, keep the offset so the table does not jump.
                let previous = self.grid_view_height;
                let fit_before = previous > 1.0
                    && top >= current - 0.5
                    && top + ROW_H <= current + previous + 0.5;
                let shrunk_a_little =
                    previous > view + 8.0 && (previous - view) < ROW_H + 8.0;
                if !(fit_before && shrunk_a_little) && top < current {
                    scroll_area = scroll_area.vertical_scroll_offset(top);
                } else if !(fit_before && shrunk_a_little) && top + ROW_H > current + view {
                    scroll_area = scroll_area.vertical_scroll_offset(top + ROW_H - view);
                }
            }
            self.grid_last_active = active;
        }

        let mut click: Option<RowClick> = None;
        let mut right_click: Option<u64> = None;
        let mut double_clicked: Option<Time> = None;
        let mut action: Option<(u64, RowAction)> = None;
        let modifiers = ui.input(|i| i.modifiers);
        let checks = self.review.checks(&self.settings.settings().checks);
        let cut_enabled = self.command_enabled(Command::LineCut);
        let copy_enabled = self.command_enabled(Command::LineCopy);
        let paste_enabled = self.command_enabled(Command::LinePaste);
        let paste_over_enabled = self.command_enabled(Command::LinePasteOver);
        let cut_shortcut = self.shortcuts.label(Command::LineCut);
        let copy_shortcut = self.shortcuts.label(Command::LineCopy);
        let paste_shortcut = self.shortcuts.label(Command::LinePaste);
        let paste_over_shortcut = self.shortcuts.label(Command::LinePasteOver);
        // `show_rows` measures a row with the spacing the ui has when it is called: with the usual 4 px the scroll
        // area believed every row was 46 px tall while they are drawn 42 px tall, and the gap grew with the row number
        // (by line 50 the active row was five rows out of view). The rows touch each other, so there is no spacing.
        let outer_spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let output = scroll_area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in range {
                let index = rows[row];
                let line = &lines[index];
                let is_active = active == Some(line.id);
                let is_selected = is_active || selected.contains(&line.id);
                let visible = line.start.0 <= position.0 && position.0 < line.end.0;
                let next_start = lines.get(index + 1).map(|next| next.start);
                let issues = subtext::check_with(
                    &line.text,
                    line.start,
                    line.end,
                    next_start,
                    line.comment,
                    &checks,
                );
                let worst = subtext::worst(&issues);

                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), ROW_H),
                    egui::Sense::click(),
                );
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let painter = ui.painter_at(rect);
                let fill = if is_active {
                    widgets::blend(tokens.accent, tokens.accent_soft, 0.35)
                } else if is_selected {
                    tokens.accent_soft
                } else if response.hovered() {
                    tokens.surface_hover
                } else if index % 2 == 1 {
                    widgets::blend(tokens.surface_high, tokens.surface, 0.45)
                } else {
                    tokens.surface
                };
                painter.rect_filled(rect, 0.0, fill);
                if is_active {
                    painter.rect_filled(
                        egui::Rect::from_min_size(rect.min, egui::vec2(4.0, rect.height())),
                        0.0,
                        tokens.accent,
                    );
                    painter.rect_stroke(
                        rect,
                        egui::CornerRadius::ZERO,
                        egui::Stroke::new(1.0_f32, tokens.accent),
                        egui::StrokeKind::Inside,
                    );
                } else if is_selected {
                    painter.rect_filled(
                        egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
                        0.0,
                        tokens.accent,
                    );
                }
                let cols = Columns::for_width(rect.left(), rect.width(), sizes);
                let y = rect.center().y;
                let mono = egui::FontId::monospace(12.5);
                let body = egui::FontId::proportional(13.5);
                // In light mode, the green on the selected row (pale green) loses contrast.
                let time_color = if visible && !(is_selected && !tokens.dark) {
                    tokens.success
                } else if visible {
                    tokens.text
                } else {
                    tokens.text_weak
                };
                let text_color = if line.comment {
                    tokens.text_faint
                } else {
                    tokens.text
                };
                if visible {
                    painter.circle_filled(egui::pos2(cols.number.1 - 6.0, y), 3.0, tokens.success);
                }
                paint_clipped(
                    &painter,
                    cols.number,
                    y,
                    &(index + 1).to_string(),
                    egui::FontId::proportional(12.5),
                    if is_active {
                        tokens.text
                    } else if is_selected {
                        tokens.accent
                    } else {
                        tokens.text_weak
                    },
                );
                paint_clipped(
                    &painter,
                    cols.start,
                    y,
                    &line.start.ass(),
                    mono.clone(),
                    time_color,
                );
                if let Some(end) = cols.end {
                    paint_clipped(&painter, end, y, &line.end.ass(), mono.clone(), time_color);
                }
                if let Some(cps_col) = cols.cps {
                    if let Some(value) = subtext::cps(&line.text, line.start, line.end)
                        .filter(|_| checks.shows_cps())
                    {
                        if !line.comment {
                            let color = match checks.cps_level(value) {
                                subtext::Severity::Bad => tokens.error,
                                subtext::Severity::Warn => tokens.warning,
                                subtext::Severity::Ok => tokens.text_weak,
                            };
                            paint_clipped(
                                &painter,
                                cps_col,
                                y,
                                &format!("{value:.0}"),
                                mono.clone(),
                                color,
                            );
                        }
                    }
                }
                if let Some(style) = cols.style {
                    let name = if line.style.is_empty() {
                        "Default"
                    } else {
                        &line.style
                    };
                    paint_clipped(
                        &painter,
                        style,
                        y,
                        name,
                        egui::FontId::proportional(12.5),
                        tokens.text_weak,
                    );
                }
                let mut shown = subtext::one_line(&line.text);
                if line.comment {
                    shown = format!("// {shown}");
                }
                paint_wrapped(&painter, cols.text, y, &shown, body, text_color, 2);
                if worst != Severity::Ok {
                    let color = if worst == Severity::Bad {
                        tokens.error
                    } else {
                        tokens.warning
                    };
                    painter.circle_filled(egui::pos2(rect.right() - 12.0, y), 4.0, color);
                }

                let row_label = tf!(
                    "Línea {index}: {text}",
                    index = index + 1,
                    text = subtext::one_line(&line.text)
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        is_selected,
                        row_label.clone(),
                    )
                });
                if response.clicked() {
                    click = Some(RowClick {
                        id: line.id,
                        ctrl: modifiers.ctrl || modifiers.command,
                        shift: modifiers.shift,
                    });
                }
                if response.double_clicked() {
                    double_clicked = Some(line.start);
                }
                if response.secondary_clicked() && !is_selected {
                    right_click = Some(line.id);
                }
                {
                    let mut tip = subtext::one_line(&line.text);
                    for issue in &issues {
                        tip.push_str("\n• ");
                        tip.push_str(&issue.label_with(&checks));
                    }
                    response.clone().on_hover_text(tip);
                }
                response.context_menu(|ui| {
                    let cut = egui::Button::new(t!("Cortar")).shortcut_text(cut_shortcut.clone());
                    if ui.add_enabled(cut_enabled, cut).clicked() {
                        action = Some((line.id, RowAction::Cut));
                        ui.close();
                    }
                    let copy = egui::Button::new(t!("Copiar")).shortcut_text(copy_shortcut.clone());
                    if ui.add_enabled(copy_enabled, copy).clicked() {
                        action = Some((line.id, RowAction::Copy));
                        ui.close();
                    }
                    let paste = egui::Button::new(t!("Pegar")).shortcut_text(paste_shortcut.clone());
                    if ui.add_enabled(paste_enabled, paste).clicked() {
                        action = Some((line.id, RowAction::Paste));
                        ui.close();
                    }
                    let paste_over =
                        egui::Button::new(t!("Pegar reemplazando")).shortcut_text(paste_over_shortcut.clone());
                    if ui.add_enabled(paste_over_enabled, paste_over).clicked() {
                        action = Some((line.id, RowAction::PasteOver));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t!("Seleccionar todas con este estilo")).clicked() {
                        action = Some((line.id, RowAction::SelectSame(crate::select_by::SelectField::Style)));
                        ui.close();
                    }
                    if ui.button(t!("Seleccionar todas con este actor")).clicked() {
                        action = Some((line.id, RowAction::SelectSame(crate::select_by::SelectField::Actor)));
                        ui.close();
                    }
                    if ui.button(t!("Seleccionar todas con este efecto")).clicked() {
                        action = Some((line.id, RowAction::SelectSame(crate::select_by::SelectField::Effect)));
                        ui.close();
                    }
                    if ui.button(t!("Seleccionar todas con esta capa")).clicked() {
                        action = Some((line.id, RowAction::SelectSame(crate::select_by::SelectField::Layer)));
                        ui.close();
                    }
                    if ui.button(t!("Seleccionar por…")).clicked() {
                        action = Some((line.id, RowAction::OpenSelectBy));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t!("Ir al inicio de la línea")).clicked() {
                        action = Some((line.id, RowAction::SeekTo(line.start)));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t!("Duplicar")).clicked() {
                        action = Some((line.id, RowAction::Duplicate));
                        ui.close();
                    }
                    if ui.button(t!("Dividir")).clicked() {
                        action = Some((line.id, RowAction::Split));
                        ui.close();
                    }
                    let label = if line.comment {
                        t!("Quitar comentario")
                    } else {
                        t!("Convertir en comentario")
                    };
                    if ui.button(label).clicked() {
                        action = Some((line.id, RowAction::ToggleComment(!line.comment)));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t!("Eliminar")).clicked() {
                        action = Some((line.id, RowAction::Delete));
                        ui.close();
                    }
                });
            }
        });
        ui.spacing_mut().item_spacing.y = outer_spacing;
        self.grid_scroll_y = output.state.offset.y;
        self.grid_view_height = output.inner_rect.height();

        // Ranges with Shift follow the visible order of the table.
        if let Some(click) = click {
            let plain = !click.ctrl && !click.shift;
            let clicked = click.id;
            let order = std::mem::take(&mut self.grid_view_ids);
            self.apply_row_click(&order, click);
            self.grid_view_ids = order;
            // The user chose a row they can see: the list stays where it is (no scrolling to «bring it into view»,
            // even when that row is only partly visible).
            self.grid_last_active = self.core.selection.active;
            // When choosing a line the video jumps to its start, and "Play"
            // starts from there.
            // A line added to the selection with Shift or Ctrl is shown too; one just removed with Ctrl is not.
            if plain || self.core.selection.selected.contains(&clicked) {
                self.seek_to_active_line();
            }
        }
        if let Some(start) = double_clicked {
            let start = self.core.line_start_seek_time(start);
            self.apply_transport(Transport::Seek(start));
        }
        if let Some(id) = right_click {
            self.core.selection.select(id, false);
            self.grid_last_active = self.core.selection.active;
        }
        if let Some((id, action)) = action {
            if !self.core.selection.selected.contains(&id) {
                self.core.selection.select(id, false);
            }
            match action {
                RowAction::SeekTo(time) => self.apply_transport(Transport::Seek(time)),
                RowAction::Duplicate => {
                    self.core.duplicate_selected();
                }
                RowAction::Split => {
                    self.core.split_active_line();
                }
                RowAction::ToggleComment(value) => {
                    self.core
                        .update_meta(id, None, None, None, None, Some(value));
                }
                RowAction::Delete => {
                    self.core.remove_selected();
                    if self.core.video.is_some() {
                        self.seek_to_active_line();
                    }
                }
                RowAction::Cut => self.run_command(Command::LineCut, &ctx),
                RowAction::Copy => self.run_command(Command::LineCopy, &ctx),
                RowAction::Paste => self.run_command(Command::LinePaste, &ctx),
                RowAction::PasteOver => self.run_command(Command::LinePasteOver, &ctx),
                RowAction::SelectSame(field) => self.select_same_as(id, field),
                RowAction::OpenSelectBy => self.select_by.open = true,
            }
        }
    }

    /// Ctrl toggles a line and moves the anchor. Shift replaces the selection with the
    /// displayed range from the anchor and leaves the anchor where it is.
    pub(super) fn apply_row_click(&mut self, order: &[u64], click: RowClick) {
        if click.shift && !click.ctrl {
            let anchor = self
                .core
                .selection
                .anchor
                .or(self.core.selection.active)
                .filter(|id| order.contains(id));
            if let Some(anchor) = anchor {
                if let (Some(from), Some(to)) = (
                    order.iter().position(|id| *id == anchor),
                    order.iter().position(|id| *id == click.id),
                ) {
                    let (lo, hi) = (from.min(to), from.max(to));
                    self.core.selection.select_span(&order[lo..=hi], click.id);
                    return;
                }
            }
        }
        if click.ctrl {
            self.core.selection.toggle(click.id);
        } else {
            self.core.selection.select(click.id, false);
        }
    }

    /// Selected rows whose rectangle does not meet the table's visible area.
    fn selected_rows_offscreen(&self) -> usize {
        let view = self.grid_view_height;
        if view <= 1.0 || self.core.selection.selected.is_empty() {
            return 0;
        }
        let top = self.grid_scroll_y;
        let bottom = top + view;
        if self.grid_rows.filter.is_empty() {
            let first = ((top + 1.0) / ROW_H).floor() as usize;
            let end = ((bottom - 1.0) / ROW_H).ceil() as usize;
            let selected = &self.core.selection.selected;
            let visible = self.grid_view_ids.iter().skip(first).take(end.saturating_sub(first))
                .filter(|id| selected.contains(id)).count();
            return selected.len().saturating_sub(visible);
        }
        self.grid_view_ids
            .iter()
            .enumerate()
            .filter(|(row, id)| {
                if !self.core.selection.selected.contains(id) {
                    return false;
                }
                let y = *row as f32 * ROW_H;
                y + ROW_H <= top + 1.0 || y >= bottom - 1.0
            })
            .count()
    }

    /// Moves the active line to the previous or next selected row and centres it. The set stays, and the steps do not wrap
    /// around (jumping from the last selected line to the first looked like «down» going up). Past the last (or first)
    /// selected row the selection grows by the row next to it, so the keys never get stuck.
    pub(super) fn focus_selected_step(&mut self, forward: bool) {
        let selected: Vec<u64> = self
            .grid_view_ids
            .iter()
            .copied()
            .filter(|id| self.core.selection.selected.contains(id))
            .collect();
        if selected.is_empty() {
            return;
        }
        let current = self
            .core
            .selection
            .active
            .and_then(|id| selected.iter().position(|candidate| *candidate == id));
        let next = match (current, forward) {
            (None, true) => selected[0],
            (None, false) => selected[selected.len() - 1],
            (Some(index), true) if index + 1 < selected.len() => selected[index + 1],
            (Some(index), false) if index > 0 => selected[index - 1],
            (Some(index), _) => {
                // At the end of the selection: take the row beyond it, if the table has one.
                let edge = selected[index];
                let Some(row) = self.grid_view_ids.iter().position(|id| *id == edge) else {
                    return;
                };
                let beyond = if forward { self.grid_view_ids.get(row + 1) } else { row.checked_sub(1).and_then(|row| self.grid_view_ids.get(row)) };
                let Some(&beyond) = beyond else {
                    return;
                };
                let mut grown = selected.clone();
                grown.push(beyond);
                self.core.selection.select_span(&grown, beyond);
                self.grid_center_on = Some(beyond);
                self.seek_to_active_line();
                return;
            }
        };
        self.core.selection.active = Some(next);
        self.grid_center_on = Some(next);
        // The video shows the line the selection moved to.
        self.seek_to_active_line();
    }

    /// «Seleccionar por…»: a compact window that leaves the table visible.
    pub(super) fn select_by_window(&mut self, ctx: &egui::Context) {
        if !self.select_by.open {
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.select_by.open = false;
            return;
        }
        let mut open = true;
        let mut apply = false;
        let mut cancel = false;
        egui::Window::new(t!("Seleccionar por…"))
            .id(egui::Id::new("select-by"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(340.0)
            .anchor(egui::Align2::LEFT_TOP, egui::vec2(24.0, 64.0))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for field in crate::select_by::SelectField::ALL {
                        if ui.selectable_label(self.select_by.spec.field == field, field.label()).clicked() {
                            self.select_by.spec.field = field;
                        }
                    }
                });
                let enter = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.select_by.spec.query)
                            .hint_text(self.select_by.spec.field.label())
                            .desired_width(ui.available_width()),
                    )
                    .lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if self.select_by.spec.field == crate::select_by::SelectField::Style {
                    ui.checkbox(&mut self.select_by.spec.exact, t!("Estilo exacto"));
                } else if matches!(
                    self.select_by.spec.field,
                    crate::select_by::SelectField::Actor | crate::select_by::SelectField::Effect
                ) {
                    ui.checkbox(&mut self.select_by.spec.exact, t!("Coincidencia exacta"));
                }
                ui.checkbox(&mut self.select_by.spec.comments_only, t!("Solo comentarios"));
                ui.checkbox(&mut self.select_by.spec.with_warnings, t!("Con avisos"));
                ui.horizontal_wrapped(|ui| {
                    for mode in crate::select_by::SelectMode::ALL {
                        if ui.selectable_label(self.select_by.mode == mode, mode.label()).clicked() {
                            self.select_by.mode = mode;
                        }
                    }
                });
                ui.checkbox(&mut self.select_by.whole_document, t!("Todo el documento"))
                    .on_hover_text(t!(
                        "Con un filtro activo se usa la vista. Márcalo para mirar todo el documento."
                    ));
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, t!("Aplicar selección")).clicked() || enter {
                        apply = true;
                    }
                    if ui.button(t!("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            });
        self.select_by.open = open && !cancel;
        if apply {
            self.apply_select_by();
        }
    }

    /// Selects every line in the current scope that shares one field with `id`.
    pub(super) fn select_same_as(&mut self, id: u64, field: crate::select_by::SelectField) {
        let Some(line) = self
            .core
            .document()
            .and_then(|document| document.lines.iter().find(|line| line.id == id).cloned())
        else {
            return;
        };
        let query = match field {
            crate::select_by::SelectField::Style if line.style.is_empty() => "Default".to_owned(),
            crate::select_by::SelectField::Style => line.style,
            crate::select_by::SelectField::Actor => line.actor,
            crate::select_by::SelectField::Effect => line.effect,
            crate::select_by::SelectField::Layer => line.layer.to_string(),
            crate::select_by::SelectField::Text => line.text,
        };
        let spec = crate::select_by::SelectSpec {
            field,
            query,
            exact: true,
            comments_only: false,
            with_warnings: false,
        };
        self.apply_select_spec(&spec, crate::select_by::SelectMode::Replace, false);
    }

    pub(super) fn apply_select_by(&mut self) {
        let spec = self.select_by.spec.clone();
        let mode = self.select_by.mode;
        let whole = self.select_by.whole_document;
        self.apply_select_spec(&spec, mode, whole);
    }

    fn apply_select_spec(
        &mut self,
        spec: &crate::select_by::SelectSpec,
        mode: crate::select_by::SelectMode,
        whole: bool,
    ) {
        let Some(document) = self.core.document() else {
            return;
        };
        let checks = self.review.checks(&self.settings.settings().checks);
        let filtered = !whole && !self.grid_filter.trim().is_empty();
        let scope: std::collections::BTreeSet<u64> = if filtered {
            self.grid_view_ids.iter().copied().collect()
        } else {
            document.lines.iter().map(|line| line.id).collect()
        };
        let mut rows = Vec::new();
        for (index, line) in document.lines.iter().enumerate() {
            if !scope.contains(&line.id) {
                continue;
            }
            let next = document.lines.get(index + 1).map(|next| next.start);
            let has_warning = !subtext::check_with(
                &line.text,
                line.start,
                line.end,
                next,
                line.comment,
                &checks,
            )
            .is_empty();
            rows.push(crate::select_by::SelectLine {
                id: line.id,
                style: line.style.clone(),
                actor: line.actor.clone(),
                effect: line.effect.clone(),
                text: line.text.clone(),
                layer: line.layer,
                comment: line.comment,
                has_warning,
            });
        }
        let Some(hits) = crate::select_by::matching_ids(&rows, spec) else {
            self.core.status = if spec.field == crate::select_by::SelectField::Layer
                && !spec.query.trim().is_empty()
                && spec.query.trim().parse::<i32>().is_err()
            {
                t!("La capa tiene que ser un número").to_owned()
            } else {
                t!("Escribe qué hay que seleccionar").to_owned()
            };
            return;
        };
        let next = crate::select_by::apply_mode(&self.core.selection.selected, &hits, mode);
        let active = self
            .core
            .selection
            .active
            .filter(|id| next.contains(id))
            .or_else(|| self.grid_view_ids.iter().copied().find(|id| next.contains(id)))
            .or_else(|| next.iter().copied().next());
        self.core.selection.selected = next;
        self.core.selection.active = active;
        if let Some(id) = active {
            self.grid_center_on = Some(id);
        }
        self.core.status = tf!(
            "Seleccionadas {count} línea(s)",
            count = self.core.selection.selected.len()
        );
    }
}

/// Draggable border in the header: returns the resulting width (double click = default value).
fn column_handle(
    ui: &mut egui::Ui,
    header: egui::Rect,
    x: f32,
    current: f32,
    id: &str,
    min: f32,
    max: f32,
) -> f32 {
    let tokens = theme::current(ui.ctx());
    let rect = egui::Rect::from_center_size(
        egui::pos2(x, header.center().y),
        egui::vec2(10.0, header.height()),
    );
    let response = ui
        .interact(rect, ui.id().with(id), egui::Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            tf!("Ajustar ancho de columna ({id})", id = id),
        )
    });
    let active = response.hovered() || response.dragged();
    let color = if active { tokens.accent } else { tokens.border };
    let inset = if active { 4.0 } else { 8.0 };
    ui.painter().line_segment(
        [
            egui::pos2(x, header.top() + inset),
            egui::pos2(x, header.bottom() - inset),
        ],
        egui::Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, color),
    );
    let defaults = ColumnWidths::default();
    if response.double_clicked() {
        return if id == "grid-col-time" {
            defaults.time
        } else {
            defaults.style
        };
    }
    if response.dragged() {
        return (current + response.drag_delta().x).clamp(min, max);
    }
    current
}

#[cfg(test)]
mod column_tests {
    use super::{ColumnWidths, Columns};

    #[test]
    fn columns_appear_progressively_as_the_panel_widens() {
        let sizes = ColumnWidths::default();
        let narrow = Columns::for_width(0.0, 340.0, sizes);
        assert!(narrow.end.is_none() && narrow.cps.is_none() && narrow.style.is_none());
        let medium = Columns::for_width(0.0, 420.0, sizes);
        assert!(medium.end.is_some() && medium.cps.is_none());
        let wide = Columns::for_width(0.0, 500.0, sizes);
        assert!(wide.end.is_some() && wide.cps.is_some() && wide.style.is_none());
        let widest = Columns::for_width(0.0, 640.0, sizes);
        assert!(widest.cps.is_some() && widest.style.is_some());
        // The text always keeps a useful width and the columns do not overlap.
        for width in [340.0, 420.0, 500.0, 640.0] {
            let cols = Columns::for_width(0.0, width, sizes);
            assert!(cols.text.1 - cols.text.0 >= 60.0, "texto con {width} px");
            assert!(cols.number.1 <= cols.start.0 && cols.start.1 <= cols.text.0);
        }
    }

    #[test]
    fn wider_user_columns_never_starve_the_text() {
        let sizes = ColumnWidths {
            time: 130.0,
            style: 220.0,
        };
        for width in [340.0, 480.0, 640.0, 900.0] {
            let cols = Columns::for_width(0.0, width, sizes);
            assert!(cols.text.1 - cols.text.0 >= 60.0, "texto con {width} px");
        }
        let cols = Columns::for_width(0.0, 900.0, sizes);
        assert_eq!(cols.start.1 - cols.start.0, 130.0);
        assert_eq!(cols.style.map(|s| s.1 - s.0), Some(220.0));
    }
}
