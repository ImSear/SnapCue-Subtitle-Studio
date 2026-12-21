//! "Position" tab and visual tool over the video: drag
//! the subtitle anchor point (`\pos`) and numerically edit alignment, size,
//! width, height, spacing, rotation, border, shadow and blur. Everything is applied to **all the
//! selected lines** as a single undo step.

use super::win_styles::StyleDraft;
use super::*;
use crate::linetag::{self, Tag};
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

/// Axis of the position being edited in the X/Y fields.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Axis {
    X,
    Y,
}

/// State of the tool (intermediate values while dragging a field or the video).
#[derive(Default)]
pub(super) struct LayoutTool {
    /// Pending numeric value of a label (confirmed when the field is released).
    pending: Option<(Tag, f32)>,
    /// Pending value of X or Y.
    pending_axis: Option<(Axis, f32)>,
    /// Accumulated offset (script coordinates) of the drag over the video.
    drag: Option<egui::Vec2>,
}

impl LayoutTool {
    /// `true` while the sign is being dragged over the video.
    pub(super) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
}

/// Default anchor point of a line without `\pos`, from its alignment and margins.
pub(super) fn default_anchor(
    line: &snapcue_contracts::SubtitleLine,
    style: Option<&StyleDraft>,
    resolution: (f32, f32),
) -> (f32, f32) {
    let (rx, ry) = resolution;
    let alignment = linetag::read(&line.text, Tag::An)
        .map(|v| v as i32)
        .or_else(|| style.map(|s| s.alignment as i32))
        .unwrap_or(2)
        .clamp(1, 9);
    let margin = |own: &str, from_style: Option<i32>| -> f32 {
        let own = own.trim().parse::<i32>().unwrap_or(0);
        if own != 0 {
            own as f32
        } else {
            from_style.unwrap_or(0) as f32
        }
    };
    let ml = margin(&line.margin_l, style.map(|s| s.margin_l));
    let mr = margin(&line.margin_r, style.map(|s| s.margin_r));
    let mv = margin(&line.margin_v, style.map(|s| s.margin_v));
    let x = match (alignment - 1) % 3 {
        0 => ml,
        2 => rx - mr,
        _ => (ml + (rx - mr)) / 2.0,
    };
    let y = match (alignment - 1) / 3 {
        0 => ry - mv,
        2 => mv,
        _ => ry / 2.0,
    };
    (x, y)
}

impl SnapCueApp {
    /// Identifiers of the lines to edit: the selected ones (plus the active one), in table order.
    fn layout_targets(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.core.selection.selected.iter().copied().collect();
        if let Some(active) = self.core.selection.active {
            if !ids.contains(&active) {
                ids.push(active);
            }
        }
        ids
    }

    pub(super) fn style_for(&self, name: &str) -> Option<StyleDraft> {
        self.core
            .style_lines()
            .iter()
            .find(|l| {
                l.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(name)
            })
            .map(|l| StyleDraft::from_line(l))
    }

    pub(super) fn script_resolution_f32(&self) -> (f32, f32) {
        let (x, y) = self.core.script_resolution().unwrap_or((384, 288));
        (x.max(1) as f32, y.max(1) as f32)
    }

    /// Current anchor of the line: its `\pos` or the default point of its style.
    pub(super) fn anchor_of(&self, line: &snapcue_contracts::SubtitleLine) -> (f32, f32) {
        linetag::read_pos(&line.text).unwrap_or_else(|| {
            default_anchor(
                line,
                self.style_for(&line.style).as_ref(),
                self.script_resolution_f32(),
            )
        })
    }

    /// Applies `edit` to the text of all target lines in a single undo step.
    pub(super) fn edit_targets(
        &mut self,
        edit: impl Fn(&Self, &snapcue_contracts::SubtitleLine) -> String,
    ) {
        let ids = self.layout_targets();
        let edits: Vec<(u64, String)> = {
            let Some(document) = self.core.document() else {
                return;
            };
            ids.iter()
                .filter_map(|id| document.lines.iter().find(|l| l.id == *id))
                .filter_map(|line| {
                    let new_text = edit(self, line);
                    (new_text != line.text).then(|| (line.id, new_text))
                })
                .collect()
        };
        if edits.is_empty() {
            return;
        }
        let active = self.core.selection.active;
        let active_text = edits
            .iter()
            .find(|(id, _)| Some(*id) == active)
            .map(|(_, t)| t.clone());
        self.core.update_texts(&edits);
        if let Some(text) = active_text {
            self.text_buf = text;
        }
    }

