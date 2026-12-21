//! Part of the main window: document tabs (several subtitles open at the same time).

use crate::{t, tf};
use super::*;
use crate::core::{CloseTab, TabInfo};
use crate::widgets;
use egui_phosphor::regular as icon;

const TAB_HEIGHT: f32 = 30.0;
const TAB_MAX_WIDTH: f32 = 190.0;
const TAB_MIN_WIDTH: f32 = 96.0;

impl SnapCueApp {
    /// The active document has something that should not be lost: opening another must be done in a new tab.
    pub(super) fn active_has_content(&self) -> bool {
        self.core.project.as_ref().is_some_and(|project| {
            project.path.is_some() || !project.editor.document().lines.is_empty() || self.core.is_modified()
        })
    }

    /// Saves all the modified tabs (activating each one). `false` if any could not be saved.
    pub(super) fn save_all_tabs(&mut self) -> bool {
        let original = self.core.active_tab();
        for index in self.core.modified_tab_indices() {
            self.core.switch_tab(index);
            if !self.action_save_checked() {
                return false;
            }
        }
        self.core.switch_tab(original.min(self.core.tab_count().saturating_sub(1)));
        true
    }

    /// Asks to close a tab; with unsaved changes it opens the confirmation.
    pub(super) fn request_close_tab(&mut self, index: usize) {
        if self.core.is_extracting_embedded() {
            self.core.say(StatusKind::Info, t!("Espera a que termine la extracción de subtítulos antes de cerrar pestañas"));
            return;
        }
        match self.core.close_tab(index, false) {
            CloseTab::NeedsConfirmation => self.tab_close_confirm = Some(index),
            CloseTab::Closed | CloseTab::LastTabClosed => self.bump_ocr_context(),
            CloseTab::NoSuchTab => {}
        }
    }

