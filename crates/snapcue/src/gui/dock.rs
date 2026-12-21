//! Side panel with tabs: the inspector of the active line and the
//! tools (formerly floating windows) grouped in one place.

use super::*;
use crate::workspace::DockTab;
use crate::{t, tf};
use egui_phosphor::regular as icon;

/// Stores the new width of a side panel so egui applies it on this same frame.
fn set_panel_width(ctx: &egui::Context, id: &str, width: f32, from_left: bool) {
    use egui::containers::panel::PanelState;
    let id = egui::Id::new(id);
    if let Some(mut state) = PanelState::load(ctx, id) {
        if from_left {
            state.rect.max.x = state.rect.min.x + width;
        } else {
            state.rect.min.x = state.rect.max.x - width;
        }
        ctx.data_mut(|data| data.insert_persisted(id, state));
    }
}

/// Stores the new height of a bottom panel so egui applies it on this same frame.
fn set_panel_height(ctx: &egui::Context, id: &str, height: f32) {
    use egui::containers::panel::PanelState;
    let id = egui::Id::new(id);
    if let Some(mut state) = PanelState::load(ctx, id) {
        state.rect.min.y = state.rect.max.y - height;
        ctx.data_mut(|data| data.insert_persisted(id, state));
    }
}

impl SnapCueApp {
    /// Wheel over a panel divider resizes the adjacent panel by 24 px per notch (clamped like
    /// dragging) and shows the resize cursor. It must run before the panels are shown.
    pub(super) fn panel_divider_wheel(&mut self, ctx: &egui::Context) {
        self.divider_wheel = false;
        let Some(pointer) = ctx.pointer_hover_pos() else {
            return;
        };
        let wheel = ctx.input(|i| {
            i.raw.events.iter().rev().find_map(|event| match event {
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } => Some((*unit, *delta, *modifiers)),
                _ => None,
            })
        });
        // Hovering the edge already shows the cursor; the wheel is only needed to resize.
        let (unit, delta, modifiers) =
            wheel.unwrap_or((egui::MouseWheelUnit::Line, egui::Vec2::ZERO, egui::Modifiers::NONE));
        if modifiers.command || modifiers.shift || modifiers.alt {
            return;
        }
        let steps = match unit {
            egui::MouseWheelUnit::Line => delta.y,
            egui::MouseWheelUnit::Point => delta.y / 40.0,
            egui::MouseWheelUnit::Page => delta.y,
        };
        const STEP: f32 = 24.0;
        // A panel edge moves away from the pointer with every notch: for a moment after one, the pointer keeps hold of it.
        let now = ctx.input(|i| i.time);
        let slop = if now < self.divider_hold_until { 48.0 } else { 5.0 };
        let content = ctx.content_rect();
        if let Some(rect) = self.subtitle_rect {
            let edge = egui::Rect::from_min_max(
                egui::pos2(rect.right() - slop, rect.top()),
                egui::pos2(rect.right() + slop, rect.bottom()),
            );
            if edge.contains(pointer) {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                if steps != 0.0 {
                    let max = self
                        .side_panel_room(ctx, Area::Subtitles)
                        .max(areas::SUBTITLES_MIN_WIDTH);
                    let width = (self.settings.settings().panels.subtitles_width + STEP * steps)
                        .clamp(areas::SUBTITLES_MIN_WIDTH, max);
                    self.settings.settings_mut().panels.subtitles_width = width;
                    set_panel_width(ctx, "subtitles", width, true);
                    self.divider_wheel = true;
                    self.divider_hold_until = now + 0.6;
                }
                return;
            }
        }
        if let Some(rect) = self.waveform_rect {
            let edge = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() - slop),
                egui::pos2(rect.right(), rect.top() + slop),
            );
            if edge.contains(pointer) {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                if steps != 0.0 {
                    let window_h = content.height();
                    let cap = match self.settings.settings().workspace {
                        Workspace::Edit => 0.62,
                        Workspace::Timing => 0.40,
                        _ => 0.24,
                    };
                    let max = (window_h * cap).max(areas::AUDIO_MIN_HEIGHT);
                    let height = (self.settings.settings().panels.waveform_height + STEP * steps)
                        .clamp(areas::AUDIO_MIN_HEIGHT, max);
                    self.settings.settings_mut().panels.waveform_height = height;
                    set_panel_height(ctx, "wave", height);
                    self.divider_wheel = true;
                    self.divider_hold_until = now + 0.6;
                }
                return;
            }
        }
        if let Some(rect) = self.dock_rect {
            let edge = egui::Rect::from_min_max(
                egui::pos2(rect.left() - slop, rect.top()),
                egui::pos2(rect.left() + slop, rect.bottom()),
            );
            if edge.contains(pointer) {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                if steps != 0.0 {
                    let max = self.side_panel_room(ctx, Area::Dock).max(areas::DOCK_MIN_WIDTH);
                    let width = (self.settings.settings().panels.edit_width + STEP * steps)
                        .clamp(areas::DOCK_MIN_WIDTH, max);
                    self.settings.settings_mut().panels.edit_width = width;
                    set_panel_width(ctx, "dock", width, false);
                    self.divider_wheel = true;
                    self.divider_hold_until = now + 0.6;
                }
            }
        }
    }

    /// Width taken by the editing area (0 if not visible): the other panels subtract it from the maximum.
    pub(super) fn edit_area_reserved(&self) -> f32 {
        if self.edit_area_shown {
            self.edit_area_width
        } else {
            0.0
        }
    }

    /// `true` if the tab's tool is open.
    pub(super) fn tab_open(&self, tab: DockTab) -> bool {
        match tab {
            DockTab::Inspector => self.inspector_open && !self.edit_area_shown,
            DockTab::Styles => self.styles_open,
            DockTab::Layout => self.layout_open,
            DockTab::Fx => self.fx_open,
            DockTab::Tools => self.tools_open,
            DockTab::Timecodes => self.timecodes_open,
            DockTab::Fonts => self.fonts_open,
            DockTab::Ocr => self.ocr.is_open(),
            DockTab::Voice => self.voice.is_open(),
            DockTab::Automation => self.automation_open,
            DockTab::Spectrum => self.spectrum_open,
        }
    }

    /// Opens or closes a tab's tool.
    pub(super) fn set_tab_open(&mut self, tab: DockTab, open: bool) {
        match tab {
            DockTab::Inspector => self.inspector_open = open,
            DockTab::Styles => self.styles_open = open,
            DockTab::Layout => self.layout_open = open,
            DockTab::Fx => self.fx_open = open,
            DockTab::Tools => self.tools_open = open,
            DockTab::Timecodes => self.timecodes_open = open,
            DockTab::Fonts => {
                self.fonts_open = open;
                if open {
                    self.font_audit_rev = None;
                }
            }
            DockTab::Ocr => {
                if self.ocr.is_open() != open {
                    self.ocr.toggle();
                }
            }
            DockTab::Voice => {
                if self.voice.is_open() != open {
                    self.voice.toggle();
                }
            }
            DockTab::Automation => self.automation_open = open,
            DockTab::Spectrum => self.spectrum_open = open,
        }
    }

    /// Only explicitly opened tools reserve space beside the picture.
    pub(super) fn open_tabs(&self) -> Vec<DockTab> {
        DockTab::ALL
            .into_iter()
            .filter(|tab| self.tab_open(*tab))
            .collect()
    }

    /// Activates a tool: opens it, focuses its tab and shows the panel.
    pub(super) fn focus_tab(&mut self, tab: DockTab) {
        self.set_tab_open(tab, true);
        self.dock_active = tab;
        self.dock_prev = self.open_tabs();
        self.settings.settings_mut().panels.edit = true;
    }

    /// Applies a workspace: visibility and sizes of the panels and the
    /// corresponding side tab.
    pub(super) fn apply_workspace(&mut self, workspace: Workspace) {
        let layout = workspace.layout();
        let settings = self.settings.settings_mut();
        settings.workspace = workspace;
        settings.panels.subtitles = layout.subtitles;
        settings.panels.video = layout.video;
        settings.panels.edit = layout.dock;
        settings.panels.waveform = layout.timeline;
        settings.panels.subtitles_width = layout.subtitles_width;
        settings.panels.edit_width = layout.dock_width;
        settings.panels.waveform_height = layout.timeline_height;
        settings.panels.lane_height = layout.lane_height;
        self.forced = Some((
            layout.subtitles_width,
            layout.dock_width,
            layout.timeline_height,
        ));
        // A workspace can default to editing without opening a second editor.
        if layout.tab == DockTab::Inspector {
            self.dock_active = layout.tab;
            self.inspector_open = false;
        } else {
            self.focus_tab(layout.tab);
        }
        if workspace == Workspace::Edit {
            // As in a video editor: it is entered when the time is close, about 45 s around the playhead.
            if let Some(video) = self.core.video.as_ref() {
                let duration_s = video.duration().0 as f64 / 1e6;
                let head = video.position().0 as f64 / 1e6;
                if duration_s > 60.0 {
                    self.zoom_timeline_to(head - 18.0, head + 27.0, duration_s);
                }
            }
        }
        self.core.status = tf!(
            "Espacio de trabajo: {workspace}",
            workspace = workspace.label()
        );
    }

    /// Keeps the active tab consistent with the open tools
    /// (also when they are opened from a shortcut or the menu).
    fn sync_dock(&mut self) {
        let open_now = self.open_tabs();
        let newly_opened = open_now
            .iter()
            .copied()
            .find(|tab| *tab != DockTab::Inspector && !self.dock_prev.contains(tab));
        if let Some(tab) = newly_opened {
            self.dock_active = tab;
            if !self.settings.settings().panels.edit {
                self.settings.settings_mut().panels.edit = true;
            }
        }
        if !open_now.contains(&self.dock_active) {
            self.dock_active = open_now.first().copied().unwrap_or(DockTab::Inspector);
        }
        self.dock_prev = open_now;
    }

    pub(super) fn dock_panel(&mut self, ctx: &egui::Context) {
        /// Minimum width of the side panel: narrow enough to leave room for the video; the content adapts.
        const DOCK_MIN_WIDTH: f32 = areas::DOCK_MIN_WIDTH;
        self.sync_dock();
        if !self.settings.settings().panels.edit {
            self.dock_rect = None;
            // Hidden: its tab where it was, unless it is already in the hidden editing area's strip.
            if self.hidden_tab_edge(ctx, Area::Edit).is_none() {
                if let Some(edge) = self.hidden_tab_edge(ctx, Area::Dock) {
                    self.hidden_strip(ctx, "dock-hidden", edge, &[Area::Dock]);
                }
            }
            return;
        }
        // Without open tools there is no side panel: the video takes the full width.
        if self.dock_prev.is_empty() {
            self.dock_rect = None;
            return;
        }
        let tokens = theme::current(ctx);
        let width = self.settings.settings().panels.edit_width;
        let max = self.side_panel_room(ctx, Area::Dock).max(DOCK_MIN_WIDTH);
        let mut panel = egui::SidePanel::right("dock")
            .default_width(width.clamp(DOCK_MIN_WIDTH, max))
            .width_range(DOCK_MIN_WIDTH..=max)
            .resizable(true);
        if let Some((_, forced_width, _)) = self.forced {
            panel = panel.exact_width(forced_width.clamp(DOCK_MIN_WIDTH, max));
        }
        let response = panel
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| {
                self.dock_tab_strip(ui);
                ui.add(egui::Separator::default().spacing(0.0));
                let active = self.dock_active;
                // The content is drawn in a child of fixed size: whatever overflows never widens the panel (the user
                // can narrow it down to the minimum). Anything that still sticks out a few pixels is clipped.
                let area = ui.available_rect_before_wrap();
                let mut content = ui.new_child(egui::UiBuilder::new().max_rect(area));
                content.set_clip_rect(area.intersect(ui.clip_rect()));
                let outer = ui;
                let ui = &mut content;
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        // Usable width: without the vertical scroll bar, so a full-width row does not force the horizontal one.
                        let inner_width =
                            ui.available_width() - ui.spacing().scroll.allocated_width();
                        let scroll = egui::ScrollArea::vertical()
                            .id_salt(("dock-scroll", active as u8))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                // Anything that can wrap does so at the panel width.
                                ui.set_min_width(inner_width);
                                ui.set_max_width(inner_width);
                                match active {
                                    DockTab::Inspector => self.inspector_tab(ui),
                                    DockTab::Styles => self.styles_tab(ui),
                                    DockTab::Layout => self.layout_tab(ui),
                                    DockTab::Fx => self.fx_tab(ui),
                                    DockTab::Tools => self.tools_tab(ui),
                                    DockTab::Timecodes => self.timecodes_tab(ui),
                                    DockTab::Fonts => self.fonts_tab(ui),
                                    DockTab::Ocr => self.ocr_tab(ui),
                                    DockTab::Voice => self.voice_tab(ui),
                                    DockTab::Automation => self.automation_tab(ui),
                                    DockTab::Spectrum => self.spectrum_tab(ui),
                                }
                            });
                        // How much the content sticks out past the panel (0 when everything fits): tests keep it at 0.
                        self.dock_overflow
                            .insert(active, (scroll.content_size.x - inner_width).max(0.0));
                        paint_more_below(ui, &scroll, tokens.surface);
                    });
                outer.allocate_rect(area, egui::Sense::hover());
            });
        self.dock_rect = Some(response.response.rect);
        let width = response.response.rect.width();
        if (width - self.settings.settings().panels.edit_width).abs() > 1.0 {
            self.settings.settings_mut().panels.edit_width = width;
        }
    }

    /// Tab strip: icon and, on the active one, the name and the close button.
    fn dock_tab_strip(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let mut select: Option<DockTab> = None;
        let mut close: Option<DockTab> = None;
        egui::Frame::new()
            .fill(tokens.background)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                    // With few open tabs all of them carry text; only with many do they become icons.
                    let few = self.dock_prev.len() <= 2;
                    for index in 0..self.dock_prev.len() {
                        let tab = self.dock_prev[index];
                        let active = tab == self.dock_active;
                        let label = if active || few {
                            format!("{}  {}", tab.icon(), tab.title())
                        } else {
                            tab.icon().to_owned()
                        };
                        let text = egui::RichText::new(label).size(14.0).color(if active {
                            tokens.text
                        } else {
                            tokens.text_weak
                        });
                        let mut button = egui::Button::new(text)
                            .min_size(egui::vec2(32.0, 28.0))
                            .corner_radius(tokens.radius);
                        button = if active {
                            button
                                .fill(tokens.surface)
                                .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                        } else {
                            button
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(egui::Stroke::NONE)
                        };
                        let response = ui.add(button).on_hover_text(format!(
                            "{} — {}",
                            tab.title(),
                            tab.description()
                        ));
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Button,
                                true,
                                active,
                                tab.title(),
                            )
                        });
                        if response.clicked() {
                            select = Some(tab);
                        }
                        if response.middle_clicked() {
                            close = Some(tab);
                        }
                        if active {
                            let (rect, close_response) = ui
                                .allocate_exact_size(egui::vec2(22.0, 28.0), egui::Sense::click());
                            let color = if close_response.hovered() {
                                tokens.error
                            } else {
                                tokens.text_weak
                            };
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                icon::X,
                                egui::FontId::proportional(13.0),
                                color,
                            );
                            if close_response
                                .on_hover_text(t!("Cerrar herramienta"))
                                .clicked()
                            {
                                close = Some(tab);
                            }
                        }
                    }
                    // Hides the whole panel (the tools stay open for when it comes back).
                    let room = ui.available_size_before_wrap().x;
                    if room >= 26.0 {
                        ui.add_space((room - 26.0).max(0.0));
                    }
                    self.area_hide_button(ui, Area::Dock);
                });
            });
        if let Some(tab) = select {
            self.dock_active = tab;
        }
        if let Some(tab) = close {
            self.set_tab_open(tab, false);
        }
    }
}