    /// Should the position tool be drawn over the video?
    pub(super) fn layout_tool_active(&self) -> bool {
        self.visual_tool || (self.tab_open(DockTab::Layout) && self.dock_active == DockTab::Layout)
    }

    /// Active line (or first target) with its effective value of a label.
    pub(super) fn effective(&self, tag: Tag) -> (Option<f32>, f32) {
        let Some(document) = self.core.document() else {
            return (None, 0.0);
        };
        let ids = self.layout_targets();
        let Some(line) = ids
            .iter()
            .find(|id| Some(**id) == self.core.selection.active)
            .or(ids.first())
            .and_then(|id| document.lines.iter().find(|l| l.id == *id))
        else {
            return (None, 0.0);
        };
        let own = linetag::read(&line.text, tag);
        let style = self.style_for(&line.style);
        let default = style
            .map(|s| match tag {
                Tag::An => s.alignment as f32,
                Tag::Fs => s.size,
                Tag::Fscx => s.scale_x,
                Tag::Fscy => s.scale_y,
                Tag::Fsp => s.spacing,
                Tag::Frz => s.angle,
                Tag::Bord => s.outline,
                Tag::Shad => s.shadow,
                Tag::Blur => 0.0,
            })
            .unwrap_or(match tag {
                Tag::An => 2.0,
                Tag::Fs => 48.0,
                Tag::Fscx | Tag::Fscy => 100.0,
                _ => 0.0,
            });
        (own, default)
    }