    /// Tab bar below the toolbar (only with two or more documents).
    pub(super) fn tab_strip(&mut self, ctx: &egui::Context) {
        let count = self.core.tab_count();
        if count != self.tab_count_prev {
            if count > self.tab_count_prev && self.tab_count_prev >= 1 {
                self.tab_born = Some((count - 1, ctx.input(|i| i.time)));
            }
            self.tab_count_prev = count;
        }
        if count < 2 {
            return;
        }
        let tokens = theme::current(ctx);
        let infos = self.core.tab_infos();
        let busy = self.core.is_extracting_embedded();
        let now = ctx.input(|i| i.time);
        let mut switch: Option<usize> = None;
        let mut close: Option<usize> = None;
        let mut new_tab = false;
        let mut reorder: Option<(usize, usize)> = None;

        egui::TopBottomPanel::top("doc-tabs")
            .frame(
                egui::Frame::new()
                    .fill(tokens.background)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("doc-tabs-scroll")
                    .auto_shrink([false, true])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            let width = ((ui.available_width() - 40.0) / count as f32).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH);
                            let mut rects: Vec<egui::Rect> = Vec::with_capacity(count);
                            let mut dragged: Option<usize> = None;
                            for info in &infos {
                                let appear = match self.tab_born {
                                    Some((index, born)) if index == info.index => {
                                        let t = ((now - born) / 0.22).clamp(0.0, 1.0) as f32;
                                        if t < 1.0 {
                                            ctx.request_repaint();
                                        }
                                        crate::brand::ease_out_cubic(t)
                                    }
                                    _ => 1.0,
                                };
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(width * (0.4 + 0.6 * appear), TAB_HEIGHT),
                                    egui::Sense::click_and_drag(),
                                );
                                rects.push(rect);
                                self.paint_tab(ui, info, rect, &response, appear, busy, &mut switch, &mut close);
                                if response.dragged() {
                                    dragged = Some(info.index);
                                }
                                if response.drag_stopped() {
                                    if let Some(pos) = response.interact_pointer_pos() {
                                        let target = rects_target(&rects, pos.x, count);
                                        if target != info.index && !busy {
                                            reorder = Some((info.index, target));
                                        }
                                    }
                                }
                                response.context_menu(|ui| {
                                    if ui.button(t!("Cerrar pestaña")).clicked() {
                                        close = Some(info.index);
                                        ui.close();
                                    }
                                    if info.path.is_some() && ui.button(t!("Copiar ruta")).clicked() {
                                        if let Some(path) = &info.path {
                                            ui.ctx().copy_text(path.display().to_string());
                                        }
                                        ui.close();
                                    }
                                });
                            }
                            if let Some(from) = dragged {
                                if let Some(pos) = ui.ctx().pointer_latest_pos() {
                                    let target = rects_target(&rects, pos.x, count);
                                    if target != from {
                                        // Insertion mark: accent line on the target edge.
                                        let x = if target > from { rects[target].right() } else { rects[target].left() };
                                        ui.painter().line_segment(
                                            [egui::pos2(x, rects[0].top()), egui::pos2(x, rects[0].bottom())],
                                            egui::Stroke::new(2.0_f32, tokens.accent),
                                        );
                                    }
                                }
                            }
                            if widgets::icon_button(ui, icon::PLUS, t!("Documento nuevo en una pestaña"), None, !busy).clicked() {
                                new_tab = true;
                            }
                        });
                    });
            });

        if let Some((from, to)) = reorder {
            self.core.move_tab(from, to);
        }
        if let Some(index) = switch {
            let started = std::time::Instant::now();
            if !busy && self.core.switch_tab(index) {
                self.bump_ocr_context();
                if std::env::var_os("SNAPCUE_TRACE").is_some() {
                    eprintln!(
                        "[tab switch] {:.1} ms; opening a video: {}; videos kept: {}",
                        started.elapsed().as_secs_f64() * 1000.0,
                        self.core.is_opening(),
                        self.core.parked_video_count()
                    );
                }
            }
        }
        if let Some(index) = close {
            self.request_close_tab(index);
        }
        if new_tab {
            self.begin_action(Action::NewDocument, ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tab(
        &self,
        ui: &mut egui::Ui,
        info: &TabInfo,
        rect: egui::Rect,
        response: &egui::Response,
        appear: f32,
        busy: bool,
        switch: &mut Option<usize>,
        close: &mut Option<usize>,
    ) {
        let tokens = theme::current(ui.ctx());
        let hovered = response.hovered();
        let fade = |color: egui::Color32| color.gamma_multiply(appear);
        let fill = if info.active {
            tokens.surface
        } else if hovered {
            tokens.surface_high
        } else {
            egui::Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, fade(fill));
        if info.active {
            painter.rect_filled(
                egui::Rect::from_min_size(rect.left_bottom() - egui::vec2(0.0, 2.0), egui::vec2(rect.width(), 2.0)),
                egui::CornerRadius::ZERO,
                fade(tokens.accent),
            );
        }
        // Close: the "x" (on inactive ones only on hover); the modified dot takes its place.
        let close_rect = egui::Rect::from_center_size(egui::pos2(rect.right() - 14.0, rect.center().y), egui::vec2(20.0, 20.0));
        let close_hover = ui.rect_contains_pointer(close_rect);
        let show_close = info.active || hovered;
        if show_close {
            let color = if close_hover { tokens.error } else { tokens.text_weak };
            painter.text(close_rect.center(), egui::Align2::CENTER_CENTER, icon::X, egui::FontId::proportional(12.0), fade(color));
        } else if info.modified {
            painter.circle_filled(close_rect.center(), 3.5, fade(tokens.warning));
        }
        let mut title_right = close_rect.left() - 2.0;
        if info.modified && show_close {
            painter.circle_filled(egui::pos2(close_rect.left() - 5.0, rect.center().y), 3.0, fade(tokens.warning));
            title_right -= 10.0;
        }
        let title_rect = egui::Rect::from_min_max(egui::pos2(rect.left() + 10.0, rect.top()), egui::pos2(title_right, rect.bottom()));
        let color = if info.active { tokens.text } else { tokens.text_weak };
        let galley = painter.layout_no_wrap(info.title.clone(), egui::FontId::proportional(13.0), fade(color));
        painter
            .with_clip_rect(title_rect)
            .galley(egui::pos2(title_rect.left(), rect.center().y - galley.size().y / 2.0), galley, fade(color));

        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, info.active, tf!("Pestaña {title}", title = info.title))
        });
        if response.clicked() && !response.dragged() {
            if close_hover && show_close {
                *close = Some(info.index);
            } else if !info.active && !busy {
                *switch = Some(info.index);
            }
        }
        if response.middle_clicked() {
            *close = Some(info.index);
        }
        let _ = (busy, switch);
    }

    /// Confirmation when closing a tab with unsaved changes.
    pub(super) fn tab_close_dialog(&mut self, ctx: &egui::Context) {
        let Some(index) = self.tab_close_confirm else {
            return;
        };
        let Some(info) = self.core.tab_infos().into_iter().find(|t| t.index == index) else {
            self.tab_close_confirm = None;
            return;
        };
        let tokens = theme::current(ctx);
        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let response = widgets::modal(
            ctx,
            "dialog-tab-close",
            icon::FLOPPY_DISK,
            t!("Cambios sin guardar"),
            tokens.warning,
            440.0,
            |ui| {
                ui.label(tf!("«{title}» tiene cambios sin guardar.", title = info.title));
                ui.add_space(theme::space::LG);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, t!("Guardar y cerrar")).clicked() {
                        save = true;
                    }
                    if widgets::danger_button(ui, t!("Cerrar sin guardar")).clicked() {
                        discard = true;
                    }
                    if ui.button(t!("Cancelar")).clicked() {
                        cancel = true;
                    }
                });
            },
        );
        if response.should_close() {
            cancel = true;
        }
        if save {
            self.core.switch_tab(index);
            if self.action_save_checked() {
                self.core.close_tab(self.core.active_tab(), true);
                self.tab_close_confirm = None;
                self.bump_ocr_context();
            }
        } else if discard {
            self.core.close_tab(index, true);
            self.tab_close_confirm = None;
            self.bump_ocr_context();
        } else if cancel {
            self.tab_close_confirm = None;
        }
    }
}

/// Target position when dropping a dragged tab at `x`.
fn rects_target(rects: &[egui::Rect], x: f32, count: usize) -> usize {
    let mut target = 0;
    for (index, rect) in rects.iter().enumerate() {
        if x >= rect.center().x {
            target = index;
        }
    }
    target.min(count.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soltar_a_la_derecha_del_centro_de_una_pestana_la_pasa_por_delante() {
        let rects: Vec<egui::Rect> = (0..3)
            .map(|i| egui::Rect::from_min_size(egui::pos2(i as f32 * 100.0, 0.0), egui::vec2(96.0, 30.0)))
            .collect();
        assert_eq!(rects_target(&rects, 10.0, 3), 0);
        assert_eq!(rects_target(&rects, 160.0, 3), 1);
        assert_eq!(rects_target(&rects, 290.0, 3), 2);
        assert_eq!(rects_target(&rects, 900.0, 3), 2);
    }
}
