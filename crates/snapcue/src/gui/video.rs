//! Video area: frame with zoom toward the cursor and drag scrolling,
//! floating controls, labels (position and zoom) and the player mode at full
//! screen (no panels, with a controls bar that hides itself).

use super::*;
use crate::linetag::{self, Tag};
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

/// Text editing directly on the video (double click on the video).
pub(super) struct VideoEdit {
    pub id: u64,
    pub text: String,
    /// `true` until the first frame: requests focus for the field.
    pub focus: bool,
}

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 8.0;
/// Seconds the player controls stay visible after the mouse moves.
const PLAYER_CONTROLS_SECONDS: f64 = 2.5;

impl SnapCueApp {
    /// Draws the frame in `area` with the current zoom and scroll offset.
    ///
    /// - A mouse wheel (`Line`) zooms in and out, keeping the point under the cursor fixed;
    ///   Ctrl + wheel steps one frame and Shift + wheel pans horizontally when zoomed.
    /// - A trackpad (`Point`) scroll pans the zoomed image; a pinch zooms. Trackpad scrolling
    ///   never zooms.
    /// - With zoom > 100 %, drag to scroll (outside the visual tools' handles); double click
    ///   toggles the player mode.
    ///
    /// Returns the rectangle of the image and the interaction response.
    fn paint_video(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        source: VideoSource,
        bordered: bool,
    ) -> (egui::Rect, egui::Response) {
        let tokens = theme::current(ui.ctx());
        let width = self.frame_size[0].max(1) as f32;
        let height = self.frame_size[1].max(1) as f32;
        let fit = (area.width() / width).min(area.height() / height).max(0.01);
        let response = ui.interact(
            area,
            egui::Id::new("video-view"),
            egui::Sense::click_and_drag(),
        );

        // Wheel and trackpad, following the device: a wheel notch zooms, Ctrl + wheel steps a
        // frame, Shift + wheel pans horizontally, two fingers pan and a pinch zooms.
        if response.hovered() {
            let (zoom_delta, events, pointer, multitouch) = ui.input(|i| {
                (
                    i.zoom_delta(),
                    i.events.clone(),
                    i.pointer.hover_pos(),
                    i.multi_touch().is_some(),
                )
            });
            // A real pinch (`Event::Zoom` or multi-touch) zooms; Ctrl + wheel is handled below
            // as a frame step, so its residual egui zoom smoothing is ignored.
            let pinch = multitouch || events.iter().any(|event| matches!(event, egui::Event::Zoom(_)));
            if pinch && (zoom_delta - 1.0).abs() > 1e-4 {
                self.zoom_video_at(area, fit, zoom_delta, pointer);
            }
            for event in events {
                let egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } = event
                else {
                    continue;
                };
                match unit {
                    egui::MouseWheelUnit::Line => {
                        if modifiers.ctrl || modifiers.command {
                            if delta.y != 0.0 {
                                let step = if delta.y > 0.0 { -1 } else { 1 };
                                self.apply_transport(Transport::Step(step));
                            }
                        } else if modifiers.shift {
                            if self.video_zoom > 1.001 {
                                self.video_pan.x += delta.y;
                            }
                        } else if delta.y != 0.0 {
                            let factor = 1.15_f32.powf(delta.y);
                            self.zoom_video_at(area, fit, factor, pointer);
                        }
                    }
                    egui::MouseWheelUnit::Point => {
                        if self.video_zoom > 1.001 {
                            self.video_pan += delta;
                        }
                    }
                    egui::MouseWheelUnit::Page => {}
                }
            }
        }
        let scale = fit * self.video_zoom;
        let size = egui::vec2(width * scale, height * scale);
        // The image never moves away completely: if it fits, it is centered; otherwise the scroll is clamped.
        let limit = ((size - area.size()) * 0.5).max(egui::Vec2::ZERO);
        self.video_pan = egui::vec2(
            self.video_pan.x.clamp(-limit.x, limit.x),
            self.video_pan.y.clamp(-limit.y, limit.y),
        );
        let rect = egui::Rect::from_center_size(area.center() + self.video_pan, size);
        let painter = ui.painter_at(area);
        if bordered && self.video_zoom <= 1.001 {
            painter.rect_filled(
                rect.expand(1.0),
                egui::CornerRadius::same(3),
                tokens.border_strong,
            );
        }
        match source {
            VideoSource::Texture(texture_id) => {
                painter.image(
                    texture_id,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            VideoSource::Gpu => {
                // The shader paints only the visible part; the crop says which piece of the image it is.
                let visible = rect.intersect(area);
                if visible.width() > 0.0 && visible.height() > 0.0 {
                    let crop = [
                        (visible.left() - rect.left()) / rect.width(),
                        (visible.top() - rect.top()) / rect.height(),
                        visible.width() / rect.width(),
                        visible.height() / rect.height(),
                    ];
                    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(
                        visible,
                        crate::gpu_video::YuvCallback {
                            frame: self.yuv.clone(),
                            serial: self.yuv_serial,
                            crop,
                        },
                    ));
                }
                // Subtitles: transparent layer at screen size, in the same rectangle as the image.
                if let (Some(texture), Some((x, y, w, h, fw, fh))) =
                    (self.overlay_tex.as_ref(), self.overlay_geom)
                {
                    let sx = rect.width() / fw.max(1) as f32;
                    let sy = rect.height() / fh.max(1) as f32;
                    let target = egui::Rect::from_min_size(
                        egui::pos2(rect.left() + x as f32 * sx, rect.top() + y as f32 * sy),
                        egui::vec2(w as f32 * sx, h as f32 * sy),
                    );
                    painter.image(
                        texture.id(),
                        target,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
            }
        }
        if response.hovered() && self.video_zoom > 1.001 {
            ui.ctx().set_cursor_icon(if response.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        self.color_pick_overlay(ui, area, rect, &response);
        self.video_region_overlay(ui, area, rect);
        (rect, response)
    }

    /// Zoom by `factor`, keeping the point of the image under `pointer` (if any) in place.
    fn zoom_video_at(
        &mut self,
        area: egui::Rect,
        fit: f32,
        factor: f32,
        pointer: Option<egui::Pos2>,
    ) {
        let old_scale = fit * self.video_zoom;
        let new_zoom = (self.video_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let new_scale = fit * new_zoom;
        if let Some(pointer) = pointer {
            // Point of the image under the cursor (in video pixels): kept fixed.
            let center = area.center() + self.video_pan;
            let under = (pointer - center) / old_scale;
            let new_center = pointer - under * new_scale;
            self.video_pan = new_center - area.center();
        }
        self.video_zoom = new_zoom;
        self.settings.settings_mut().video_zoom = new_zoom;
    }

    /// Drag pan outside the visual handles: with a tool active the handles are checked first.
    pub(super) fn pan_video_on_drag(&mut self, view: &egui::Response) {
        if view.dragged()
            && self.video_zoom > 1.001
            && !self.video_region_armed()
            && !self.visual.is_grabbing()
            && !self.layout_tool.is_dragging()
        {
            self.video_pan += view.drag_delta();
        }
    }

    /// Changes the zoom (keeping the center) and saves it in the preferences.
    pub(super) fn zoom_video_to(&mut self, zoom: f32) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let ratio = zoom / self.video_zoom.max(0.01);
        self.video_pan *= ratio;
        self.video_zoom = zoom;
        self.settings.settings_mut().video_zoom = zoom;
        if zoom <= 1.001 {
            self.video_pan = egui::Vec2::ZERO;
        }
    }

    /// Floating button bar over the video: zoom, fit, 100 % and player mode.
    fn video_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        player: bool,
    ) -> Option<Command> {
        self.video_toolbar_at(ui, area, player, false)
    }

    /// Floating pill for a narrow video: full screen and fit, nothing that would cover the picture.
    fn video_toolbar_mini(&mut self, ui: &mut egui::Ui, area: egui::Rect) -> Option<Command> {
        let tokens = theme::current(ui.ctx());
        let mut command = None;
        let width = 78.0;
        let rect = egui::Rect::from_min_size(
            egui::pos2(area.right() - width - 6.0, area.top() + 6.0),
            egui::vec2(width, 32.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        egui::Frame::new()
            .fill(egui::Color32::from_black_alpha(165))
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(4, 2))
            .show(&mut child, |ui| {
                ui.visuals_mut().override_text_color = Some(egui::Color32::from_gray(235));
                ui.spacing_mut().item_spacing.x = 2.0;
                if widgets::icon_button(
                    ui,
                    icon::CORNERS_OUT,
                    t!("Modo reproductor a pantalla completa"),
                    Some(&self.shortcuts.label(Command::VideoPlayer)),
                    true,
                )
                .clicked()
                {
                    command = Some(Command::VideoPlayer);
                }
                if widgets::icon_button(ui, icon::ARROWS_IN, t!("Ajustar a la ventana"), Some("Ctrl+0"), true).clicked() {
                    command = Some(Command::VideoZoomFit);
                }
            });
        command
    }

    /// Compact zoom for the single bar in narrow panels: − % + and a «⋯» menu with the rest.
    fn video_toolbar_compact(&mut self, ui: &mut egui::Ui, area: egui::Rect) -> Option<Command> {
        let tokens = theme::current(ui.ctx());
        let mut command = None;
        let width = 208.0;
        let rect = egui::Rect::from_min_size(
            egui::pos2(area.right() - width - 2.0, area.top() + 2.0),
            egui::vec2(width, 32.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 2.0;
        // Full screen keeps its own button however narrow the video is: it is the way to see it big.
        if widgets::icon_button(
            &mut child,
            icon::CORNERS_OUT,
            t!("Modo reproductor a pantalla completa"),
            Some(&self.shortcuts.label(Command::VideoPlayer)),
            true,
        )
        .clicked()
        {
            command = Some(Command::VideoPlayer);
        }
        child.menu_button(icon::DOTS_THREE, |ui| {
            for (label, cmd) in [
                (t!("Ajustar a la ventana"), Command::VideoZoomFit),
                (t!("Tamaño real (100 %)"), Command::VideoZoomActual),
                (
                    t!("Ocultar herramientas visuales"),
                    Command::VideoLayoutTool,
                ),
            ] {
                if ui.button(label).clicked() {
                    command = Some(cmd);
                    ui.close();
                }
            }
        });
        if widgets::icon_button(
            &mut child,
            icon::MAGNIFYING_GLASS_PLUS,
            t!("Ampliar el vídeo (o rueda del ratón)"),
            Some("Ctrl+="),
            true,
        )
        .clicked()
        {
            command = Some(Command::VideoZoomIn);
        }
        child.label(
            egui::RichText::new(format!("{:.0} %", self.video_zoom * 100.0))
                .monospace()
                .size(12.0)
                .color(tokens.text),
        );
        if widgets::icon_button(
            &mut child,
            icon::MAGNIFYING_GLASS_MINUS,
            t!("Reducir el vídeo"),
            Some("Ctrl+-"),
            true,
        )
        .clicked()
        {
            command = Some(Command::VideoZoomOut);
        }
        command
    }

    /// Zoom buttons. `inline`: they go inside the top bar (no own background, not over the image).
    fn video_toolbar_at(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        player: bool,
        inline: bool,
    ) -> Option<Command> {
        let tokens = theme::current(ui.ctx());
        let mut command = None;
        let width = if player { 262.0 } else { 340.0 };
        let rect = if inline {
            egui::Rect::from_min_size(
                egui::pos2(area.right() - width - 2.0, area.top() + 2.0),
                egui::vec2(width, 32.0),
            )
        } else {
            egui::Rect::from_min_size(
                egui::pos2(area.right() - width - 10.0, area.top() + 8.0),
                egui::vec2(width, 32.0),
            )
        };
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        egui::Frame::new()
            .fill(if inline { egui::Color32::TRANSPARENT } else { egui::Color32::from_black_alpha(165) })
            .stroke(if inline { egui::Stroke::NONE } else { egui::Stroke::new(1.0_f32, tokens.border) })
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(4, 2))
            .show(&mut child, |ui| {
                // The floating pill is always dark: the icons are light even with the light theme.
                if !inline {
                    ui.visuals_mut().override_text_color = Some(egui::Color32::from_gray(235));
                }
                ui.spacing_mut().item_spacing.x = 2.0;
                let (glyph, tip) = if player {
                    (icon::CORNERS_IN, t!("Salir del modo reproductor"))
                } else {
                    (icon::CORNERS_OUT, t!("Modo reproductor a pantalla completa"))
                };
                if widgets::icon_button(ui, glyph, tip, Some(&self.shortcuts.label(Command::VideoPlayer)), true).clicked() {
                    command = Some(Command::VideoPlayer);
                }
                if widgets::icon_button(ui, icon::MAGNIFYING_GLASS_PLUS, t!("Ampliar el vídeo (o rueda del ratón)"), Some("Ctrl+="), true).clicked() {
                    command = Some(Command::VideoZoomIn);
                }
                ui.label(
                    egui::RichText::new(format!("{:.0} %", self.video_zoom * 100.0))
                        .monospace()
                        .size(12.0)
                        .color(if inline { tokens.text } else { egui::Color32::WHITE }),
                );
                if widgets::icon_button(ui, icon::MAGNIFYING_GLASS_MINUS, t!("Reducir el vídeo"), Some("Ctrl+-"), true).clicked() {
                    command = Some(Command::VideoZoomOut);
                }
                if widgets::icon_button(ui, icon::ARROWS_IN, t!("Ajustar a la ventana"), Some("Ctrl+0"), true).clicked() {
                    command = Some(Command::VideoZoomFit);
                }
                if !player
                    && widgets::icon_button(ui, icon::MAGNIFYING_GLASS, t!("Tamaño real (100 % de los píxeles del vídeo)"), None, true).clicked()
                {
                    command = Some(Command::VideoZoomActual);
                }
                if !player
                    && widgets::icon_toggle(
                        ui,
                        icon::CROSSHAIR,
                        t!("Mover subtítulos sobre el vídeo (arrastra el punto de anclaje; actúa en todas las líneas seleccionadas)"),
                        Some("Alt+L"),
                        self.visual_tool,
                    )
                    .clicked()
                {
                    command = Some(Command::VideoLayoutTool);
                }
            });
        command
    }

    /// The F11 that entered during startup is still echoing through the event loop.
    pub(super) fn player_exit_blocked(&self, ctx: &egui::Context) -> bool {
        let now = ctx.input(|input| input.time);
        self.swallow_f11_until > 0.0 && now <= self.swallow_f11_until
    }

    /// Enters or leaves the player mode (full screen, video and controls only).
    ///
    /// F11 before a video is open used to be ignored. During startup, and while a video
    /// is still opening, the request is queued and applied by `pump_early_chrome`.
    pub(super) fn set_player_mode(&mut self, ctx: &egui::Context, on: bool) {
        if !on {
            // Escape, a second shortcut and the player screen all arrive here.
            // The press that entered during startup must not take the window back
            // out before the user has asked a second time.
            if self.player_exit_blocked(ctx) {
                if std::env::var_os("SNAPCUE_TRACE_WINDOW").is_some() {
                    crate::gui::trace_window("player exit blocked");
                }
                return;
            }
            self.pending_player = false;
            if !self.player_mode {
                return;
            }
            self.player_mode = false;
            self.player_active_until = 0.0;
            return;
        }
        // Fullscreen before the first show stalls the hidden window: it stops
        // receiving frames, so the show never happens. Queue until it is visible.
        // The harness has no native window, so it must still be able to enter.
        #[cfg(all(windows, not(test)))]
        if !self.chrome.revealed() {
            self.pending_player = true;
            return;
        }
        if self.core.video.is_none() {
            let now = ctx.input(|input| input.time);
            let within_grace = self.early_chrome_until == 0.0 || now <= self.early_chrome_until;
            if !self.chrome.revealed() || self.core.is_opening() || within_grace {
                self.pending_player = true;
                return;
            }
            self.pending_player = false;
            self.core.say(
                StatusKind::Info,
                t!("Abre un vídeo para usar el modo reproductor"),
            );
            return;
        }
        self.pending_player = false;
        if self.player_mode {
            return;
        }
        self.player_mode = true;
        self.player_active_until = 0.0;
        // The native window is updated by `sync_window_chrome` at the end of the frame.
        // A one-shot `Fullscreen` here is what Windows drops the first time.
        self.core.say(
            StatusKind::Info,
            t!("Modo reproductor: Esc o F11 para salir"),
        );
    }

    pub(super) fn video_area(&mut self, ctx: &egui::Context) {
        let tokens = theme::current(ctx);
        let frame = egui::Frame::new()
            .fill(tokens.background)
            .inner_margin(egui::Margin::same(12));
        if !self.settings.settings().panels.video {
            // Only reached with the subtitle list hidden as well (otherwise the list takes the centre).
            self.video_rect = None;
            let mut show: Option<Area> = None;
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.3).max(12.0));
                    ui.label(egui::RichText::new(t!("Vídeo y lista de diálogos ocultos")).color(tokens.text_weak));
                    ui.add_space(theme::space::MD);
                    for area in [Area::Video, Area::Subtitles] {
                        let label = tf!(
                            "{icon}  Mostrar: {area} ({shortcut})",
                            icon = area.icon(),
                            area = area.title(),
                            shortcut = self.shortcuts.label(area.command())
                        );
                        if ui.button(label).clicked() {
                            show = Some(area);
                        }
                    }
                });
            });
            if let Some(area) = show {
                self.set_area_visible(area, true);
            }
            return;
        }
        let mut command: Option<Command> = None;
        let mut open_video = false;
        let mut start_edit = false;
        let mut click_at: Option<(egui::Pos2, egui::Rect)> = None;
        let mut save_capture = false;
        let mut copy_capture = false;
        let response = egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let Some(source) = self.video_source() else {
                let loading = self.core.is_opening();
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.25).max(24.0));
                    if loading {
                        crate::brand::loader(ui, 84.0);
                        ui.add_space(theme::space::MD);
                        ui.label(egui::RichText::new(t!("Abriendo el vídeo…")).size(16.0).strong());
                        if let Some(percent) = self.core.opening_percent() {
                            ui.add_space(theme::space::SM);
                            // Own bar: egui's does not draw the background with the dark theme.
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(280.0, 14.0), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 7.0, tokens.surface_high);
                            ui.painter()
                                .rect_stroke(rect, 7.0, egui::Stroke::new(1.0_f32, tokens.border), egui::StrokeKind::Inside);
                            let filled = egui::Rect::from_min_size(
                                rect.min,
                                egui::vec2((rect.width() * percent as f32 / 100.0).max(14.0), rect.height()),
                            );
                            ui.painter().rect_filled(filled, 7.0, tokens.accent);
                            ui.label(egui::RichText::new(tf!("Indexando {percent} %", percent = percent)).size(12.5));
                        }
                        if let Some(progress) = self.core.opening_progress() {
                            ui.label(egui::RichText::new(progress).color(tokens.text_weak));
                        }
                        ui.add_space(theme::space::SM);
                        ui.label(
                            egui::RichText::new(
                                t!("Los vídeos largos se indexan una sola vez; la próxima vez abrirán al instante."),
                            )
                            .size(12.0)
                            .color(tokens.text_weak),
                        );
                    } else {
                        widgets::empty_state(
                            ui,
                            icon::FILM_STRIP,
                            t!("Sin vídeo"),
                            t!("Abre un vídeo para ver los subtítulos sobre la imagen.\nTambién puedes arrastrarlo a la ventana."),
                        );
                        ui.add_space(theme::space::LG);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() / 2.0 - 150.0).max(0.0));
                            if widgets::primary_button(ui, &tf!("{icon}  Abrir vídeo", icon = icon::FILM_STRIP)).clicked() {
                                open_video = true;
                            }
                            if ui
                                .add(egui::Button::new(tf!("{icon}  Abrir subtítulos", icon = icon::FOLDER_OPEN)).min_size(egui::vec2(0.0, 28.0)))
                                .clicked()
                            {
                                command = Some(Command::SubtitleOpen);
                            }
                        });
                    }
                });
                return;
            };
            let full = ui.available_rect_before_wrap();
            // With the visual tools active, a bar above the video (not over the image)
            // holds the tools and the zoom: nothing covers the frame.
            let strip = self.layout_tool_active();
            // A single one-row bar. Depending on the width: everything (≥ 720), compact zoom with a «⋯» menu (≥ 540)
            // or a drop-down tool selector + compact zoom.
            let tier = if full.width() >= 720.0 { 0 } else if full.width() >= 540.0 { 1 } else { 2 };
            let bar_height = 38.0;
            let area = if strip {
                egui::Rect::from_min_max(egui::pos2(full.left(), full.top() + bar_height + 4.0), full.max)
            } else {
                full
            };
            if strip {
                let bar = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), bar_height));
                ui.painter().rect_filled(bar, tokens.radius, tokens.surface);
                ui.painter().rect_stroke(bar, tokens.radius, egui::Stroke::new(1.0_f32, tokens.border), egui::StrokeKind::Inside);
                self.visual_toolbar_inline(ui, bar, tier == 2);
                let zoom_command = if tier == 0 {
                    self.video_toolbar_at(ui, bar, false, true)
                } else {
                    self.video_toolbar_compact(ui, bar)
                };
                if let Some(zoom_command) = zoom_command {
                    command = Some(zoom_command);
                }
            }
            let (frame_rect, view) = self.paint_video(ui, area, source, true);
            let (save, copy) = self.video_screenshot_menu(&view);
            save_capture |= save;
            copy_capture |= copy;
            if view.double_clicked() {
                let moved = self.layout_tool_active()
                    && !self.layout_targets_pub().is_empty()
                    && view
                        .interact_pointer_pos()
                        .is_some_and(|point| self.move_targets_to_screen_point(point, frame_rect));
                if !moved {
                    start_edit = true;
                    click_at = view.interact_pointer_pos().map(|p| (p, frame_rect));
                }
            }
            self.video_overlays(ui, area, frame_rect);
            self.visual_tools(ui, area, frame_rect, &view);
            self.pan_video_on_drag(&view);
            self.video_edit_overlay(ui, area, frame_rect);
            if !strip {
                // The pill sits on the picture's corner, not on the panel's: with a letterboxed picture it would
                // otherwise hang over the empty margin. A picture too narrow for the pill keeps the panel anchor.
                let anchor = if frame_rect.width() >= 360.0 { frame_rect.intersect(area) } else { area };
                // A narrow video gets a small pill (full screen and fit) instead of a bar wider than the picture.
                let toolbar_command = if anchor.width() >= 380.0 {
                    self.video_toolbar(ui, anchor, false)
                } else {
                    self.video_toolbar_mini(ui, anchor)
                };
                if let Some(toolbar_command) = toolbar_command {
                    command = Some(toolbar_command);
                }
            }
        });
        self.video_rect = Some(response.response.rect);
        if save_capture {
            self.save_video_screenshot();
        }
        if copy_capture {
            self.copy_video_screenshot();
        }
        if start_edit {
            self.begin_video_edit_at(click_at);
        }
        if open_video {
            self.action_open_video(ctx);
        }
        if let Some(command) = command {
            self.run_command(command, ctx);
        }
    }

    /// Current frame as RGBA at its own resolution, with the subtitles burned in. In the CPU
    /// path `current_rgba_frame` already comes blended; on the GPU the subtitle layer is
    /// composited here (the decode itself is never repeated).
    fn screenshot_frame(&self) -> Result<(u32, u32, Vec<u8>), String> {
        let frame = self
            .current_rgba_frame()
            .ok_or_else(|| t!("No hay fotograma para capturar").to_owned())?;
        let width = frame.width;
        let height = frame.height;
        if width == 0 || height == 0 {
            return Err(t!("No hay fotograma para capturar").to_owned());
        }
        let row = width as usize * 4;
        let mut rgba = Vec::with_capacity(row * height as usize);
        if frame.stride == row {
            rgba.extend_from_slice(&frame.rgba[..row * height as usize]);
        } else {
            for y in 0..height as usize {
                let start = y * frame.stride;
                rgba.extend_from_slice(&frame.rgba[start..start + row]);
            }
        }
        if matches!(self.video_source(), Some(VideoSource::Gpu)) {
            if let Some(overlay) = self.overlay_image.as_ref() {
                composite_overlay(&mut rgba, width, height, overlay);
            }
        }
        Ok((width, height, rgba))
    }

    /// Saves the current frame (subtitles included) as a PNG in `path`.
    pub(super) fn capture_frame_png(&self, path: &Path) -> Result<(), String> {
        let (width, height, rgba) = self.screenshot_frame()?;
        let buffer = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| t!("búfer de imagen inválido").to_owned())?;
        buffer
            .save_with_format(path, image::ImageFormat::Png)
            .map_err(|e| tf!("no se pudo escribir el PNG: {e}", e = e))
    }

    /// Default screenshot name: `<video stem>_<hh-mm-ss.cc>.png`.
    fn screenshot_default_name(&self) -> String {
        let stem = self
            .core
            .video
            .as_ref()
            .and_then(|video| video.info().path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "captura".to_owned());
        let centiseconds = self
            .core
            .video
            .as_ref()
            .map(|video| video.position().0.max(0) / 10_000)
            .unwrap_or(0);
        let hours = centiseconds / 360_000;
        let minutes = (centiseconds / 6_000) % 60;
        let seconds = (centiseconds / 100) % 60;
        let fraction = centiseconds % 100;
        format!("{stem}_{hours:02}-{minutes:02}-{seconds:02}.{fraction:02}.png")
    }

    /// File dialog + [`Self::capture_frame_png`], with a status message.
    pub(super) fn save_video_screenshot(&mut self) {
        #[cfg(test)]
        if self.trap_dialogs {
            return;
        }
        let mut dialog = rfd::FileDialog::new()
            .set_title(t!("Guardar captura del vídeo"))
            .add_filter("PNG", &["png"])
            .set_file_name(self.screenshot_default_name());
        if let Some(dir) = self.settings.settings().last_dir.clone() {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        match self.capture_frame_png(&path) {
            Ok(()) => self.core.say(
                StatusKind::Success,
                tf!("Captura guardada: {path}", path = path.display()),
            ),
            Err(error) => self.core.say(
                StatusKind::Error,
                tf!("No se pudo guardar la captura: {error}", error = error),
            ),
        }
    }

    /// Current frame (subtitles included) to the system clipboard.
    pub(super) fn copy_video_screenshot(&mut self) {
        let result = self.screenshot_frame().and_then(|(width, height, rgba)| {
            let mut clipboard = arboard::Clipboard::new()
                .map_err(|e| tf!("portapapeles: {e}", e = e))?;
            clipboard
                .set_image(arboard::ImageData {
                    width: width as usize,
                    height: height as usize,
                    bytes: std::borrow::Cow::Borrowed(&rgba),
                })
                .map_err(|e| tf!("portapapeles: {e}", e = e))
        });
        match result {
            Ok(()) => self.core.say(
                StatusKind::Success,
                t!("Captura copiada al portapapeles"),
            ),
            Err(error) => self.core.say(
                StatusKind::Error,
                tf!("No se pudo copiar la captura: {error}", error = error),
            ),
        }
    }

    /// Right-click menu on the video image: save or copy the current frame.
    fn video_screenshot_menu(&self, view: &egui::Response) -> (bool, bool) {
        let mut save = false;
        let mut copy = false;
        view.context_menu(|ui| {
            if ui.button(t!("Guardar captura…")).clicked() {
                save = true;
                ui.close();
            }
            if ui.button(t!("Copiar captura al portapapeles")).clicked() {
                copy = true;
                ui.close();
            }
        });
        (save, copy)
    }

    /// Double click on the video: opens the text editor of the subtitle shown now (the line
    /// active if it is on screen; otherwise the first visible one). Pauses playback.
    pub(super) fn begin_video_edit(&mut self) {
        self.begin_video_edit_at(None);
    }

    /// Like [`Self::begin_video_edit`], but with the pressed point `(position, rectangle of the
    /// frame)`: the subtitle under the pointer (or the nearest one) is edited, not the one that
    /// was selected in the table.
    pub(super) fn begin_video_edit_at(&mut self, click: Option<(egui::Pos2, egui::Rect)>) {
        let Some(position) = self.core.video.as_ref().map(|v| v.position()) else {
            return;
        };
        let (resx, resy) = self.script_resolution_f32();
        let pick = self.core.document().and_then(|d| {
            let visible: Vec<&snapcue_contracts::SubtitleLine> = d
                .lines
                .iter()
                .filter(|l| !l.comment && l.start.0 <= position.0 && position.0 < l.end.0)
                .collect();
            let active = self.core.selection.active;
            let by_click = click.and_then(|(point, frame)| {
                // Pressed point in script coordinates.
                let x = (point.x - frame.left()) / frame.width().max(1.0) * resx;
                let y = (point.y - frame.top()) / frame.height().max(1.0) * resy;
                self.line_under_point(&visible, (x, y), (resx, resy))
            });
            by_click
                .or_else(|| visible.iter().find(|l| Some(l.id) == active).map(|l| l.id))
                .or_else(|| visible.first().map(|l| l.id))
                .and_then(|id| visible.iter().find(|l| l.id == id))
                .map(|l| (l.id, l.text.clone()))
        });
        let Some((id, text)) = pick else {
            self.core.say(
                StatusKind::Info,
                t!("No hay ningún subtítulo en esta posición del vídeo"),
            );
            return;
        };
        if self.core.video.as_ref().is_some_and(|v| v.is_playing()) {
            self.apply_transport(Transport::Toggle);
        }
        self.core.selection.select(id, false);
        self.video_edit = Some(VideoEdit {
            id,
            text,
            focus: true,
        });
    }

    /// Approximate rectangle (script coordinates) that a line occupies on screen: it starts from
    /// its anchor (`\pos` or alignment and margins) and estimates the size from the font and the text.
    pub(super) fn line_script_rect(
        &self,
        line: &snapcue_contracts::SubtitleLine,
        resolution: (f32, f32),
    ) -> (f32, f32, f32, f32) {
        let style = self.style_for(&line.style);
        let (ax, ay) = self.anchor_of(line);
        let alignment = linetag::read(&line.text, Tag::An)
            .map(|v| v as i32)
            .or_else(|| style.as_ref().map(|s| s.alignment as i32))
            .unwrap_or(2)
            .clamp(1, 9);
        let size = linetag::read(&line.text, Tag::Fs)
            .or_else(|| style.as_ref().map(|s| s.size))
            .unwrap_or(40.0)
            .max(6.0);
        let scale_x = linetag::read(&line.text, Tag::Fscx)
            .or_else(|| style.as_ref().map(|s| s.scale_x))
            .unwrap_or(100.0)
            / 100.0;
        // Visible text: without `{…}` blocks; `\N` breaks the line.
        let mut visible = String::new();
        let mut depth = 0;
        for ch in line.text.chars() {
            match ch {
                '{' => depth += 1,
                '}' if depth > 0 => depth -= 1,
                _ if depth == 0 => visible.push(ch),
                _ => {}
            }
        }
        let rows: Vec<&str> = visible
            .split("\\N")
            .flat_map(|part| part.split("\\n"))
            .collect();
        let widest = rows
            .iter()
            .map(|row| {
                row.chars()
                    .map(|c| if c.is_ascii() { 0.52 } else { 1.0 })
                    .sum::<f32>()
            })
            .fold(0.0_f32, f32::max);
        let width = (widest * size * scale_x).clamp(size, resolution.0);
        let height = rows.len().max(1) as f32 * size * 1.2;
        let left = match (alignment - 1) % 3 {
            0 => ax,
            2 => ax - width,
            _ => ax - width / 2.0,
        };
        let top = match (alignment - 1) / 3 {
            0 => ay - height,
            2 => ay,
            _ => ay - height / 2.0,
        };
        (left, top, left + width, top + height)
    }

    /// Of the visible lines, the one under the point (script coordinates); if none does
    /// contain it, the nearest one as long as it is reasonably close. On a tie, the one on the
    /// upper layer (the one shown on top) wins.
    pub(super) fn line_under_point(
        &self,
        visible: &[&snapcue_contracts::SubtitleLine],
        point: (f32, f32),
        resolution: (f32, f32),
    ) -> Option<u64> {
        let slack = resolution.1 * 0.03;
        let mut best: Option<(f32, i32, u64)> = None; // (distancia, -capa, id)
        for line in visible {
            let (l, t, r, b) = self.line_script_rect(line, resolution);
            let dx = (l - slack - point.0).max(0.0).max(point.0 - (r + slack));
            let dy = (t - slack - point.1).max(0.0).max(point.1 - (b + slack));
            let distance = dx.hypot(dy);
            let key = (distance, -line.layer, line.id);
            if best.is_none_or(|current| (key.0, key.1) < (current.0, current.1)) {
                best = Some(key);
            }
        }
        // Far from all text (more than ~15 % of the height): none is chosen by proximity.
        best.filter(|(distance, _, _)| *distance <= resolution.1 * 0.15)
            .map(|(_, _, id)| id)
    }

    /// Floating text editor over the video: Enter applies, Shift+Enter inserts `\N`, Esc cancels.
    fn video_edit_overlay(&mut self, ui: &mut egui::Ui, area: egui::Rect, frame: egui::Rect) {
        let Some(mut edit) = self.video_edit.take() else {
            return;
        };
        let tokens = theme::current(ui.ctx());
        let number = self
            .core
            .document()
            .and_then(|d| d.lines.iter().position(|l| l.id == edit.id))
            .map(|i| i + 1)
            .unwrap_or(0);
        let width = (frame.width() * 0.8)
            .clamp(280.0, 900.0)
            .min(area.width() - 24.0);
        let pos = egui::pos2(
            frame.center().x - width / 2.0,
            (frame.bottom() - 170.0).max(area.top() + 56.0),
        );
        let text_id = super::edit_area::video_text_id();
        if edit.focus {
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), text_id) {
                state.clear_undoer();
                state.store(ui.ctx(), text_id);
            }
        } else if ui.memory(|m| m.has_focus(text_id)) {
            let step = ui.input_mut(|i| {
                let ctrl = egui::Modifiers::COMMAND;
                if i.consume_key(ctrl | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(ctrl, egui::Key::Y) {
                    Some(true)
                } else if i.consume_key(ctrl, egui::Key::Z) {
                    Some(false)
                } else {
                    None
                }
            });
            if let Some(text) = step.and_then(|redo| super::edit_area::text_step(ui.ctx(), text_id, &edit.text, redo)) {
                edit.text = text;
                super::edit_area::ass_line_breaks(ui.ctx(), text_id, &mut edit.text);
            }
        }
        let enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let shift_enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter));
        let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if shift_enter {
            let range = egui::TextEdit::load_state(ui.ctx(), text_id)
                .and_then(|s| s.cursor.char_range())
                .map(|r| (r.primary.index, r.secondary.index))
                .unwrap_or_else(|| {
                    let end = edit.text.chars().count();
                    (end, end)
                });
            let (text, cursor) = super::edit_panel::apply_tag(&edit.text, range, "\\N", "");
            edit.text = text;
            let mut state = egui::TextEdit::load_state(ui.ctx(), text_id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(cursor),
                )));
            state.store(ui.ctx(), text_id);
        }
        let mut lost_focus = false;
        egui::Area::new(egui::Id::new("video-edit-area"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::from_black_alpha(225))
                    .stroke(egui::Stroke::new(1.5_f32, tokens.accent))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        ui.label(
                            egui::RichText::new(tf!("Línea {number} · Enter aplica · Mayús+Enter salto de línea · Esc cancela", number = number))
                                .size(11.5)
                                .color(tokens.text_weak),
                        );
                        let response = ui.add(
                            egui::TextEdit::multiline(&mut edit.text)
                                .id(text_id)
                                .desired_rows(2)
                                .desired_width(f32::INFINITY)
                                .font(egui::FontId::proportional(18.0)),
                        );
                        if response.changed() {
                            super::edit_area::ass_line_breaks(ui.ctx(), text_id, &mut edit.text);
                        }
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, t!("Texto del subtítulo en el vídeo"))
                        });
                        if edit.focus {
                            response.request_focus();
                            edit.focus = false;
                        } else if response.lost_focus() {
                            lost_focus = true;
                        }
                    });
            });
        if escape {
            self.core.clear_preview();
            ui.ctx().memory_mut(|memory| memory.surrender_focus(text_id));
            return; // cancels: the draft is not saved
        }
        // Live preview: the text you type is already visible in the video.
        if !enter && !lost_focus {
            let draft = self
                .core
                .document()
                .and_then(|d| d.lines.iter().find(|l| l.id == edit.id))
                .map(|l| snapcue_contracts::SubtitleLine {
                    text: edit.text.clone(),
                    ..l.clone()
                });
            if let Some(draft) = draft {
                let current = self
                    .core
                    .document()
                    .and_then(|d| d.lines.iter().find(|l| l.id == edit.id))
                    .map(|l| l.text.clone());
                if current.as_deref() != Some(edit.text.as_str()) {
                    let signature = format!("v{}|{}", edit.id, edit.text);
                    if self.preview_sig.as_deref() != Some(signature.as_str()) {
                        self.preview_sig = Some(signature);
                        self.core.preview_line(&draft);
                    }
                } else if self.preview_sig.take().is_some() {
                    self.core.clear_preview();
                    ui.ctx().request_repaint();
                }
            }
        }
        if enter || lost_focus {
            self.preview_sig = None;
            self.core.clear_preview();
            if self.core.document().is_some_and(|d| d.lines.iter().any(|l| l.id == edit.id && l.text != edit.text)) {
                self.core.update_text(edit.id, edit.text.clone());
            }
            if Some(edit.id) == self.core.selection.active {
                self.text_buf = edit.text;
            }
            // Leave the box so the next Ctrl+Z undoes the document.
            ui.ctx().memory_mut(|memory| memory.surrender_focus(text_id));
            return;
        }
        self.video_edit = Some(edit);
    }

    /// Labels over the image: current time and, if enabled, safe-area guides.
    fn video_overlays(&mut self, ui: &mut egui::Ui, area: egui::Rect, frame_rect: egui::Rect) {
        let painter = ui.painter_at(area);
        let chip = |text: String, anchor: egui::Align2, pos: egui::Pos2| {
            let galley =
                painter.layout_no_wrap(text, egui::FontId::monospace(12.0), egui::Color32::WHITE);
            let size = galley.size() + egui::vec2(14.0, 6.0);
            let rect = anchor.anchor_size(pos, size);
            painter.rect_filled(
                rect,
                egui::CornerRadius::same(5),
                egui::Color32::from_black_alpha(150),
            );
            painter.galley(
                rect.min + egui::vec2(7.0, 3.0),
                galley,
                egui::Color32::WHITE,
            );
        };
        let visible = frame_rect.intersect(area);
        if let Some(video) = self.core.video.as_ref() {
            chip(
                video.position().ass(),
                egui::Align2::LEFT_TOP,
                visible.left_top() + egui::vec2(8.0, 8.0),
            );
        }
        if let Some(label) = self.core.hdr_badge() {
            chip(
                label.to_owned(),
                egui::Align2::RIGHT_TOP,
                visible.right_top() + egui::vec2(-8.0, 8.0),
            );
        }
        // Safe-area guides (action 90 %, title 80 %) over the image (View menu).
        if self.settings.settings().safe_zone && self.core.video.is_some() {
            let guide = egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(110));
            for scale in [0.9_f32, 0.8_f32] {
                let guide_rect =
                    egui::Rect::from_center_size(frame_rect.center(), frame_rect.size() * scale);
                painter.rect_stroke(
                    guide_rect,
                    egui::CornerRadius::ZERO,
                    guide,
                    egui::StrokeKind::Inside,
                );
            }
            let label = painter.layout_no_wrap(
                t!("Zona segura · acción 90 % · título 80 % · Alt para mover sin ajuste").to_owned(),
                egui::FontId::proportional(11.0),
                egui::Color32::from_white_alpha(225),
            );
            painter.galley(
                egui::pos2(
                    frame_rect.center().x - label.size().x / 2.0,
                    frame_rect.bottom() - label.size().y - 3.0,
                ),
                label,
                egui::Color32::from_white_alpha(225),
            );
        }
    }

    /// Full-screen player: only the video and a controls bar that
    /// hides after a few seconds without mouse movement (always visible when paused).
    pub(super) fn player_screen(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.set_player_mode(ctx, false);
            return;
        }
        let now = ctx.input(|i| i.time);
        let pointer_moved =
            ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_pressed());
        if pointer_moved {
            self.player_active_until = now + PLAYER_CONTROLS_SECONDS;
        }
        let playing = self.core.video.as_ref().is_some_and(|v| v.is_playing());
        let controls = !playing || now < self.player_active_until;
        if !controls {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else {
            super::repaint_in(ctx, Duration::from_millis(250));
        }

        let mut command: Option<Command> = None;
        let mut transport: Option<Transport> = None;
        let mut save_capture = false;
        let mut copy_capture = false;
        let panel = egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::BLACK)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| {
                let area = ui.max_rect();
                let Some(source) = self.video_source() else {
                    return;
                };
                let (_rect, view) = self.paint_video(ui, area, source, false);
                let (save, copy) = self.video_screenshot_menu(&view);
                save_capture |= save;
                copy_capture |= copy;
                self.pan_video_on_drag(&view);
                if view.double_clicked() {
                    command = Some(Command::VideoPlayer);
                } else if view.clicked() {
                    transport = Some(Transport::Toggle);
                }
                if controls {
                    if let Some(c) = self.video_toolbar(ui, area, true) {
                        command = Some(c);
                    }
                    if let Some(t) = self.player_bar(ui, area) {
                        transport = Some(t);
                    }
                }
            });
        self.video_rect = Some(panel.response.rect);
        if save_capture {
            self.save_video_screenshot();
        }
        if copy_capture {
            self.copy_video_screenshot();
        }
        if let Some(transport) = transport {
            self.apply_transport(transport);
        }
        if let Some(command) = command {
            self.run_command(command, ctx);
        }
    }

    /// Bottom bar of the player: play/pause, position, volume and times.
    fn player_bar(&mut self, ui: &mut egui::Ui, area: egui::Rect) -> Option<Transport> {
        let tokens = theme::current(ui.ctx());
        let video = self.core.video.as_ref()?;
        let (duration, position, playing) =
            (video.duration(), video.position(), video.is_playing());
        let volume = self.core.volume;
        let mut out: Option<Transport> = None;
        let bar_width = (area.width() - 48.0).clamp(320.0, 1100.0);
        let rect = egui::Rect::from_center_size(
            egui::pos2(area.center().x, area.bottom() - 40.0),
            egui::vec2(bar_width, 48.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        egui::Frame::new()
            .fill(egui::Color32::from_black_alpha(175))
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .corner_radius(12)
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(&mut child, |ui| {
                ui.set_width(bar_width - 24.0);
                ui.visuals_mut().override_text_color = Some(egui::Color32::from_gray(235));
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::icon_button(ui, icon::CARET_LEFT, t!("Fotograma anterior"), None, true)
                    .clicked()
                {
                    out = Some(Transport::Step(-1));
                }
                let (glyph, tip) = if playing {
                    (icon::PAUSE, t!("Pausar"))
                } else {
                    (icon::PLAY, t!("Reproducir"))
                };
                if widgets::icon_button(
                    ui,
                    glyph,
                    tip,
                    Some(&self.shortcuts.label(Command::VideoPlay)),
                    true,
                )
                .clicked()
                {
                    out = Some(Transport::Toggle);
                }
                if widgets::icon_button(
                    ui,
                    icon::CARET_RIGHT,
                    t!("Fotograma siguiente"),
                    None,
                    true,
                )
                .clicked()
                {
                    out = Some(Transport::Step(1));
                }
                ui.label(
                    egui::RichText::new(position.ass())
                        .monospace()
                        .color(egui::Color32::WHITE),
                );
                let total = (duration.0 as f64 / 1e6).max(0.001);
                let mut seconds = (position.0 as f64 / 1e6).clamp(0.0, total);
                ui.spacing_mut().slider_width = (ui.available_width() - 190.0).max(80.0);
                let seek = ui.add(egui::Slider::new(&mut seconds, 0.0..=total).show_value(false));
                seek.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Slider,
                        true,
                        t!("Posición del vídeo"),
                    )
                });
                if seek.changed() {
                    out = Some(Transport::Seek(Time((seconds * 1e6) as i64)));
                }
                ui.label(
                    egui::RichText::new(format!("/ {}", duration.ass()))
                        .monospace()
                        .color(tokens.text_weak),
                );
                let mut volume_value = volume;
                ui.spacing_mut().slider_width = 80.0;
                if ui
                    .add(egui::Slider::new(&mut volume_value, 0.0..=1.0).show_value(false))
                    .on_hover_text(tf!("Volumen: {volume:.0} %", volume = volume * 100.0))
                    .changed()
                {
                    out = Some(Transport::Volume(volume_value));
                }
            });
        out
    }
}

