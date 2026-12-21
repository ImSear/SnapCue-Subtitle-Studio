//! Inspector of the active line: text, times, style, metadata and warnings.

use super::color_editor::color_button;
use super::color_pick::ColorPickTarget;
use super::*;
use crate::subtext::{self, Severity};
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

/// ASS tags of the quick bar: (icon, name, opening, closing).
fn tags() -> [(&'static str, &'static str, &'static str, &'static str); 6] {
    [
        (icon::TEXT_B, t!("Negrita"), "{\\b1}", "{\\b0}"),
        (icon::TEXT_ITALIC, t!("Cursiva"), "{\\i1}", "{\\i0}"),
        (icon::TEXT_UNDERLINE, t!("Subrayado"), "{\\u1}", "{\\u0}"),
        (icon::TEXT_STRIKETHROUGH, t!("Tachado"), "{\\s1}", "{\\s0}"),
        (icon::DROP, t!("Difuminar bordes"), "{\\blur1}", ""),
        (
            icon::GRADIENT,
            t!("Aparecer y desvanecer"),
            "{\\fad(200,200)}",
            "",
        ),
    ]
}

/// Inserts `open` at the cursor (or `open`…`close` around the selection) and returns the
/// new text with the resulting cursor range, in characters.
pub(super) fn apply_tag(
    text: &str,
    range: (usize, usize),
    open: &str,
    close: &str,
) -> (String, usize) {
    let total = text.chars().count();
    let (a, b) = (
        range.0.min(range.1).min(total),
        range.0.max(range.1).min(total),
    );
    let byte = |index: usize| {
        text.char_indices()
            .nth(index)
            .map(|(byte, _)| byte)
            .unwrap_or(text.len())
    };
    let (start, end) = (byte(a), byte(b));
    let mut out = String::with_capacity(text.len() + open.len() + close.len());
    out.push_str(&text[..start]);
    out.push_str(open);
    out.push_str(&text[start..end]);
    if a != b {
        out.push_str(close);
    }
    out.push_str(&text[end..]);
    let cursor = b + open.chars().count() + if a != b { close.chars().count() } else { 0 };
    (out, cursor)
}

/// Characters of the `{…}` block that opens `text` (0 when it starts with plain text).
fn first_block_chars(text: &str) -> usize {
    match (text.starts_with('{'), text.find('}')) {
        (true, Some(end)) => text[..=end].chars().count(),
        _ => 0,
    }
}

/// Applies a format tag from the quick bars (bold, font, alignment…). With part of the text selected it is `apply_tag`:
/// `open`…`close` around the selection. Without a selection the format is for the whole line: `open` goes into the
/// block that opens the text, where it replaces a tag of the same kind instead of piling up (it used to land at the
/// cursor, which is the end of the text whenever the box had not been clicked). Returns the new text and the cursor,
/// in characters, on the same character it was before.
pub(super) fn apply_format_tag(text: &str, range: (usize, usize), open: &str, close: &str) -> (String, usize) {
    use snapcue_editor::asstags::{self, Piece, TagKind};
    if range.0 != range.1 {
        return apply_tag(text, range, open, close);
    }
    let added = match asstags::parse(open).pieces.as_slice() {
        [Piece::Tags(items)]
            if !items.is_empty()
                && items.iter().all(|item| !matches!(item.tag.kind(), TagKind::Unknown | TagKind::Comment)) =>
        {
            items.clone()
        }
        // Not a plain tag block: it goes in front of the text as it is.
        _ => return apply_tag(text, (0, 0), open, ""),
    };
    let mut line = asstags::parse(text);
    for item in added {
        line.set(item.tag);
    }
    let out = line.render();
    let (before, after) = (first_block_chars(text), first_block_chars(&out));
    let cursor = range.0.min(text.chars().count());
    let cursor = if cursor >= before { cursor - before + after } else { after };
    (out, cursor)
}

/// Monospaced time field with its "= video position" button.
fn time_edit(
    ui: &mut egui::Ui,
    buffer: &mut String,
    width: f32,
    glyph: &str,
    tip: &str,
    shortcut: &str,
    enabled: bool,
) -> (egui::Response, bool) {
    let response = ui.add(
        egui::TextEdit::singleline(buffer)
            .font(egui::TextStyle::Monospace)
            .desired_width(width),
    );
    let snap = widgets::icon_button(ui, glyph, tip, Some(shortcut), enabled).clicked();
    (response, snap)
}

