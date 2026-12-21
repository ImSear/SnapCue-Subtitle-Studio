//! Subtitle editing area: next to the video, with the "Comment", style and
//! "Edit" buttons, actor, effect, layer, times (start, end, duration), margins, format
//! (bold, italic, underline, strikethrough, font), colors, apply and Time/Frame mode, and the
//! large text below. When visible, the side panel's inspector only keeps the
//! warnings, the colors and the preview.

use super::color_editor::color_button;
use super::color_pick::ColorPickTarget;
use super::*;
use crate::linecolor::{self, ColorSlot};
use crate::linetag::{self, Tag};
use crate::subtext::{self, Severity};
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;
use std::cell::Cell;

fn mixed_meta_label() -> &'static str {
    t!("(varios)")
}

/// Enter (or a paste with several lines) in a subtitle box makes the ASS line break `\N`, never a real line feed: a
/// real one ends the `Dialogue:` line in the file, so the rest of the text left the picture. The cursor stays where it
/// was, after the break. Returns `true` if something changed.
pub(super) fn ass_line_breaks(ctx: &egui::Context, id: egui::Id, text: &mut String) -> bool {
    if !text.contains(['\n', '\r']) {
        return false;
    }
    let cursor = egui::TextEdit::load_state(ctx, id).and_then(|state| state.cursor.char_range()).map(|range| range.primary.index);
    let mut out = String::with_capacity(text.len() + 8);
    let mut new_cursor = cursor;
    let mut chars = text.chars().peekable();
    let mut index = 0usize; // position in the old text, in chars
    let mut written = 0usize; // chars written to the new text
    while let Some(c) = chars.next() {
        index += 1;
        let replaced = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    // CRLF: one break, taken on the '\n'.
                    if cursor == Some(index) {
                        new_cursor = Some(written);
                    }
                    continue;
                }
                true
            }
            '\n' => true,
            _ => false,
        };
        if replaced {
            out.push_str("\\N");
            written += 2;
        } else {
            out.push(c);
            written += 1;
        }
        if cursor == Some(index) {
            new_cursor = Some(written);
        }
    }
    *text = out;
    if let Some(index) = new_cursor {
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(index))));
        state.store(ctx, id);
    }
    true
}

pub(super) fn text_id() -> egui::Id {
    egui::Id::new("edit-area-text")
}

/// Inspector subtitle box. Distinct from the edit-area box so focus can choose the undo stack.
pub(super) fn inspector_text_id() -> egui::Id {
    egui::Id::new("inspector-line-text")
}

pub(super) fn video_text_id() -> egui::Id {
    egui::Id::new("video-edit-text")
}

/// egui stores (cursor, text) pairs. Selecting text or moving the caret can therefore consume
/// an entire Ctrl+Z. Walk past those snapshots and restore the first actual text change.
pub(super) fn text_step(ctx: &egui::Context, id: egui::Id, text: &str, redo: bool) -> Option<String> {
    let mut state = egui::TextEdit::load_state(ctx, id)?;
    let mut history = state.undoer();
    let mut current = (state.cursor.char_range()?, text.to_owned());
    loop {
        current = if redo { history.redo(&current) } else { history.undo(&current) }?.clone();
        if current.1 != text {
            state.cursor.set_char_range(Some(current.0));
            state.set_undoer(history);
            state.store(ctx, id);
            return Some(current.1);
        }
    }
}

/// Characters of the consecutive `{…}` blocks at the start of the text.
pub(super) fn leading_tag_chars(text: &str) -> usize {
    let mut count = 0;
    let mut rest = text;
    while rest.starts_with('{') {
        let Some(end) = rest.find('}') else { break };
        count += rest[..=end].chars().count();
        rest = &rest[end + 1..];
    }
    count
}

impl SnapCueApp {
    /// Time of the line as shown in the fields (time or frame number).
    fn fmt_time(&self, time: Time) -> String {
        if self.time_frames {
            if let Some(video) = self.core.video.as_ref() {
                return video.frame_number_at(time).to_string();
            }
        }
        time.ass()
    }

    fn fmt_duration(&self, start: Time, end: Time) -> String {
        if self.time_frames {
            if let Some(video) = self.core.video.as_ref() {
                let a = video.frame_number_at(start) as i64;
                let b = video.frame_number_at(end) as i64;
                return (b - a).to_string();
            }
        }
        Time((end.0 - start.0).max(0)).ass()
    }