    /// Numeric row of a label: confirmed when the field is released (a single undo step).
    fn tag_row(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        tag: Tag,
        range: std::ops::RangeInclusive<f32>,
        speed: f32,
        suffix: &str,
    ) {
        let (own, default) = self.effective(tag);
        let shown = own.unwrap_or(default);
        let mut value = self
            .layout_tool
            .pending
            .filter(|(t, _)| *t == tag)
            .map(|(_, v)| v)
            .unwrap_or(shown);
        let mut confirm = None;
        let mut reset = false;
        widgets::form_row(ui, label, |ui| {
            let response = ui.add(
                egui::DragValue::new(&mut value)
                    .range(range.clone())
                    .speed(speed)
                    .suffix(suffix.to_owned()),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::DragValue,
                    true,
                    tf!("{label} de la línea", label = label),
                )
            });
            if response.changed() {
                self.layout_tool.pending = Some((tag, value));
            }
            if response.drag_stopped() || response.lost_focus() {
                confirm = self.layout_tool.pending.take().filter(|(t, _)| *t == tag);
            }
            let tokens = theme::current(ui.ctx());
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
                    t!("Volver al valor del estilo"),
                    None,
                    true,
                )
                .clicked()
            {
                reset = true;
            }
        });
        if let Some((tag, v)) = confirm {
            self.edit_targets(move |_, line| linetag::set(&line.text, tag, v));
        }
        if reset {
            self.edit_targets(move |_, line| linetag::clear(&line.text, tag));
        }
    }

    pub(super) fn layout_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        if !self.core.has_project() {
            widgets::empty_state(
                ui,
                icon::ARROWS_OUT_CARDINAL,
                t!("Sin proyecto"),
                t!("Abre o crea un documento de subtítulos para editar su posición y tamaño."),
            );
            return;
        }
        let ids = self.layout_targets();
        if ids.is_empty() {
            widgets::empty_state(
                ui,
                icon::CURSOR_CLICK,
                t!("Ninguna línea seleccionada"),
                t!(
                    "Selecciona una o varias líneas de la tabla (Ctrl/Mayús) para moverlas y escalarlas a la vez."
                ),
            );
            return;
        }
        let visible_now = self.active_line_visible();

        ui.horizontal_wrapped(|ui| {
            widgets::badge(
                ui,
                &if ids.len() == 1 {
                    t!("1 línea").to_owned()
                } else {
                    tf!("{count} líneas a la vez", count = ids.len())
                },
                tokens.accent,
            );
            if ui
                .selectable_label(self.visual_tool, tf!("{icon}  Guías sobre el vídeo", icon = icon::CROSSHAIR))
                .on_hover_text(t!("Muestra el punto de anclaje de la línea sobre el vídeo: arrástralo para moverla"))
                .clicked()
            {
                self.visual_tool = !self.visual_tool;
            }
            if ui
                .button(tf!("{icon}  Ir a la línea", icon = icon::ARROW_LINE_RIGHT))
                .on_hover_text(t!("Lleva el vídeo al inicio de la línea activa"))
                .clicked()
            {
                if let Some(start) = self.core.selection.active.and_then(|id| {
                    self.core
                        .document()
                        .and_then(|d| d.lines.iter().find(|l| l.id == id))
                        .map(|l| l.start)
                }) {
                    let start = self.core.line_start_seek_time(start);
                    self.apply_transport(Transport::Seek(start));
                }
            }
        });
        if !visible_now {
            ui.label(
                egui::RichText::new(t!(
                    "La línea activa no está en pantalla en esta posición del vídeo."
                ))
                .size(12.0)
                .color(tokens.warning),
            );
        }
        ui.add_space(theme::space::SM);

        // --- Position ---
        widgets::section_header(ui, t!("Posición"));
        let (resx, resy) = self.script_resolution_f32();
        let active_line = self.core.document().and_then(|d| {
            let id = self.core.selection.active.or(ids.first().copied())?;
            d.lines.iter().find(|l| l.id == id).cloned()
        });
        if let Some(line) = active_line {
            let own = linetag::read_pos(&line.text);
            let (ax, ay) = self.anchor_of(&line);
            let mut commit: Option<(Axis, f32)> = None;
            let mut clear = false;
            widgets::card(ui, |ui| {
                for (axis, label, current, max) in
                    [(Axis::X, "X", ax, resx), (Axis::Y, "Y", ay, resy)]
                {
                    let mut value = self
                        .layout_tool
                        .pending_axis
                        .filter(|(a, _)| *a == axis)
                        .map(|(_, v)| v)
                        .unwrap_or(current);
                    widgets::form_row(ui, label, |ui| {
                        let response = ui.add(
                            egui::DragValue::new(&mut value)
                                .range(-max..=max * 2.0)
                                .speed(0.5)
                                .suffix(" px"),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::DragValue,
                                true,
                                tf!("Posición {label}", label = label),
                            )
                        });
                        if response.changed() {
                            self.layout_tool.pending_axis = Some((axis, value));
                        }
                        if response.drag_stopped() || response.lost_focus() {
                            commit = self
                                .layout_tool
                                .pending_axis
                                .take()
                                .filter(|(a, _)| *a == axis);
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if own.is_some() {
                            t!("posición propia (\\pos)")
                        } else {
                            t!("posición del estilo")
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
                            t!("Quitar \\pos (vuelve al estilo)"),
                            None,
                            true,
                        )
                        .clicked()
                    {
                        clear = true;
                    }
                });
                ui.label(
                    egui::RichText::new(tf!(
                        "Coordenadas del script: {resx:.0} × {resy:.0}",
                        resx = resx,
                        resy = resy
                    ))
                    .size(11.5)
                    .color(tokens.text_weak),
                );
            });
            if let Some((axis, value)) = commit {
                // X or Y is set on all lines, keeping the other coordinate of each one.
                self.edit_targets(move |app, line| {
                    let (x, y) = app.anchor_of(line);
                    match axis {
                        Axis::X => linetag::set_pos(&line.text, value, y),
                        Axis::Y => linetag::set_pos(&line.text, x, value),
                    }
                });
            }
            if clear {
                self.edit_targets(|_, line| linetag::clear_pos(&line.text));
            }
        }

        // --- Alignment ---
        widgets::section_header(ui, t!("Alineación"));
        let (own_an, default_an) = self.effective(Tag::An);
        let current_an = own_an.unwrap_or(default_an) as i32;
        let mut chosen_an: Option<i32> = None;
        widgets::card(ui, |ui| {
            for row in [[7, 8, 9], [4, 5, 6], [1, 2, 3]] {
                ui.horizontal_wrapped(|ui| {
                    for n in row {
                        if widgets::chip(ui, &n.to_string(), current_an == n).clicked() {
                            chosen_an = Some(n);
                        }
                    }
                });
            }
        });
        if let Some(n) = chosen_an {
            self.edit_targets(move |_, line| linetag::set(&line.text, Tag::An, n as f32));
        }

        // --- Size and shape ---
        widgets::section_header(ui, t!("Tamaño y forma"));
        widgets::card(ui, |ui| {
            self.tag_row(ui, t!("Tamaño"), Tag::Fs, 4.0..=400.0, 0.5, "");
            self.tag_row(ui, t!("Ancho"), Tag::Fscx, 1.0..=1000.0, 0.5, " %");
            self.tag_row(ui, t!("Alto"), Tag::Fscy, 1.0..=1000.0, 0.5, " %");
            self.tag_row(ui, t!("Espaciado"), Tag::Fsp, -50.0..=200.0, 0.1, "");
            self.tag_row(ui, t!("Rotación"), Tag::Frz, -360.0..=360.0, 0.5, "°");
            self.tag_row(ui, t!("Borde"), Tag::Bord, 0.0..=40.0, 0.1, "");
            self.tag_row(ui, t!("Sombra"), Tag::Shad, 0.0..=40.0, 0.1, "");
            self.tag_row(ui, t!("Desenfoque"), Tag::Blur, 0.0..=40.0, 0.1, "");
        });
        self.visual_props(ui);
        ui.add_space(theme::space::SM);
        ui.label(
            egui::RichText::new(
                t!("Los cambios se aplican a todas las líneas seleccionadas. Sobre el vídeo, arrastra el punto verde para moverlas juntas (Mayús bloquea el eje)."),
            )
            .size(12.0)
            .color(tokens.text_weak),
        );
    }

    /// Is the active line shown at the current video position?
    pub(super) fn active_line_visible(&self) -> bool {
        let Some(position) = self.core.video.as_ref().map(|v| v.position()) else {
            return false;
        };
        self.core
            .selection
            .active
            .and_then(|id| {
                self.core
                    .document()
                    .and_then(|d| d.lines.iter().find(|l| l.id == id))
            })
            .is_some_and(|l| l.start.0 <= position.0 && position.0 < l.end.0)
    }

    /// Double click with the Position tool: moves the selected lines' anchors to the clicked
    /// point (their relative offsets are kept, centred on the click). One undo step.
    pub(super) fn move_targets_to_screen_point(
        &mut self,
        point: egui::Pos2,
        frame: egui::Rect,
    ) -> bool {
        let (resx, resy) = self.script_resolution_f32();
        let target = (
            (point.x - frame.left()) / frame.width().max(1.0) * resx,
            (point.y - frame.top()) / frame.height().max(1.0) * resy,
        );
        let ids = self.layout_targets();
        let Some(document) = self.core.document() else {
            return false;
        };
        let anchors: Vec<(u64, (f32, f32))> = ids
            .iter()
            .filter_map(|id| document.lines.iter().find(|l| l.id == *id))
            .map(|line| (line.id, self.anchor_of(line)))
            .collect();
        if anchors.is_empty() {
            return false;
        }
        let count = anchors.len() as f32;
        let center_x = anchors.iter().map(|(_, (x, _))| *x).sum::<f32>() / count;
        let center_y = anchors.iter().map(|(_, (_, y))| *y).sum::<f32>() / count;
        let dx = target.0 - center_x;
        let dy = target.1 - center_y;
        self.edit_targets(move |app, line| {
            if !ids.contains(&line.id) {
                return line.text.clone();
            }
            let (x, y) = app.anchor_of(line);
            linetag::set_pos(&line.text, (x + dx).round(), (y + dy).round())
        });
        true
    }

    /// Visual tool over the video: draggable anchor point of the active line and
    /// marks of the other selected ones; on release it moves all of them by the same offset.
    pub(super) fn layout_handles(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        frame: egui::Rect,
    ) {
        if !self.layout_tool_active() || self.core.video.is_none() {
            return;
        }
        let tokens = theme::current(ui.ctx());
        let position = self
            .core
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default();
        let (resx, resy) = self.script_resolution_f32();
        let ids = self.layout_targets();
        let active = self.core.selection.active.or(ids.first().copied());
        let painter = ui.painter_at(area);
        let to_screen = |x: f32, y: f32| {
            egui::pos2(
                frame.left() + x / resx * frame.width(),
                frame.top() + y / resy * frame.height(),
            )
        };

        // Selected lines visible now: (id, anchor, approximate text box).
        let visible: Vec<(u64, (f32, f32), (f32, f32, f32, f32))> = self
            .core
            .document()
            .map(|d| {
                ids.iter()
                    .filter_map(|id| d.lines.iter().find(|l| l.id == *id))
                    .filter(|l| l.start.0 <= position.0 && position.0 < l.end.0)
                    .map(|l| (l.id, self.anchor_of(l), self.line_script_rect(l, (resx, resy))))
                    .collect()
            })
            .unwrap_or_default();
        if visible.is_empty() {
            let galley = painter.layout_no_wrap(
                t!("Ninguna línea seleccionada se muestra aquí: ve a su inicio para moverla")
                    .to_owned(),
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
            let rect = egui::Align2::CENTER_TOP.anchor_size(
                egui::pos2(area.center().x, area.top() + 46.0),
                galley.size() + egui::vec2(16.0, 8.0),
            );
            painter.rect_filled(rect, 6.0, egui::Color32::from_black_alpha(170));
            painter.galley(
                rect.min + egui::vec2(8.0, 4.0),
                galley,
                egui::Color32::WHITE,
            );
            return;
        }
        let drag = self.layout_tool.drag.unwrap_or(egui::Vec2::ZERO);
        let shift = ui.input(|i| i.modifiers.shift);
        let drag = if shift {
            if drag.x.abs() >= drag.y.abs() {
                egui::vec2(drag.x, 0.0)
            } else {
                egui::vec2(0.0, drag.y)
            }
        } else {
            drag
        };

        for (id, (x, y), _) in &visible {
            if Some(*id) != active {
                let moved = to_screen(x + drag.x, y + drag.y);
                painter.circle_filled(moved, 4.0, tokens.info);
                painter.circle_stroke(moved, 6.0, egui::Stroke::new(1.0_f32, egui::Color32::WHITE));
            }
        }
        // If the active one is not visible, the first visible one acts as the handle.
        let (_, (x, y), body) = *visible
            .iter()
            .find(|(id, _, _)| Some(*id) == active)
            .unwrap_or(&visible[0]);
        let center = to_screen(x + drag.x, y + drag.y);
        let script = (x + drag.x, y + drag.y);
        let body = egui::Rect::from_min_max(
            to_screen(body.0, body.1),
            to_screen(body.2, body.3),
        );
        let handle = egui::Rect::from_center_size(center, egui::vec2(28.0, 28.0));
        // The text itself only moves the sign when the preference asks for it; the handle is
        // always checked afterwards, so pressing on it never starts a body drag.
        let body_response = (!self.settings.settings().sign_handle_only).then(|| {
            ui.interact(
                body.expand(2.0),
                egui::Id::new("layout-body"),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text(t!(
                "Arrastra el cartel para mover las líneas seleccionadas (Mayús bloquea el eje)"
            ))
        });
        let response = ui
            .interact(handle, egui::Id::new("layout-handle"), egui::Sense::drag())
            .on_hover_cursor(if self.visual.is_grabbing() || self.layout_tool.is_dragging() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            })
            .on_hover_text(t!(
                "Arrastra el punto para mover las líneas seleccionadas (Mayús bloquea el eje)"
            ));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                t!("Mover subtítulos sobre el vídeo"),
            )
        });
        let accent = tokens.accent;
        let guide = egui::Stroke::new(1.0_f32, accent.gamma_multiply(0.8));
        painter.line_segment(
            [
                egui::pos2(frame.left(), center.y),
                egui::pos2(frame.right(), center.y),
            ],
            guide,
        );
        painter.line_segment(
            [
                egui::pos2(center.x, frame.top()),
                egui::pos2(center.x, frame.bottom()),
            ],
            guide,
        );
        let lit = response.hovered() || response.dragged();
        painter.circle_filled(center, 7.0, if lit { accent } else { accent.gamma_multiply(0.85) });
        painter.circle_stroke(
            center,
            if lit { 11.0 } else { 9.0 },
            egui::Stroke::new(if lit { 3.0_f32 } else { 2.0_f32 }, egui::Color32::WHITE),
        );
        let label = painter.layout_no_wrap(
            format!("{:.0}, {:.0}", script.0, script.1),
            egui::FontId::monospace(11.0),
            egui::Color32::WHITE,
        );
        let label_rect = egui::Align2::LEFT_TOP.anchor_size(
            center + egui::vec2(14.0, 14.0),
            label.size() + egui::vec2(10.0, 4.0),
        );
        painter.rect_filled(label_rect, 4.0, egui::Color32::from_black_alpha(190));
        painter.galley(
            label_rect.min + egui::vec2(5.0, 2.0),
            label,
            egui::Color32::WHITE,
        );

        let body_dragged = body_response.as_ref().is_some_and(|r| r.dragged());
        let body_stopped = body_response.as_ref().is_some_and(|r| r.drag_stopped());
        let (dragged, stopped, delta) = if response.dragged() || response.drag_stopped() {
            (response.dragged(), response.drag_stopped(), response.drag_delta())
        } else if body_dragged || body_stopped {
            let body = body_response.as_ref().expect("body interaction");
            (body.dragged(), body.drag_stopped(), body.drag_delta())
        } else {
            (false, false, egui::Vec2::ZERO)
        };
        if dragged {
            let scale = egui::vec2(
                resx / frame.width().max(1.0),
                resy / frame.height().max(1.0),
            );
            let current = self.layout_tool.drag.unwrap_or(egui::Vec2::ZERO);
            let total = current + egui::vec2(delta.x * scale.x, delta.y * scale.y);
            self.layout_tool.drag = Some(total);
            // Live preview on the video while dragging.
            let shown = if shift {
                if total.x.abs() >= total.y.abs() {
                    egui::vec2(total.x, 0.0)
                } else {
                    egui::vec2(0.0, total.y)
                }
            } else {
                total
            };
            self.preview_gesture(&super::visual_tools::Gesture::Pos {
                dx: shown.x,
                dy: shown.y,
            });
        }
        if stopped {
            self.core.clear_preview();
            self.visual.reset_preview_signature();
            if let Some(total) = self.layout_tool.drag.take() {
                let total = if shift {
                    if total.x.abs() >= total.y.abs() {
                        egui::vec2(total.x, 0.0)
                    } else {
                        egui::vec2(0.0, total.y)
                    }
                } else {
                    total
                };
                if total.length() > 0.01 {
                    self.edit_targets(move |app, line| {
                        let (x, y) = app.anchor_of(line);
                        linetag::set_pos(&line.text, (x + total.x).round(), (y + total.y).round())
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::SubtitleLine;

    fn line(text: &str) -> SubtitleLine {
        SubtitleLine {
            text: text.to_owned(),
            ..SubtitleLine::default()
        }
    }

    #[test]
    fn default_anchor_follows_alignment_and_margins() {
        let style = StyleDraft::default(); // an2, margins 20/20/30
        let (x, y) = default_anchor(&line("Hola"), Some(&style), (640.0, 360.0));
        assert_eq!((x, y), (320.0, 330.0));
        let (x, y) = default_anchor(&line("{\\an7}Hola"), Some(&style), (640.0, 360.0));
        assert_eq!((x, y), (20.0, 30.0));
        let (x, y) = default_anchor(&line("{\\an6}Hola"), Some(&style), (640.0, 360.0));
        assert_eq!((x, y), (620.0, 180.0));
        let mut own = line("Hola");
        own.margin_v = "50".to_owned();
        let (_, y) = default_anchor(&own, Some(&style), (640.0, 360.0));
        assert_eq!(y, 310.0, "el margen de la línea gana al del estilo");
    }
}