/// What a colouring of a selected part produced (see `SnapCueApp::range_colour`).
#[derive(Debug, Clone)]
pub(super) struct RangeColour {
    pub slot: crate::linecolor::ColorSlot,
    /// The text before the first colouring and the part that was selected in it.
    pub base: String,
    pub base_select: (usize, usize),
    /// The text after it and where the coloured part is now.
    pub result: String,
    pub select: (usize, usize),
}

impl SnapCueApp {
    /// Own colors of the line (text, border, shadow, karaoke) with ASS tags at the
    /// start of the text. If several lines are selected, the change is applied to all of them.
    pub(super) fn line_colors(&mut self, ui: &mut egui::Ui, style_name: &str) {
        use crate::linecolor::{self, ColorSlot};
        let tokens = theme::current(ui.ctx());
        let style = self
            .core
            .style_lines()
            .iter()
            .find(|l| {
                l.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(style_name)
            })
            .map(|l| super::win_styles::StyleDraft::from_line(l));
        let selected = self.core.selection.selected.len();
        // (checkbox, new color or None = reset, all colors)
        let mut change: Option<(ColorSlot, Option<[u8; 3]>)> = None;
        let mut clear_all = false;
        let mut recent_colors = self.settings.settings().recent_colors.clone();
        for slot in ColorSlot::ALL {
            let own = linecolor::read(&self.text_buf, slot);
            let from_style = style.as_ref().map(|s| {
                let c = match slot {
                    ColorSlot::Primary => s.primary,
                    ColorSlot::Secondary => s.secondary,
                    ColorSlot::Outline => s.outline_color,
                    ColorSlot::Shadow => s.back,
                };
                [c.r(), c.g(), c.b()]
            });
            let mut rgb = own.or(from_style).unwrap_or([255, 255, 255]);
            ui.horizontal_wrapped(|ui| {
                ui.add_sized(
                    [56.0, 22.0],
                    egui::Label::new(
                        egui::RichText::new(slot.label())
                            .size(13.0)
                            .color(tokens.text),
                    ),
                );
                let mut eyedropper = false;
                let response = color_button(
                    ui,
                    egui::Id::new(("inspector-color", slot.label())),
                    &mut rgb,
                    &mut recent_colors,
                    &mut eyedropper,
                )
                .on_hover_text(tf!(
                    "Color de {slot} de esta línea",
                    slot = slot.label().to_lowercase()
                ));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        tf!("Color de {slot}", slot = slot.label().to_lowercase()),
                    )
                });
                if response.changed() {
                    change = Some((slot, Some(rgb)));
                }
                if eyedropper {
                    self.arm_color_pick(ColorPickTarget::EditAreaSlot(slot));
                }
                ui.label(
                    egui::RichText::new(if own.is_some() {
                        t!("propio")
                    } else {
                        t!("del estilo")
                    })
                    .size(12.0)
                    .color(if own.is_some() {
                        tokens.accent
                    } else {
                        tokens.text_weak
                    }),
                );
                if own.is_some()
                    && widgets::icon_button(
                        ui,
                        icon::ARROW_COUNTER_CLOCKWISE,
                        t!("Volver al color del estilo"),
                        None,
                        true,
                    )
                    .clicked()
                {
                    change = Some((slot, None));
                }
            });
        }
        if recent_colors != self.settings.settings().recent_colors {
            self.settings.settings_mut().recent_colors = recent_colors;
        }
        ui.horizontal_wrapped(|ui| {
            let any = ColorSlot::ALL
                .into_iter()
                .any(|slot| linecolor::read(&self.text_buf, slot).is_some());
            if ui
                .add_enabled(any, egui::Button::new(t!("Quitar los colores propios")))
                .clicked()
            {
                clear_all = true;
            }
            if selected > 1 {
                ui.label(
                    egui::RichText::new(tf!(
                        "Se aplica a las {selected} líneas seleccionadas",
                        selected = selected
                    ))
                    .size(12.0)
                    .color(tokens.text_weak),
                );
            }
        });
        self.apply_line_colors(change, clear_all);
    }

    /// Applies (or removes) an own color on all selected lines in a single undo step.
    /// Remembers the selection the editor holds (called each frame by the text editors).
    pub(super) fn remember_text_selection(&mut self, line_id: u64, range: Option<(usize, usize)>) {
        self.edit_selection = range.map(|(a, b)| (line_id, a.min(b), a.max(b)));
    }

    pub(super) fn apply_line_colors(
        &mut self,
        change: Option<(crate::linecolor::ColorSlot, Option<[u8; 3]>)>,
        clear_all: bool,
    ) {
        use crate::linecolor;
        if change.is_none() && !clear_all {
            return;
        }
        let mut ids: Vec<u64> = self.core.selection.selected.iter().copied().collect();
        if let Some(active) = self.core.selection.active {
            if !ids.contains(&active) {
                ids.push(active);
            }
        }
        let mut edits: Vec<(u64, String)> = Vec::new();
        let single = ids.len() <= 1;
        for id in ids {
            let Some(document_text) = self
                .core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .map(|l| l.text.clone())
            else {
                continue;
            };
            let is_active = Some(id) == self.core.selection.active;
            // What is being typed in the editor (not applied yet) is what gets coloured, so it is not lost.
            let text = if is_active { self.text_buf.clone() } else { document_text.clone() };
            if clear_all || !matches!(change, Some((_, Some(_)))) {
                self.range_colour = None;
            }
            let mut new_text = if clear_all {
                linecolor::clear_all(&text)
            } else {
                match change {
                    Some((slot, Some(rgb))) => {
                        let selected = self.edit_selection.filter(|(line, a, b)| *line == id && a != b && is_active && single);
                        match selected.and_then(|(_, a, b)| self.colour_selection(&text, slot, rgb, a, b)) {
                            Some(done) => done,
                            None => linecolor::set(&text, slot, rgb),
                        }
                    }
                    Some((slot, None)) => linecolor::clear(&text, slot),
                    None => text.clone(),
                }
            };
            if is_active && new_text == text && text != document_text {
                new_text = text.clone();
            }
            if new_text != document_text || (is_active && self.text_buf != new_text) {
                if is_active {
                    self.text_buf = new_text.clone();
                }
                if new_text != document_text {
                    edits.push((id, new_text));
                }
            }
        }
        // A single undo step for all the lines.
        self.core.update_texts(&edits);
    }

    /// Colours only the selected part `[a, b)` of `text`. Choosing another colour for the very same part starts again from
    /// the text as it was before the first one, so dragging a colour does not pile up tags.
    fn colour_selection(&mut self, text: &str, slot: crate::linecolor::ColorSlot, rgb: [u8; 3], a: usize, b: usize) -> Option<String> {
        use crate::linecolor;
        let again = self
            .range_colour
            .as_ref()
            .filter(|last| last.slot == slot && last.result == text && last.select == (a, b));
        let (base, from, to) = match again {
            Some(last) => (last.base.clone(), last.base_select.0, last.base_select.1),
            None => (text.to_owned(), a, b),
        };
        let edit = linecolor::set_range(&base, slot, rgb, from, to)?;
        self.range_colour = Some(RangeColour {
            slot,
            base,
            base_select: (from, to),
            result: edit.text.clone(),
            select: edit.select,
        });
        self.pending_selection = Some(edit.select);
        if let Some((line, _, _)) = self.edit_selection {
            self.edit_selection = Some((line, edit.select.0, edit.select.1));
        }
        Some(edit.text)
    }

    /// Quick bar of ASS tags below the text. Returns `true` if the text changed.
    fn tag_bar(&mut self, ui: &mut egui::Ui, text_id: egui::Id, line_id: u64) -> bool {
        let ctx = ui.ctx().clone();
        let range = egui::TextEdit::load_state(&ctx, text_id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| (range.primary.index, range.secondary.index))
            .unwrap_or_else(|| {
                let end = self.text_buf.chars().count();
                (end, end)
            });
        let mut chosen: Option<(String, String)> = None;
        ui.horizontal_wrapped(|ui| {
            for (glyph, name, open, close) in tags() {
                let hint = if close.is_empty() {
                    tf!("{name}: inserta {open}", name = name, open = open)
                } else {
                    tf!(
                        "{name}: envuelve la selección con {open}…{close}",
                        name = name,
                        open = open,
                        close = close
                    )
                };
                if widgets::icon_button(ui, glyph, &hint, None, true).clicked() {
                    chosen = Some((open.to_owned(), close.to_owned()));
                }
            }
            ui.menu_button(
                egui::RichText::new(icon::TEXT_ALIGN_CENTER).size(17.0),
                |ui| {
                    ui.label(t!("Alineación (teclado numérico)"));
                    for row in [[7, 8, 9], [4, 5, 6], [1, 2, 3]] {
                        ui.horizontal_wrapped(|ui| {
                            for n in row {
                                if ui.button(n.to_string()).clicked() {
                                    chosen = Some((format!("{{\\an{n}}}"), String::new()));
                                    ui.close();
                                }
                            }
                        });
                    }
                },
            )
            .response
            .on_hover_text(t!("Alineación: inserta {\\anN}"));
        });
        let Some((open, close)) = chosen else {
            return false;
        };
        if self.meta_targets().len() > 1 {
            // Several lines: an alignment replaces each line's own, any other format covers each whole line.
            let alignment = open.strip_prefix("{\\an").and_then(|rest| rest.strip_suffix('}')).and_then(|n| n.parse::<f32>().ok());
            self.edit_selected_texts(|text| match alignment {
                Some(n) => crate::linetag::set(text, crate::linetag::Tag::An, n),
                None if close.is_empty() => super::multi_edit::prepend(text, &open),
                None => super::multi_edit::wrap(text, &open, &close),
            });
            return true;
        }
        let (text, cursor) = apply_format_tag(&self.text_buf, range, &open, &close);
        self.text_buf = text.clone();
        self.core.update_text(line_id, text);
        let mut state = egui::TextEdit::load_state(&ctx, text_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(cursor),
            )));
        state.store(&ctx, text_id);
        true
    }

    pub(super) fn inspector_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let active_id = self.core.selection.active;
        let (line, index, next_start, line_total) = match self.core.document() {
            Some(document) => {
                let index = active_id.and_then(|id| document.lines.iter().position(|l| l.id == id));
                (
                    index.map(|i| document.lines[i].clone()),
                    index,
                    index
                        .and_then(|i| document.lines.get(i + 1))
                        .map(|l| l.start),
                    document.lines.len(),
                )
            }
            None => (None, None, None, 0),
        };
        let styles = self.core.styles();
        self.prepare_text_box(ui.ctx(), super::edit_area::inspector_text_id());
        let Some(line) = line else {
            if self.core.has_project() {
                widgets::empty_state(
                    ui,
                    icon::CURSOR_CLICK,
                    t!("Ninguna línea activa"),
                    t!("Selecciona una línea de la tabla para editarla."),
                );
            } else {
                widgets::empty_state(
                    ui,
                    icon::FILE_PLUS,
                    t!("Sin proyecto"),
                    t!("Crea un subtítulo nuevo o abre un archivo .ass/.srt."),
                );
            }
            return;
        };

        // With little visible height (low window or high scale) the inspector gets compact:
        // without the row of chips (the line number is already highlighted in the table) and with the
        // text in two rows, so the times stay in view.
        let compact = ui.clip_rect().height() < 340.0;
        if !compact {
            ui.horizontal_wrapped(|ui| {
                widgets::badge(
                    ui,
                    &tf!(
                        "Línea {index} de {total}",
                        index = index.map(|i| i + 1).unwrap_or(0),
                        total = line_total
                    ),
                    tokens.accent,
                );
                let style = if line.style.is_empty() {
                    "Default"
                } else {
                    &line.style
                };
                widgets::badge(ui, style, tokens.info);
                if line.comment {
                    widgets::badge(ui, t!("Comentario"), tokens.warning);
                }
                let selected = self.core.selection.selected.len();
                if selected > 1 {
                    widgets::badge(
                        ui,
                        &tf!("{selected} seleccionadas", selected = selected),
                        tokens.text_weak,
                    );
                }
            });
            ui.add_space(theme::space::MD);
        }

        // Text.
        self.multi_edit_card(ui);
        widgets::field_label(ui, t!("Texto"));
        if let Some(to_end) = self.pending_text_cursor.take() {
            let index = if to_end { self.text_buf.chars().count() } else { 0 };
            let id = super::edit_area::inspector_text_id();
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(index))));
            state.store(ui.ctx(), id);
            ui.ctx().memory_mut(|memory| memory.request_focus(id));
        }
        let output = egui::TextEdit::multiline(&mut self.text_buf)
            .id(super::edit_area::inspector_text_id())
            .desired_rows(if compact { 2 } else { 3 })
            .desired_width(f32::INFINITY)
            .hint_text(t!("Texto del subtítulo (\\N = salto de línea)"))
            .show(ui);
        self.text_edges = output.cursor_range.filter(|_| output.response.has_focus()).map(|range| {
            let row = output.galley.layout_from_cursor(range.primary).row;
            (super::edit_area::inspector_text_id(), row == 0, row + 1 >= output.galley.rows.len())
        });
        let text_response = output.response;
        self.save_typed_text(line.id, &text_response, &line.text);
        let commit_shortcut = text_response.has_focus()
            && ui.input(|i| {
                (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::Enter)
            });
        if text_response.lost_focus() || commit_shortcut {
            // Typing is already in the document; only what is still different is applied.
            let saved = self.core.document().and_then(|d| d.lines.iter().find(|l| l.id == line.id)).map(|l| l.text.clone());
            if saved.is_some_and(|text| text != self.text_buf) {
                self.core.update_text(line.id, self.text_buf.clone());
            }
            self.core.end_text_typing();
            if commit_shortcut {
                ui.ctx().memory_mut(|memory| memory.surrender_focus(super::edit_area::inspector_text_id()));
            }
        }
        let chars = subtext::counted_chars(&self.text_buf);
        let lines = subtext::visible_lines(&self.text_buf);
        let cps = subtext::cps(&self.text_buf, line.start, line.end);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(tf!(
                    "{chars} car. · {lines} línea(s)",
                    chars = chars,
                    lines = lines
                ))
                .size(12.0)
                .color(tokens.text_weak),
            );
            if let Some(value) = cps {
                let color = if value > subtext::CPS_BAD {
                    tokens.error
                } else if value > subtext::CPS_WARN {
                    tokens.warning
                } else {
                    tokens.success
                };
                widgets::badge(ui, &format!("{value:.1} CPS"), color);
            }
        });
        // Quality warnings: one compact line per warning, fitted to the panel width.
        let checks = self.review.checks(&self.settings.settings().checks);
        let issues = subtext::check_with(
            &self.text_buf,
            line.start,
            line.end,
            next_start,
            line.comment,
            &checks,
        );
        for issue in &issues {
            let color = match issue.severity() {
                Severity::Bad => tokens.error,
                _ => tokens.warning,
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!(
                        "{}  {}",
                        icon::WARNING,
                        issue.label_with(&checks)
                    ))
                    .size(12.5)
                    .color(color),
                )
                .wrap(),
            );
        }
        ui.add_space(theme::space::MD);

        // Times.
        // The duration goes in the section header: it saves a row in the inspector.
        ui.horizontal_wrapped(|ui| {
            widgets::section_header(ui, t!("Tiempos"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                let duration = (line.end.0 - line.start.0) as f64 / 1_000_000.0;
                ui.label(
                    egui::RichText::new(format!("{duration:.2} s"))
                        .monospace()
                        .color(tokens.text_weak),
                )
                .on_hover_text(t!("Duración de la línea"));
            });
        });
        let mut apply_times = false;
        widgets::card(ui, |ui| {
            let has_video = self.core.video.is_some();
            let start_shortcut = self.shortcuts.label(Command::TimeSnapStartVideo);
            let end_shortcut = self.shortcuts.label(Command::TimeSnapEndVideo);
            // With enough width, start and end share a row (the inspector loses less height).
            let wide = ui.available_width() >= 420.0;
            let width = if wide { 88.0 } else { 132.0 };
            let (start, snap_start, end, snap_end);
            if wide {
                (start, snap_start, end, snap_end) = ui
                    .horizontal(|ui| {
                        widgets::field_label(ui, t!("Inicio"));
                        let (start, snap_start) = time_edit(
                            ui,
                            &mut self.start_buf,
                            width,
                            icon::ARROW_LINE_RIGHT,
                            t!("Inicio = posición del vídeo"),
                            &start_shortcut,
                            has_video,
                        );
                        ui.add_space(theme::space::MD);
                        widgets::field_label(ui, t!("Fin"));
                        let (end, snap_end) = time_edit(
                            ui,
                            &mut self.end_buf,
                            width,
                            icon::ARROW_LINE_LEFT,
                            t!("Fin = posición del vídeo"),
                            &end_shortcut,
                            has_video,
                        );
                        (start, snap_start, end, snap_end)
                    })
                    .inner;
            } else {
                let (s, ss) = widgets::form_row(ui, t!("Inicio"), |ui| {
                    time_edit(
                        ui,
                        &mut self.start_buf,
                        width,
                        icon::ARROW_LINE_RIGHT,
                        t!("Inicio = posición del vídeo"),
                        &start_shortcut,
                        has_video,
                    )
                });
                let (e, es) = widgets::form_row(ui, t!("Fin"), |ui| {
                    time_edit(
                        ui,
                        &mut self.end_buf,
                        width,
                        icon::ARROW_LINE_LEFT,
                        t!("Fin = posición del vídeo"),
                        &end_shortcut,
                        has_video,
                    )
                });
                (start, snap_start, end, snap_end) = (s, ss, e, es);
            }
            if (start.lost_focus() || end.lost_focus())
                && (self.start_buf != line.start.ass() || self.end_buf != line.end.ass())
            {
                apply_times = true;
            }
            if snap_start {
                self.core.snap_start_to_video();
            }
            if snap_end {
                self.core.snap_end_to_video();
            }
        });
        if apply_times {
            match (parse_time(&self.start_buf), parse_time(&self.end_buf)) {
                (Some(start), Some(end)) => {
                    self.core.update_times(line.id, start, end);
                }
                _ => {
                    self.core.status = t!("Tiempos: formato h:mm:ss.cc").to_owned();
                    self.start_buf = line.start.ass();
                    self.end_buf = line.end.ass();
                }
            }
        }

        // Style and metadata.
        // ASS tags after the times: with little height the least essential part gets cut.
        ui.add_space(theme::space::SM);
        // With little height the tag bar goes inside the collapsible section (it is not left
        // half cut under the scroll).
        let text_id = text_response.id;
        let mut tagged = false;
        if !compact {
            tagged = self.tag_bar(ui, text_id, line.id);
            widgets::collapsible(
                ui,
                "insp-colors",
                icon::PALETTE,
                t!("Colores de la línea"),
                true,
                |ui| {
                    self.line_colors(ui, &line.style);
                },
            );
        }
        ui.add_space(theme::space::SM);
        widgets::collapsible(
            ui,
            "insp-meta",
            icon::SLIDERS_HORIZONTAL,
            t!("Estilo y metadatos"),
            false,
            |ui| {
                if compact {
                    tagged = self.tag_bar(ui, text_id, line.id);
                    self.line_colors(ui, &line.style);
                }
                widgets::card(ui, |ui| {
                    widgets::form_row(ui, t!("Estilo"), |ui| {
                        let current_style = self.style_buf.clone();
                        let mixed = self.styles_differ();
                        egui::ComboBox::from_id_salt("combo_estilo")
                            .width(180.0)
                            .selected_text(self.style_box_label())
                            .show_ui(ui, |ui| {
                                for style in &styles {
                                    if ui
                                        .selectable_label(!mixed && current_style == *style, style)
                                        .clicked()
                                    {
                                        self.style_buf = style.clone();
                                        self.style_dirty = false;
                                        self.apply_shared_meta(Some(style.clone()), None, None, None);
                                    }
                                }
                            });
                    });
                    widgets::form_row(ui, t!("Capa"), |ui| {
                        if self.layers_differ() && !self.layer_dirty {
                            ui.label(t!("(varios)"));
                        }
                        let response = ui.add(egui::DragValue::new(&mut self.layer_buf));
                        if response.changed() {
                            self.layer_dirty = true;
                        }
                        if (response.drag_stopped() || response.lost_focus()) && self.layer_dirty {
                            self.layer_dirty = false;
                            self.apply_shared_meta(None, None, None, Some(self.layer_buf));
                        }
                    });
                    widgets::form_row(ui, t!("Actor"), |ui| {
                        let actor = ui.add(
                            egui::TextEdit::singleline(&mut self.actor_buf)
                                .desired_width(ui.available_width()),
                        );
                        if actor.lost_focus() {
                            if let Some(value) =
                                self.shared_text_edit(&self.actor_buf, |line| line.actor.as_str())
                            {
                                self.apply_shared_meta(None, Some(value), None, None);
                            }
                        }
                    });
                    widgets::form_row(ui, t!("Efecto"), |ui| {
                        let effect = ui.add(
                            egui::TextEdit::singleline(&mut self.effect_buf)
                                .desired_width(ui.available_width()),
                        );
                        if effect.lost_focus() {
                            if let Some(value) =
                                self.shared_text_edit(&self.effect_buf, |line| line.effect.as_str())
                            {
                                self.apply_shared_meta(None, None, Some(value), None);
                            }
                        }
                    });
                    ui.add_space(theme::space::SM);
                    if ui
                        .checkbox(
                            &mut self.comment_buf,
                            t!("Línea de comentario (no se muestra)"),
                        )
                        .changed()
                    {
                        self.core.update_meta(
                            line.id,
                            None,
                            None,
                            None,
                            None,
                            Some(self.comment_buf),
                        );
                    }
                });
            },
        );
        if tagged {
            text_response.request_focus();
        }

        // Preview of the visible text (without ASS tags).
        let preview = subtext::visible_text(&self.text_buf);
        // Only useful when there are ASS tags (otherwise it is identical to the text above).
        if !preview.trim().is_empty() && preview.trim() != self.text_buf.trim() {
            widgets::collapsible(
                ui,
                "insp-preview",
                icon::EYE,
                t!("Vista previa del texto"),
                false,
                |ui| {
                    widgets::card(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new(preview).size(16.0));
                        });
                    });
                },
            );
        }
    }
}