    fn parse_field(&self, text: &str) -> Option<Time> {
        if self.time_frames {
            if let Some(video) = self.core.video.as_ref() {
                return text
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| video.frame_time(n));
            }
        }
        parse_time(text)
    }

    /// Loads the edit fields from the active line. If the user switches line with
    /// unapplied changes (e.g. they typed and clicked another row), they are applied to the previous line first.
    pub(super) fn sync_edit_buffers(&mut self) {
        let active = self.core.selection.active;
        let revision = super::doc_stamp(self.core.doc_key());
        let stamp = self.selection_stamp();
        if self.buf_id == active
            && self.buf_revision == revision
            && self.buf_frames == self.time_frames
            && self.buf_selection == stamp
        {
            return;
        }
        if let Some(old) = self.buf_id {
            if self.buf_revision == revision && self.buf_frames == self.time_frames {
                self.commit_edit_fields(old);
            }
        }
        let line = active.and_then(|id| {
            self.core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == id))
                .cloned()
        });
        if let Some(line) = &line {
            self.text_buf = line.text.clone();
            self.start_buf = self.fmt_time(line.start);
            self.end_buf = self.fmt_time(line.end);
            self.dur_buf = self.fmt_duration(line.start, line.end);
            self.style_buf = line.style.clone();
            self.actor_buf = line.actor.clone();
            self.effect_buf = line.effect.clone();
            self.layer_buf = line.layer;
            self.comment_buf = line.comment;
            self.margin_bufs = [
                line.margin_l.clone(),
                line.margin_r.clone(),
                line.margin_v.clone(),
            ];
        }
        if self.meta_targets().len() > 1 {
            if self.shared_text_edit(&self.actor_buf, |line| line.actor.as_str()).is_some() {
                self.actor_buf = mixed_meta_label().to_owned();
            }
            if self.shared_text_edit(&self.effect_buf, |line| line.effect.as_str()).is_some() {
                self.effect_buf = mixed_meta_label().to_owned();
            }
        }
        self.style_dirty = false;
        self.layer_dirty = false;
        self.buf_id = active;
        self.buf_revision = super::doc_stamp(self.core.doc_key());
        self.buf_frames = self.time_frames;
        self.buf_selection = stamp;
    }

    /// Lines that share one style, actor, effect or layer edit: the selection, or the active line.
    pub(super) fn meta_targets(&self) -> Vec<u64> {
        let Some(document) = self.core.document() else {
            return Vec::new();
        };
        let selected = &self.core.selection.selected;
        if selected.len() > 1 {
            return document
                .lines
                .iter()
                .filter(|line| selected.contains(&line.id))
                .map(|line| line.id)
                .collect();
        }
        self.core
            .selection
            .active
            .or_else(|| selected.iter().next().copied())
            .into_iter()
            .collect()
    }

    pub(super) fn selection_stamp(&self) -> u64 {
        self.core.selection.selected.iter().fold(
            self.core.selection.selected.len() as u64,
            |hash, id| hash.wrapping_mul(16777619).wrapping_add(*id),
        )
    }

    pub(super) fn styles_differ(&self) -> bool {
        self.field_differs(|line| line.style.as_str())
    }

    pub(super) fn layers_differ(&self) -> bool {
        let Some(document) = self.core.document() else {
            return false;
        };
        let mut layers = self.meta_targets().into_iter().filter_map(|id| {
            document
                .lines
                .iter()
                .find(|line| line.id == id)
                .map(|line| line.layer)
        });
        let Some(first) = layers.next() else {
            return false;
        };
        layers.any(|layer| layer != first)
    }

    fn field_differs(&self, field: impl Fn(&snapcue_contracts::SubtitleLine) -> &str) -> bool {
        let Some(document) = self.core.document() else {
            return false;
        };
        let mut values = self.meta_targets().into_iter().filter_map(|id| {
            document
                .lines
                .iter()
                .find(|line| line.id == id)
                .map(|line| field(line).to_owned())
        });
        let Some(first) = values.next() else {
            return false;
        };
        values.any(|value| value != first)
    }

    /// Text to write when the field is not the mixed placeholder and some selected line differs.
    pub(super) fn shared_text_edit(
        &self,
        buffer: &str,
        field: impl Fn(&snapcue_contracts::SubtitleLine) -> &str,
    ) -> Option<String> {
        if buffer == mixed_meta_label() {
            return None;
        }
        let Some(document) = self.core.document() else {
            return None;
        };
        let differs = self.meta_targets().into_iter().any(|id| {
            document
                .lines
                .iter()
                .find(|line| line.id == id)
                .is_some_and(|line| field(line) != buffer)
        });
        differs.then(|| buffer.to_owned())
    }

    pub(super) fn style_box_label(&self) -> String {
        if self.styles_differ() && !self.style_dirty {
            mixed_meta_label().to_owned()
        } else if self.style_buf.is_empty() {
            "Default".to_owned()
        } else {
            self.style_buf.clone()
        }
    }

    pub(super) fn apply_shared_meta(
        &mut self,
        style: Option<String>,
        actor: Option<String>,
        effect: Option<String>,
        layer: Option<i32>,
    ) {
        let ids = self.meta_targets();
        if ids.is_empty() || (style.is_none() && actor.is_none() && effect.is_none() && layer.is_none()) {
            return;
        }
        self.core.update_meta_many(&ids, style, actor, effect, layer, None);
        self.buf_revision = super::doc_stamp(self.core.doc_key());
        self.buf_selection = self.selection_stamp();
    }

    /// One widget id is reused for all lines and tabs. Its local undo history must not be.
    pub(super) fn prepare_text_box(&mut self, ctx: &egui::Context, id: egui::Id) {
        if self.buf_id != self.core.selection.active || self.buf_revision != super::doc_stamp(self.core.doc_key()) {
            if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                state.clear_undoer();
                state.store(ctx, id);
            }
            self.typing_box = None;
            self.core.end_text_typing();
        }
        self.sync_edit_buffers();
    }

    /// A focused editor first walks its own typing history. Once exhausted, the document
    /// still owns edits such as formatting, drags and the previous committed line.
    pub(super) fn focused_text_step(&mut self, ctx: &egui::Context, redo: bool) -> bool {
        let Some(id) = self.typing_box else { return false };
        let Some(line) = self.buf_id else { return false };
        if !ctx.memory(|m| m.has_focus(id)) || Some(line) != self.core.selection.active
            || self.buf_revision != super::doc_stamp(self.core.doc_key())
        {
            return false;
        }
        let Some(text) = text_step(ctx, id, &self.text_buf, redo) else { return false };
        self.text_buf = text;
        ass_line_breaks(ctx, id, &mut self.text_buf);
        self.core.update_text_typing(line, self.text_buf.clone());
        self.buf_revision = super::doc_stamp(self.core.doc_key());
        true
    }

    /// What was typed in a text box is saved in the document at once (one undo step per stretch of typing), so
    /// nothing typed can be lost when something else changes the line (dragging it on the video, a tool, a preview).
    /// `typed` is the frame's text box content; `shown` the text the document had when the frame started.
    pub(super) fn save_typed_text(&mut self, line_id: u64, response: &egui::Response, shown: &str) {
        if response.changed() {
            ass_line_breaks(&response.ctx, response.id, &mut self.text_buf);
        }
        if response.changed() && self.text_buf != shown {
            self.core.update_text_typing(line_id, self.text_buf.clone());
            self.typing_box = Some(response.id);
            // The box already holds this text: it must not be reloaded from the document.
            self.buf_revision = super::doc_stamp(self.core.doc_key());
            response.ctx.request_repaint();
        }
        if self.typing_box == Some(response.id) && (response.lost_focus() || !response.has_focus()) {
            self.typing_box = None;
            self.core.end_text_typing();
            if let Some(mut state) = egui::TextEdit::load_state(&response.ctx, response.id) {
                state.clear_undoer();
                state.store(&response.ctx, response.id);
            }
        }
    }

    /// Applies to line `id` only what differs from its current value in the fields.
    pub(super) fn commit_edit_fields(&mut self, id: u64) {
        let Some(line) = self
            .core
            .document()
            .and_then(|d| d.lines.iter().find(|l| l.id == id))
            .cloned()
        else {
            return;
        };
        if self.text_buf != line.text {
            self.core.update_text(id, self.text_buf.clone());
        }
        if self.start_buf != self.fmt_time(line.start) || self.end_buf != self.fmt_time(line.end) {
            match (
                self.parse_field(&self.start_buf),
                self.parse_field(&self.end_buf),
            ) {
                (Some(start), Some(end)) if end.0 >= start.0 => {
                    self.core.update_times(id, start, end);
                }
                _ => {
                    self.core.say(
                        StatusKind::Warning,
                        if self.time_frames {
                            t!("Tiempos: número de fotograma inválido (el fin no puede ser anterior al inicio)")
                        } else {
                            t!("Tiempos: formato h:mm:ss.cc inválido (el fin no puede ser anterior al inicio)")
                        },
                    );
                }
            }
        }
        let style = if self.style_dirty || self.style_buf != line.style {
            self.shared_text_edit(&self.style_buf, |line| line.style.as_str())
        } else {
            None
        };
        self.style_dirty = false;
        let actor = self.shared_text_edit(&self.actor_buf, |line| line.actor.as_str());
        let effect = self.shared_text_edit(&self.effect_buf, |line| line.effect.as_str());
        let targets = self.meta_targets();
        let layer = if self.layer_dirty || (targets.len() <= 1 && self.layer_buf != line.layer) {
            Some(self.layer_buf)
        } else {
            None
        };
        self.layer_dirty = false;
        let comment = (self.comment_buf != line.comment).then_some(self.comment_buf);
        if style.is_some() || actor.is_some() || effect.is_some() || layer.is_some() || (targets.len() <= 1 && comment.is_some()) {
            let ids = if targets.is_empty() { vec![id] } else { targets.clone() };
            self.core.update_meta_many(
                &ids,
                style,
                actor,
                effect,
                layer,
                if ids.len() <= 1 { comment } else { None },
            );
        }
        if targets.len() > 1 {
            if let Some(value) = comment {
                self.core.update_meta(id, None, None, None, None, Some(value));
            }
        }
        let margins = [
            self.margin_bufs[0].trim().to_owned(),
            self.margin_bufs[1].trim().to_owned(),
            self.margin_bufs[2].trim().to_owned(),
        ];
        if margins[0] != line.margin_l || margins[1] != line.margin_r || margins[2] != line.margin_v
        {
            self.core
                .update_margins(id, &margins[0], &margins[1], &margins[2]);
        }
    }

    /// Index, in characters of the text without the leading `{…}` blocks, where the cursor of the text
    /// box is; `None` if the box has no focus (then it is split by time).
    fn text_cursor_for_split(&self, ctx: &egui::Context) -> Option<usize> {
        let id = text_id();
        if !ctx.memory(|m| m.has_focus(id)) {
            return None;
        }
        let cursor = egui::TextEdit::load_state(ctx, id)?
            .cursor
            .char_range()?
            .primary
            .index;
        Some(cursor.saturating_sub(leading_tag_chars(&self.text_buf)))
    }

    /// Splits the subtitle under the playhead (at the text cursor if it is being edited).
    pub(super) fn split_at_playhead_command(&mut self, ctx: &egui::Context) {
        use crate::core::SplitOutcome;
        // Whatever is being typed is applied before cutting.
        if let Some(id) = self.core.selection.active {
            self.commit_edit_fields(id);
        }
        let cursor = self.text_cursor_for_split(ctx);
        match self.core.split_at_playhead(cursor) {
            SplitOutcome::Split { at, at_midpoint, .. } => {
                let how = if at_midpoint { t!("por la mitad") } else { t!("en el cabezal") };
                self.core.say(StatusKind::Success, tf!("Subtítulo dividido {how} ({time})", how = how, time = at.ass()));
            }
            SplitOutcome::NothingUnderPlayhead => {}
            SplitOutcome::TooShort => self.core.say(StatusKind::Warning, t!("La línea es demasiado corta para dividirla")),
            SplitOutcome::PlayheadAtEdge => self.core.say(StatusKind::Warning, t!("El cabezal está pegado a un borde de la línea: muévelo hacia dentro para dividir")),
        }
        self.buf_revision = u64::MAX; // reloads the edit box with the new lines
        self.sync_edit_buffers();
        ctx.request_repaint();
    }

    /// Applies a format tag: around the selected text, or for the whole line (at its start) when nothing is selected.
    fn insert_ass_tag(&mut self, ctx: &egui::Context, line_id: u64, open: &str, close: &str) {
        let id = text_id();
        let range = egui::TextEdit::load_state(ctx, id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| (range.primary.index, range.secondary.index))
            .unwrap_or_else(|| {
                let end = self.text_buf.chars().count();
                (end, end)
            });
        let (text, cursor) = super::edit_panel::apply_format_tag(&self.text_buf, range, open, close);
        self.text_buf = text.clone();
        self.core.update_text(line_id, text);
        self.buf_revision = super::doc_stamp(self.core.doc_key());
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(cursor),
            )));
        state.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
    }

    /// Right panel with the editing area (the edit box, in
    /// a column): style, actor, effect, times, margins, format, colors and the text. With
    /// little space, in Review mode or when disabled, its space goes to the video.
    pub(super) fn edit_area_panel(&mut self, ctx: &egui::Context) {
        self.edit_area_shown = false;
        // The user decides (toolbar, View menu, Alt+5); it only steps aside when the window is too small to hold it
        // next to anything else.
        if !self.edit_area_fits(ctx) {
            return;
        }
        if !self.settings.settings().edit_area {
            // Its tab on the right edge, where it was; the tools panel's joins it when that one is hidden too.
            let mut tabs = vec![Area::Edit];
            if self.hidden_tab_edge(ctx, Area::Dock).is_some() {
                tabs.push(Area::Dock);
            }
            self.hidden_strip(ctx, "edit-area-hidden", areas::Edge::Right, &tabs);
            return;
        }
        self.edit_area_shown = true;
        self.inspector_open = false;
        let tokens = theme::current(ctx);
        let max_width = self
            .side_panel_room(ctx, Area::Edit)
            .max(areas::EDIT_AREA_MIN_WIDTH);
        let response = egui::SidePanel::right("edit-area")
            .resizable(true)
            .default_width(350.0_f32.clamp(areas::EDIT_AREA_MIN_WIDTH, max_width))
            .width_range(areas::EDIT_AREA_MIN_WIDTH..=max_width)
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::same(8)),
            )
            .show(ctx, |ui| {
                let full = ui.max_rect();
                areas::fixed_area(ui, |ui| {
                    // Scrolls only when the window is too short for the whole area.
                    let inner_width = ui.available_width() - ui.spacing().scroll.allocated_width();
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("edit-area-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_max_width(inner_width);
                            self.edit_area(ui);
                        });
                    // How far the content sticks out past the area (0 when every row fits): tests keep it at 0.
                    self.edit_overflow = (scroll.content_size.x - inner_width).max(0.0);
                });
                // Hide button in the top right corner, over the first row's free end (no height of its own).
                let corner = egui::Rect::from_min_size(egui::pos2(full.right() - 22.0, full.top()), egui::vec2(22.0, 22.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(corner));
                self.area_hide_button(&mut child, Area::Edit);
            });
        self.edit_area_width = response.response.rect.width();
    }

    /// Shows the not-yet-applied edit on the video (text, times, style, margins…) without
    /// touching the document: it is really applied when leaving the field, with Enter or with "Apply".
    pub(super) fn live_preview(&mut self, line: &snapcue_contracts::SubtitleLine) {
        if self.video_edit.is_some() {
            return; // the editor over the video manages its own preview
        }
        let mut draft = line.clone();
        draft.text = self.text_buf.clone();
        // A colour still being dragged in a swatch's picker: the video follows it before «Aplicar».
        if let Some((slot, rgb)) = self.colour_draft {
            draft.text = linecolor::set(&draft.text, slot, rgb);
        }
        if let (Some(start), Some(end)) = (
            self.parse_field(&self.start_buf),
            self.parse_field(&self.end_buf),
        ) {
            if end.0 >= start.0 {
                draft.start = start;
                draft.end = end;
            }
        }
        draft.style = self.style_buf.clone();
        draft.actor = self.actor_buf.clone();
        draft.effect = self.effect_buf.clone();
        draft.layer = self.layer_buf;
        draft.comment = self.comment_buf;
        draft.margin_l = self.margin_bufs[0].trim().to_owned();
        draft.margin_r = self.margin_bufs[1].trim().to_owned();
        draft.margin_v = self.margin_bufs[2].trim().to_owned();
        // A keystroke was already written by save_typed_text. Comparing with the stale line
        // from before the widget ran would clone and serialize the entire script a second time.
        let current = if line.text != self.text_buf {
            self.core.document().and_then(|d| d.lines.iter().find(|l| l.id == line.id)).unwrap_or(line)
        } else {
            line
        };
        if draft == *current {
            // Only its own preview is removed (other tools manage theirs).
            if self.preview_sig.take().is_some() {
                self.core.clear_preview();
            }
            return;
        }
        // Only sent to the video when the draft really changes.
        let signature = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            draft.id,
            draft.text,
            draft.start.0,
            draft.end.0,
            draft.style,
            draft.actor,
            draft.effect,
            draft.layer,
            draft.comment,
            draft.margin_l,
            draft.margin_v
        ) + &draft.margin_r;
        if self.preview_sig.as_deref() != Some(signature.as_str()) {
            self.preview_sig = Some(signature);
            self.core.preview_line(&draft);
        }
    }

    /// The whole editing area.
    pub(super) fn edit_area(&mut self, ui: &mut egui::Ui) {
        self.prepare_text_box(ui.ctx(), text_id());
        let tokens = theme::current(ui.ctx());
        let ctx = ui.ctx().clone();
        let Some(line) = self
            .core
            .selection
            .active
            .and_then(|id| {
                self.core
                    .document()
                    .and_then(|d| d.lines.iter().find(|l| l.id == id))
            })
            .cloned()
        else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new(t!("Selecciona una línea de la tabla para editarla aquí."))
                        .color(tokens.text_weak),
                );
            });
            return;
        };
        let styles = self.core.styles();
        let commit = Cell::new(false);
        let mut open_style_editor = false;
        let mut snap: Option<u8> = None;
        let mut tag: Option<(String, String)> = None;
        let mut color_change: Option<(ColorSlot, Option<[u8; 3]>)> = None;
        let mut clear_colors = false;
        let mut chosen_an: Option<Option<i32>> = None;
        let fonts = self.font_families();
        let has_video = self.core.video.is_some();
        let next_start = self.core.document().and_then(|d| {
            let index = d.lines.iter().position(|l| l.id == line.id)?;
            d.lines.get(index + 1).map(|l| l.start)
        });
        let checks = self.review.checks(&self.settings.settings().checks);
        // Warnings are evaluated with the text shown in the field, not with the one already applied.
        let issues = subtext::check_with(
            &self.text_buf,
            line.start,
            line.end,
            next_start,
            line.comment,
            &checks,
        );
        // Compact panel: low controls, less padding and a slightly smaller font.
        ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().button_padding = egui::vec2(6.0, 2.0);
        let section = |ui: &mut egui::Ui, text: &str| {
            ui.label(
                egui::RichText::new(text)
                    .size(11.5)
                    .strong()
                    .color(tokens.text_weak),
            );
        };

        // --- Line: comment and reading (characters, CPS, warnings) ---
        // It wraps before the top right corner, where the area's hide button sits.
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width((ui.available_width() - 26.0).max(40.0));
            if ui.checkbox(&mut self.comment_buf, t!("Comentar")).changed() {
                commit.set(true);
            }
            let chars = subtext::counted_chars(&self.text_buf);
            let cps =
                subtext::cps(&self.text_buf, line.start, line.end).filter(|_| checks.shows_cps());
            // Each reading goes to the next row whole instead of breaking in two.
            ui.add(
                egui::Label::new(
                    egui::RichText::new(tf!("{chars} car.", chars = chars))
                        .size(12.0)
                        .color(tokens.text_weak),
                )
                .extend(),
            );
            if let Some(value) = cps {
                let color = match checks.cps_level(value) {
                    subtext::Severity::Bad => tokens.error,
                    subtext::Severity::Warn => tokens.warning,
                    subtext::Severity::Ok => tokens.success,
                };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("{value:.0} CPS"))
                            .strong()
                            .color(color),
                    )
                    .extend(),
                );
            }
            for issue in &issues {
                let color = match issue.severity() {
                    Severity::Bad => tokens.error,
                    _ => tokens.warning,
                };
                ui.label(
                    egui::RichText::new(format!(
                        "{}  {}",
                        icon::WARNING,
                        issue.label_with(&checks)
                    ))
                    .size(12.5)
                    .color(color),
                );
            }
        });

        // --- Style, actor and effect ---
        section(ui, t!("ESTILO"));
        ui.horizontal(|ui| {
            let combo_width = (ui.available_width() - 84.0).max(60.0);
            widgets::bounded(ui, combo_width, |ui| {
                egui::ComboBox::from_id_salt("area_estilo")
                    .width(combo_width)
                    .truncate()
                    .selected_text(self.style_box_label())
                    .show_ui(ui, |ui| {
                        for style in &styles {
                            if ui
                                .selectable_label(self.style_buf == *style && !self.styles_differ(), style)
                                .clicked()
                            {
                                self.style_buf = style.clone();
                                self.style_dirty = true;
                                commit.set(true);
                            }
                        }
                    });
            });
            if ui
                .button(t!("Edición"))
                .on_hover_text(t!(
                    "Editar este estilo (fuente, colores, borde…) en la pestaña Estilos"
                ))
                .clicked()
            {
                open_style_editor = true;
            }
        });
        ui.columns(2, |columns| {
            for (column, buffer, hint) in [
                (0, &mut self.actor_buf, t!("Actor")),
                (1, &mut self.effect_buf, t!("Efecto")),
            ] {
                let ui = &mut columns[column];
                let response = ui.add(
                    egui::TextEdit::singleline(buffer)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
                );
                if response.lost_focus() {
                    commit.set(true);
                }
            }
        });

        // --- Times: start, end and duration with their "= video position" buttons ---
        section(ui, t!("TIEMPOS"));
        let start_shortcut = self.shortcuts.label(Command::TimeSnapStartVideo);
        let end_shortcut = self.shortcuts.label(Command::TimeSnapEndVideo);
        let both_shortcut = self.shortcuts.label(Command::TimeSnapBothVideo);
        let time_width = (ui.available_width() - 62.0 - 40.0).clamp(70.0, 150.0);
        for (label, which) in [
            (t!("Inicio"), 1_u8),
            (t!("Fin"), 2_u8),
            (t!("Duración"), 0_u8),
        ] {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [56.0, 22.0],
                    egui::Label::new(
                        egui::RichText::new(label)
                            .size(12.0)
                            .color(tokens.text_weak),
                    ),
                );
                let buffer = match which {
                    1 => &mut self.start_buf,
                    2 => &mut self.end_buf,
                    _ => &mut self.dur_buf,
                };
                let response = ui.add_sized(
                    [time_width, 22.0],
                    egui::TextEdit::singleline(buffer).font(egui::TextStyle::Monospace),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::TextEdit,
                        true,
                        match which {
                            1 => t!("Inicio de la línea"),
                            2 => t!("Fin de la línea"),
                            _ => t!("Duración de la línea"),
                        },
                    )
                });
                if which == 0 {
                    if response.lost_focus() && !self.time_frames {
                        // Editing the duration moves the end (start + duration).
                        if let (Some(start), Some(dur)) =
                            (parse_time(&self.start_buf), parse_time(&self.dur_buf))
                        {
                            self.end_buf = Time(start.0 + dur.0).ass();
                            commit.set(true);
                        }
                    }
                    if widgets::icon_button(
                        ui,
                        icon::ARROWS_HORIZONTAL,
                        t!("Inicio y fin = posición del vídeo"),
                        Some(&both_shortcut),
                        has_video,
                    )
                    .clicked()
                    {
                        snap = Some(3);
                    }
                } else {
                    if response.lost_focus() {
                        commit.set(true);
                    }
                    let (glyph, tip, shortcut) = if which == 1 {
                        (
                            icon::ARROW_LINE_RIGHT,
                            t!("Inicio = posición del vídeo"),
                            &start_shortcut,
                        )
                    } else {
                        (
                            icon::ARROW_LINE_LEFT,
                            t!("Fin = posición del vídeo"),
                            &end_shortcut,
                        )
                    };
                    if widgets::icon_button(ui, glyph, tip, Some(shortcut), has_video).clicked() {
                        snap = Some(which);
                    }
                }
            });
        }
        // Wraps in a narrow area instead of running past its edge.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.x = 40.0;
            widgets::field_label(ui, t!("Capa"));
            if self.layers_differ() && !self.layer_dirty {
                ui.label(t!("(varios)"));
            }
            let response = ui.add(egui::DragValue::new(&mut self.layer_buf).range(0..=999));
            if response.changed() {
                self.layer_dirty = true;
            }
            if response.drag_stopped() || response.lost_focus() {
                commit.set(true);
            }
            ui.add_space(8.0);
            widgets::field_label(ui, t!("Márgenes"));
            for (index, label) in [t!("Izq."), t!("Der."), t!("Vert.")]
                .into_iter()
                .enumerate()
            {
                let mut value = self.margin_bufs[index].trim().parse::<i32>().unwrap_or(0);
                let response = ui
                    .add(egui::DragValue::new(&mut value).range(0..=9999))
                    .on_hover_text(tf!(
                        "Margen {label} de la línea (0 = el del estilo)",
                        label = label
                    ));
                if response.changed() {
                    self.margin_bufs[index] = value.to_string();
                }
                if response.drag_stopped() || response.lost_focus() {
                    commit.set(true);
                }
            }
        });
        ui.horizontal(|ui| {
            let before = self.time_frames;
            ui.radio_value(&mut self.time_frames, false, t!("Tiempo"));
            // (add_enabled_ui inside a row that wrapped used to overflow the panel width)
            if ui
                .add_enabled(has_video, egui::RadioButton::new(self.time_frames, t!("Cuadro")))
                .clicked()
            {
                self.time_frames = true;
            }
            if before != self.time_frames {
                // Changing the mode reloads the fields: pending ones are applied first.
                self.time_frames = before;
                self.commit_edit_fields(line.id);
                self.time_frames = !before;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(
                    ui,
                    icon::CHECK,
                    t!("Aplicar los cambios (también al salir de un campo o con Ctrl+Intro en el texto)"),
                    None,
                    true,
                )
                .clicked()
                {
                    commit.set(true);
                }
            });
        });

        // --- Format and the line's own colors ---
        section(ui, t!("FORMATO Y COLOR"));
        ui.horizontal_wrapped(|ui| {
            // Small color swatches.
            ui.spacing_mut().interact_size = egui::vec2(24.0, 20.0);
            for (glyph, name, open, close) in [
                (icon::TEXT_B, t!("Negrita"), "{\\b1}", "{\\b0}"),
                (icon::TEXT_ITALIC, t!("Cursiva"), "{\\i1}", "{\\i0}"),
                (icon::TEXT_UNDERLINE, t!("Subrayado"), "{\\u1}", "{\\u0}"),
                (icon::TEXT_STRIKETHROUGH, t!("Tachado"), "{\\s1}", "{\\s0}"),
            ] {
                if widgets::icon_button(
                    ui,
                    glyph,
                    &tf!(
                        "{name}: envuelve la selección con {open}…{close}",
                        name = name,
                        open = open,
                        close = close
                    ),
                    None,
                    true,
                )
                .clicked()
                {
                    tag = Some((open.to_owned(), close.to_owned()));
                }
            }
            // The menu does not close when clicking inside, so one can click on the search box.
            let (fn_button, _) = egui::containers::menu::MenuButton::new(
                egui::RichText::new("fn").italics().size(15.0),
            )
            .config(
                egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            )
            .ui(ui, |ui| {
                ui.label(t!("Fuente: inserta {\\fn…}"));
                if let Some(font) =
                    super::font_picker::font_list(ui, egui::Id::new("edit-area-fn"), &fonts, "")
                {
                    tag = Some((format!("{{\\fn{font}}}"), String::new()));
                    ui.data_mut(|d| d.remove::<bool>(egui::Id::new("edit-area-fn").with("seen")));
                    ui.close();
                }
            });
            fn_button.on_hover_text(t!("Fuente de toda la línea (etiqueta \\fn); con texto seleccionado, desde la selección"));
            // Alignment of the whole line (\an1…\an9); the grid is the numeric keypad's.
            let (own_an, style_an) = self.effective(Tag::An);
            let current_an = own_an.unwrap_or(style_an) as i32;
            let (an_button, _) = egui::containers::menu::MenuButton::new(
                egui::RichText::new(format!("an{current_an}")).italics().size(15.0),
            )
            .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClick))
            .ui(ui, |ui| {
                ui.label(t!("Alineación de la línea (\\an)"));
                for row in [[7, 8, 9], [4, 5, 6], [1, 2, 3]] {
                    ui.horizontal(|ui| {
                        for n in row {
                            if widgets::chip(ui, &n.to_string(), current_an == n).clicked() {
                                chosen_an = Some(Some(n));
                            }
                        }
                    });
                }
                if ui
                    .add_enabled(own_an.is_some(), egui::Button::new(t!("Quitar (usar la del estilo)")))
                    .clicked()
                {
                    chosen_an = Some(None);
                    ui.close();
                }
            });
            an_button.on_hover_text(tf!("Alineación de la línea: \\an{n}. Los números siguen el teclado numérico.", n = current_an));
            ui.separator();
            let style = self.style_for(&line.style);
            self.colour_draft = None;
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
                let mut eyedropper = false;
                // The swatch and its eyedropper wrap together, never apart. A nested row does not wrap by itself in a
                // wrapping one (it ran past the area's edge and widened every row below it), so the row is ended here
                // when the pair no longer fits.
                const SWATCH_PAIR_WIDTH: f32 = 64.0;
                if ui.available_size_before_wrap().x < SWATCH_PAIR_WIDTH {
                    ui.end_row();
                }
                let response = ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let response = color_button(
                            ui,
                            egui::Id::new(("edit-area-color", slot.label())),
                            &mut rgb,
                            &mut recent_colors,
                            &mut eyedropper,
                        )
                        .on_hover_text(tf!(
                            "Color de {slot} de esta línea ({origin})",
                            slot = slot.label().to_lowercase(),
                            origin = if own.is_some() {
                                t!("propio")
                            } else {
                                t!("del estilo")
                            }
                        ));
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                true,
                                tf!("Color de {slot}", slot = slot.label().to_lowercase()),
                            )
                        });
                        self.color_pick_eyedropper(ui, ColorPickTarget::EditAreaSlot(slot));
                        response
                    })
                    .inner;
                if eyedropper {
                    self.arm_color_pick(ColorPickTarget::EditAreaSlot(slot));
                }
                if response.changed() {
                    color_change = Some((slot, Some(rgb)));
                } else if rgb != own.or(from_style).unwrap_or([255, 255, 255]) {
                    // The picker hands back the dragged colour while it is open and the original once it is dismissed.
                    self.colour_draft = Some((slot, rgb));
                }
            }
            if recent_colors != self.settings.settings().recent_colors {
                self.settings.settings_mut().recent_colors = recent_colors;
            }
            if widgets::icon_button(
                ui,
                icon::ARROW_COUNTER_CLOCKWISE,
                t!("Quitar los colores propios (vuelve a los del estilo)"),
                None,
                ColorSlot::ALL
                    .into_iter()
                    .any(|slot| linecolor::read(&self.text_buf, slot).is_some()),
            )
            .clicked()
            {
                clear_colors = true;
            }
        });
        self.multi_edit_card(ui);
        section(ui, t!("TEXTO"));

        // --- Text: takes the rest of the area's height ---
        // Bounded height: about four lines; the rest of the panel stays free.
        // Inside the scroll area the room left is what is still visible below the cursor.
        let height = (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).clamp(48.0, 96.0);
        let width = ui.available_width();
        // The part that was just coloured stays selected, so another colour can be tried on it.
        if let Some((from, to)) = self.pending_selection.take() {
            let mut state = egui::TextEdit::load_state(&ctx, text_id()).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(from),
                egui::text::CCursor::new(to),
            )));
            state.store(&ctx, text_id());
        }
        // Arrow keys at the first or last row of the text go to the neighbouring line (see `handle_shortcuts`).
        if let Some(to_end) = self.pending_text_cursor.take() {
            let index = if to_end { self.text_buf.chars().count() } else { 0 };
            let mut state = egui::TextEdit::load_state(&ctx, text_id()).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(index))));
            state.store(&ctx, text_id());
            ctx.memory_mut(|memory| memory.request_focus(text_id()));
        }
        let output = ui
            .allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    egui::TextEdit::multiline(&mut self.text_buf)
                        .id(text_id())
                        .font(egui::FontId::proportional(14.5))
                        .desired_width(f32::INFINITY)
                        .hint_text(t!("Texto del subtítulo (\\N = salto de línea)"))
                        .show(ui)
                },
            )
            .inner;
        self.text_edges = output.cursor_range.filter(|_| output.response.has_focus()).map(|range| {
            let row = output.galley.layout_from_cursor(range.primary).row;
            (text_id(), row == 0, row + 1 >= output.galley.rows.len())
        });
        let response = output.response;
        self.save_typed_text(line.id, &response, &line.text);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, t!("Texto del subtítulo"))
        });
        // The selection is remembered while the editor has the focus: clicking a colour moves the focus away.
        if response.has_focus() {
            let range = egui::TextEdit::load_state(&ctx, text_id())
                .and_then(|state| state.cursor.char_range())
                .map(|range| (range.primary.index, range.secondary.index));
            self.remember_text_selection(line.id, range);
        } else if self.edit_selection.is_some_and(|(id, _, _)| id != line.id) {
            self.edit_selection = None;
        }
        let ctrl_enter = response.has_focus()
            && ui.input(|i| {
                (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::Enter)
            });
        if response.lost_focus() || ctrl_enter {
            commit.set(true);
        }

        // --- Live preview: what you type is already seen on the video ---
        self.live_preview(&line);

        // --- Deferred actions ---
        if let Some(which) = snap {
            match which {
                1 => self.core.snap_start_to_video(),
                2 => self.core.snap_end_to_video(),
                _ => self.core.snap_both_to_video(),
            };
        }
        if let Some((open, close)) = tag {
            if self.meta_targets().len() > 1 {
                // Several lines: the format covers each whole line.
                self.commit_edit_fields(line.id);
                self.edit_selected_texts(|text| super::multi_edit::wrap(text, &open, &close));
            } else {
                self.insert_ass_tag(&ctx, line.id, &open, &close);
            }
        }
        if color_change.is_some() || clear_colors {
            self.apply_line_colors(color_change, clear_colors);
        }
        if let Some(choice) = chosen_an {
            // What was typed is applied first, so it is not lost when the line's text is rewritten.
            self.commit_edit_fields(line.id);
            match choice {
                Some(n) => self.edit_targets(move |_, line| linetag::set(&line.text, Tag::An, n as f32)),
                None => self.edit_targets(|_, line| linetag::clear(&line.text, Tag::An)),
            }
        }
        if open_style_editor {
            let lines = self.core.style_lines();
            self.styles_ed.mark_loaded();
            self.select_style(&lines, &line.style);
            self.focus_tab(DockTab::Styles);
        }
        if commit.get() {
            self.commit_edit_fields(line.id);
            // Leave the box so the next Ctrl+Z undoes the document, not the widget.
            if ctrl_enter {
                ctx.memory_mut(|memory| memory.surrender_focus(text_id()));
            }
        }
    }
}