/// Blends the premultiplied subtitle layer over an RGBA frame (scaled when the layer was
/// rendered at the preview size).
fn composite_overlay(dst: &mut [u8], width: u32, height: u32, overlay: &snapcue_contracts::OverlayImage) {
    let (ow, oh) = (overlay.width as usize, overlay.height as usize);
    let (fw, fh) = (overlay.frame_width.max(1), overlay.frame_height.max(1));
    if ow == 0 || oh == 0 || overlay.rgba.len() < ow * oh * 4 || dst.len() < width as usize * height as usize * 4 {
        return;
    }
    let sx = width as f32 / fw as f32;
    let sy = height as f32 / fh as f32;
    let left = (overlay.x as f32 * sx).round() as i64;
    let top = (overlay.y as f32 * sy).round() as i64;
    let target_w = ((overlay.width as f32 * sx).round() as i64).max(1);
    let target_h = ((overlay.height as f32 * sy).round() as i64).max(1);
    for ty in 0..target_h {
        let dy = top + ty;
        if dy < 0 || dy >= height as i64 {
            continue;
        }
        let source_y = ((ty as f64 * oh as f64 / target_h as f64) as usize).min(oh - 1);
        for tx in 0..target_w {
            let dx = left + tx;
            if dx < 0 || dx >= width as i64 {
                continue;
            }
            let source_x = ((tx as f64 * ow as f64 / target_w as f64) as usize).min(ow - 1);
            let source = (source_y * ow + source_x) * 4;
            let alpha = overlay.rgba[source + 3] as u32;
            if alpha == 0 {
                continue;
            }
            let target = (dy as usize * width as usize + dx as usize) * 4;
            let remainder = 255 - alpha;
            for channel in 0..3 {
                let blended = overlay.rgba[source + channel] as u32
                    + (dst[target + channel] as u32 * remainder + 127) / 255;
                dst[target + channel] = blended.min(255) as u8;
            }
            dst[target + 3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_limits_are_sane() {
        assert!(MIN_ZOOM < 1.0 && MAX_ZOOM > 1.0);
        assert!(PLAYER_CONTROLS_SECONDS > 1.0);
    }
}