#[cfg(test)]
mod tag_tests {
    use super::{apply_format_tag, apply_tag};

    #[test]
    fn a_format_tag_without_a_selection_goes_to_the_opening_block() {
        // Cursor at the end, nothing selected: the font is for the whole line.
        let (text, cursor) = apply_format_tag("Hola mundo", (10, 10), "{\\fnArial Black}", "");
        assert_eq!(text, "{\\fnArial Black}Hola mundo");
        assert_eq!(cursor, 10 + 16, "the cursor stays after «mundo»");
        // Joins the block already there and keeps its tags.
        let (text, _) = apply_format_tag("{\\an8\\pos(10,20)}Hola", (2, 2), "{\\fnArial}", "");
        assert_eq!(text, "{\\an8\\pos(10,20)\\fnArial}Hola");
        // Replaces a tag of the same kind instead of piling up (and \b1 is not taken for \bord).
        let (text, cursor) = apply_format_tag("{\\fnVieja\\bord2}Hola {\\i1}mundo", (21, 21), "{\\fnNueva}", "");
        assert_eq!(text, "{\\bord2\\fnNueva}Hola {\\i1}mundo");
        assert_eq!(cursor, 21, "same character: the block kept its length");
        let (text, _) = apply_format_tag("{\\bord2}Hola", (0, 0), "{\\b1}", "{\\b0}");
        assert_eq!(text, "{\\bord2\\b1}Hola", "without a selection the closing tag is not needed");
        let (text, _) = apply_format_tag("{\\an2}Hola", (6, 6), "{\\an8}", "");
        assert_eq!(text, "{\\an8}Hola");
        let (text, _) = apply_format_tag("", (0, 0), "{\\fad(200,200)}", "");
        assert_eq!(text, "{\\fad(200,200)}");
    }