/// Gradient on the bottom edge when the content continues below: it shows
/// that the panel can be scrolled (instead of looking cropped).
fn paint_more_below<R>(
    ui: &egui::Ui,
    scroll: &egui::scroll_area::ScrollAreaOutput<R>,
    fill: egui::Color32,
) {
    let view = scroll.inner_rect;
    let hidden = scroll.content_size.y - (scroll.state.offset.y + view.height());
    if hidden <= 2.0 {
        return;
    }
    // The fade covers the last rows almost completely before the arrow, so text never shows through it.
    let height = 40.0_f32.min(view.height() * 0.3);
    let top = view.bottom() - height;
    let with_alpha = |alpha: u8| egui::Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), alpha);
    let (left, right) = (view.left(), view.right());
    let rows = [(top, 0u8), (top + height * 0.4, 225u8), (top + height * 0.7, 255u8), (view.bottom(), 255u8)];
    let mut mesh = egui::Mesh::default();
    for (y, alpha) in rows {
        mesh.colored_vertex(egui::pos2(left, y), with_alpha(alpha));
        mesh.colored_vertex(egui::pos2(right, y), with_alpha(alpha));
    }
    for band in 0..(rows.len() as u32 - 1) {
        let i = band * 2;
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i, i + 3, i + 2);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    ui.painter().text(
        egui::pos2(view.center().x, view.bottom() - 8.0),
        egui::Align2::CENTER_CENTER,
        egui_phosphor::regular::CARET_DOWN,
        egui::FontId::proportional(14.0),
        theme::current(ui.ctx()).text_weak,
    );
}