    #[test]
    fn a_format_tag_with_a_selection_still_wraps_it() {
        assert_eq!(
            apply_format_tag("Hola mundo", (5, 10), "{\\b1}", "{\\b0}"),
            apply_tag("Hola mundo", (5, 10), "{\\b1}", "{\\b0}")
        );
        let (text, _) = apply_format_tag("Hola mundo", (10, 5), "{\\fnArial}", "");
        assert_eq!(text, "Hola {\\fnArial}mundo");
    }

    #[test]
    fn inserts_at_the_cursor_and_wraps_a_selection() {
        let (text, cursor) = apply_tag("Hola mundo", (4, 4), "{\\i1}", "{\\i0}");
        assert_eq!(text, "Hola{\\i1} mundo");
        assert_eq!(cursor, 4 + 5);
        let (text, cursor) = apply_tag("Hola mundo", (5, 10), "{\\b1}", "{\\b0}");
        assert_eq!(text, "Hola {\\b1}mundo{\\b0}");
        assert_eq!(cursor, 10 + 5 + 5);
    }

    #[test]
    fn works_with_multibyte_text_and_out_of_range_cursors() {
        let (text, _) = apply_tag("ñandú 中文", (2, 2), "{\\an8}", "");
        assert_eq!(text, "ña{\\an8}ndú 中文");
        let (text, _) = apply_tag("ab", (99, 99), "{\\blur1}", "");
        assert_eq!(text, "ab{\\blur1}");
        let (text, _) = apply_tag("ab", (2, 0), "[", "]");
        assert_eq!(text, "[ab]");
    }
}
