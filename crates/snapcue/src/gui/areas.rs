//! The main areas of the window (subtitle list, video, editing area, audio timeline and side panel). Each one can be
//! hidden and brought back from the toolbar, the View menu, a button on its own header or a shortcut (Alt+1…Alt+6).
//! While an area is hidden, a thin strip on the edge where it sat holds a tab with its name that brings it back.
//! Every divider can be dragged down to a small minimum.

use super::*;
use crate::{t, widgets};
use egui_phosphor::regular as icon;

/// Edge of the window (or of the centre) where the tab of a hidden area sits: the side the area occupied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Thickness of the strip that holds the tabs of hidden areas.
pub(super) const HIDDEN_STRIP: f32 = 24.0;

/// One tab of a hidden-area strip: the area's icon and name, turned to read downwards on a side strip. The click is
/// the caller's.
fn hidden_tab(ui: &mut egui::Ui, area: Area, edge: Edge, shortcut: &str) -> egui::Response {
    const PAD: f32 = 7.0;
    const GAP: f32 = 5.0;
    let tokens = theme::current(ui.ctx());
    let vertical = matches!(edge, Edge::Left | Edge::Right);
    let painter = ui.painter().clone();
    let glyph = painter.layout_no_wrap(area.icon().to_owned(), egui::FontId::proportional(14.0), egui::Color32::PLACEHOLDER);
    let name = painter.layout_no_wrap(area.title().to_owned(), egui::FontId::proportional(12.0), egui::Color32::PLACEHOLDER);
    let thickness = HIDDEN_STRIP - 4.0;
    let size = if vertical {
        egui::vec2(thickness, PAD + glyph.size().y + GAP + name.size().x + PAD)
    } else {
        egui::vec2(PAD + glyph.size().x + GAP + name.size().x + PAD, thickness)
    };
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let label = tf!("Mostrar de nuevo: {area}", area = area.title());
    let name_for_info = label.clone();
    response.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name_for_info.clone()));
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let fill = if hovered { tokens.surface_hover } else { tokens.surface_high };
        let colour = if hovered { tokens.text } else { tokens.text_weak };
        painter.rect_filled(rect, egui::CornerRadius::same(tokens.radius), fill);
        if vertical {
            let glyph_pos = egui::pos2(rect.center().x - glyph.size().x / 2.0, rect.top() + PAD);
            let name_top = glyph_pos.y + glyph.size().y + GAP;
            painter.galley(glyph_pos, glyph, colour);
            // A quarter turn clockwise around its top-left corner: it reads downwards with the tops of the letters
            // towards the right, so that corner goes half the line height right of the centre.
            let name_pos = egui::pos2(rect.center().x + name.size().y / 2.0, name_top);
            painter.add(egui::epaint::TextShape::new(name_pos, name, colour).with_angle(std::f32::consts::FRAC_PI_2));
        } else {
            let glyph_pos = egui::pos2(rect.left() + PAD, rect.center().y - glyph.size().y / 2.0);
            let name_pos = egui::pos2(glyph_pos.x + glyph.size().x + GAP, rect.center().y - name.size().y / 2.0);
            painter.galley(glyph_pos, glyph, colour);
            painter.galley(name_pos, name, colour);
        }
    }
    response.on_hover_text(widgets::hover_with_shortcut(&label, Some(shortcut)))
}

/// One of the areas the user can hide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Area {
    Subtitles,
    Video,
    Edit,
    Audio,
    Dock,
}

/// Smallest widths and heights the dividers allow. Small on purpose: the content wraps, scrolls or is clipped instead
/// of holding the divider back.
pub(super) const SUBTITLES_MIN_WIDTH: f32 = 170.0;
pub(super) const EDIT_AREA_MIN_WIDTH: f32 = 190.0;
pub(super) const DOCK_MIN_WIDTH: f32 = 190.0;
pub(super) const AUDIO_MIN_HEIGHT: f32 = 56.0;
pub(super) const REVIEW_MIN_HEIGHT: f32 = 90.0;
/// Width the video keeps when the side panels are widened (the panels stop there).
pub(super) const VIDEO_MIN_WIDTH: f32 = 160.0;

impl Area {
    /// Order of the toolbar toggles: left to right as the areas sit in the window.
    pub(super) const ALL: [Area; 5] = [Area::Subtitles, Area::Video, Area::Edit, Area::Dock, Area::Audio];

    pub(super) fn icon(self) -> &'static str {
        match self {
            Area::Subtitles => icon::ROWS,
            Area::Video => icon::MONITOR_PLAY,
            Area::Edit => icon::NOTE_PENCIL,
            Area::Audio => icon::WAVEFORM,
            Area::Dock => icon::SIDEBAR_SIMPLE,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Area::Subtitles => t!("Lista de diálogos"),
            Area::Video => t!("Vídeo"),
            Area::Edit => t!("Área de edición"),
            Area::Audio => t!("Audio y línea de tiempo"),
            Area::Dock => t!("Panel de herramientas"),
        }
    }

    pub(super) fn command(self) -> Command {
        match self {
            Area::Subtitles => Command::ViewToggleSubtitles,
            Area::Video => Command::ViewToggleVideo,
            Area::Edit => Command::ViewToggleEditArea,
            Area::Audio => Command::ViewToggleWaveform,
            Area::Dock => Command::ViewToggleDock,
        }
    }
}

/// Draws `add` in a child of exactly the space left in `ui`: whatever the content asks for, the panel keeps the size
/// the user gave it. Content that does not fit wraps, scrolls or is clipped instead of pushing the divider (a filter
/// row that grew by one button used to widen the subtitle list on every frame until it could not be narrowed).
pub(super) fn fixed_area<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let area = ui.available_rect_before_wrap();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(*ui.layout()));
    child.set_clip_rect(area.intersect(ui.clip_rect()));
    let result = add(&mut child);
    ui.advance_cursor_after_rect(area);
    result
}

impl SnapCueApp {
    /// Width the other side panels and the video leave for the side panel `area` (its divider stops there).
    pub(super) fn side_panel_room(&self, ctx: &egui::Context, area: Area) -> f32 {
        let content = ctx.content_rect().width();
        let video = if self.settings.settings().panels.video { VIDEO_MIN_WIDTH } else { 40.0 };
        let subtitles = match (area, self.subtitle_rect) {
            (Area::Subtitles, _) => 0.0,
            // Only while the list is a side panel: with the video hidden it is the central area itself.
            (_, Some(rect))
                if self.settings.settings().workspace != Workspace::Review && self.settings.settings().panels.video =>
            {
                rect.width()
            }
            _ => 0.0,
        };
        let edit = if area == Area::Edit { 0.0 } else { self.edit_area_reserved() };
        let dock = match (area, self.dock_rect) {
            (Area::Dock, _) => 0.0,
            (_, Some(rect)) => rect.width(),
            _ => 0.0,
        };
        content - video - subtitles - edit - dock - self.hidden_strips_width(ctx)
    }

    /// `true` when the editing area has a place on screen: it steps aside in Review, without a project and in a window
    /// too small to hold it next to anything else, whatever the user chose.
    pub(super) fn edit_area_fits(&self, ctx: &egui::Context) -> bool {
        self.settings.settings().workspace != Workspace::Review
            && self.core.has_project()
            && ctx.content_rect().height() >= 360.0
            && ctx.content_rect().width() >= 560.0
    }

    /// Edge where the tab that brings `area` back goes, or `None` while the area is on screen or would not be there
    /// anyway (not part of the workspace, no room or nothing to show), and while the centre already offers it.
    pub(super) fn hidden_tab_edge(&self, ctx: &egui::Context, area: Area) -> Option<Edge> {
        if self.area_visible(area) {
            return None;
        }
        let settings = self.settings.settings();
        let review = settings.workspace == Workspace::Review;
        match area {
            // With the video hidden as well, the centre shows a button for each of them.
            Area::Subtitles => settings.panels.video.then_some(if review { Edge::Bottom } else { Edge::Left }),
            // The list took the centre: the video sat to its right, or above it in Review.
            Area::Video => settings.panels.subtitles.then_some(if review { Edge::Top } else { Edge::Right }),
            Area::Edit => self.edit_area_fits(ctx).then_some(Edge::Right),
            // Restoring the tools panel explicitly can also bring back the compact inspector.
            Area::Dock => (!review && (!settings.edit_area || !self.open_tabs().is_empty())).then_some(Edge::Right),
            Area::Audio => (!review).then_some(Edge::Bottom),
        }
    }

    /// Width the side strips of hidden areas take from the side panels and the video (the editing area and the tools
    /// panel share one strip on the right).
    fn hidden_strips_width(&self, ctx: &egui::Context) -> f32 {
        let left = self.hidden_tab_edge(ctx, Area::Subtitles) == Some(Edge::Left);
        let video = self.hidden_tab_edge(ctx, Area::Video) == Some(Edge::Right);
        let right = self.hidden_tab_edge(ctx, Area::Edit).is_some() || self.hidden_tab_edge(ctx, Area::Dock).is_some();
        [left, video, right].into_iter().filter(|strip| *strip).count() as f32 * HIDDEN_STRIP
    }

    /// Thin strip at `edge` with a tab for each area in `areas`. A click shows the area again after this frame, like the
    /// hide buttons on the headers.
    pub(super) fn hidden_strip(&mut self, ctx: &egui::Context, id: &'static str, edge: Edge, areas: &[Area]) {
        let tokens = theme::current(ctx);
        let tabs: Vec<(Area, String)> = areas.iter().map(|&area| (area, self.shortcuts.label(area.command()))).collect();
        let frame = egui::Frame::new()
            .fill(tokens.surface)
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .inner_margin(egui::Margin::same(2));
        let add = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            let mut clicked = None;
            for (area, shortcut) in &tabs {
                if hidden_tab(ui, *area, edge, shortcut).clicked() {
                    clicked = Some(*area);
                }
            }
            clicked
        };
        let clicked = match edge {
            Edge::Left | Edge::Right => {
                let panel = if edge == Edge::Left { egui::SidePanel::left(id) } else { egui::SidePanel::right(id) };
                panel.resizable(false).exact_width(HIDDEN_STRIP).frame(frame).show(ctx, add).inner
            }
            Edge::Top | Edge::Bottom => {
                let panel = if edge == Edge::Top { egui::TopBottomPanel::top(id) } else { egui::TopBottomPanel::bottom(id) };
                panel
                    .resizable(false)
                    .exact_height(HIDDEN_STRIP)
                    .frame(frame)
                    .show(ctx, |ui| ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), add).inner)
                    .inner
            }
        };
        if let Some(area) = clicked {
            self.pending_area_toggle = Some(area);
        }
    }

    /// `true` when the user wants the area on screen (a workspace or a tiny window can still leave it out).
    pub(super) fn area_visible(&self, area: Area) -> bool {
        let settings = self.settings.settings();
        match area {
            Area::Subtitles => settings.panels.subtitles,
            Area::Video => settings.panels.video,
            Area::Edit => settings.edit_area,
            Area::Audio => settings.panels.waveform,
            // Use the layout on screen for all toggles in one frame. Hiding the editor and
            // the dock together must not reinterpret the second action as opening a tool.
            Area::Dock => settings.panels.edit && (self.edit_area_shown || !self.open_tabs().is_empty()),
        }
    }

    pub(super) fn set_area_visible(&mut self, area: Area, visible: bool) {
        if area == Area::Edit {
            self.inspector_open = false;
        } else if area == Area::Dock && visible && !self.edit_area_shown && self.open_tabs().is_empty() {
            self.inspector_open = true;
        }
        let settings = self.settings.settings_mut();
        match area {
            Area::Subtitles => settings.panels.subtitles = visible,
            Area::Video => settings.panels.video = visible,
            Area::Edit => settings.edit_area = visible,
            Area::Audio => settings.panels.waveform = visible,
            Area::Dock => settings.panels.edit = visible,
        }
        self.settings.touch();
    }

    pub(super) fn toggle_area(&mut self, area: Area) {
        let visible = self.area_visible(area);
        self.set_area_visible(area, !visible);
        self.core.status = if visible {
            tf!("Oculto: {area} ({shortcut} para mostrarlo)", area = area.title(), shortcut = self.shortcuts.label(area.command()))
        } else {
            tf!("Visible: {area}", area = area.title())
        };
    }

    /// Small «hide» button for the header of an area. The area is hidden after the frame that drew it.
    pub(super) fn area_hide_button(&mut self, ui: &mut egui::Ui, area: Area) {
        let tip = tf!("Ocultar: {area}", area = area.title());
        let shortcut = self.shortcuts.label(area.command());
        if widgets::small_icon_button(ui, icon::MINUS, &tip, Some(&shortcut)).clicked() {
            self.pending_area_toggle = Some(area);
        }
    }

    /// Applies a hide requested from an area's own header (not while that area is being drawn).
    pub(super) fn apply_pending_area_toggle(&mut self) {
        if let Some(area) = self.pending_area_toggle.take() {
            self.toggle_area(area);
        }
    }

    /// Toolbar toggles, one per area, or a single menu with all of them when the bar has no room.
    pub(super) fn area_toggles(&mut self, ui: &mut egui::Ui, compact: bool) {
        let mut toggled: Option<Area> = None;
        if compact {
            let response = ui
                .menu_button(egui::RichText::new(icon::LAYOUT).size(17.0), |ui| {
                    ui.label(egui::RichText::new(t!("Áreas de la ventana")).strong());
                    for area in Area::ALL {
                        let mut visible = self.area_visible(area);
                        let label = format!("{}  {}", area.icon(), area.title());
                        let response = ui.checkbox(&mut visible, label);
                        let response = response.on_hover_text(self.shortcuts.label(area.command()));
                        if response.changed() {
                            toggled = Some(area);
                        }
                    }
                })
                .response;
            response.on_hover_text(t!("Mostrar u ocultar las áreas de la ventana"));
        } else {
            // right_to_left: drawn in reverse so they read left to right.
            for area in Area::ALL.into_iter().rev() {
                let visible = self.area_visible(area);
                let tip = tf!("Mostrar u ocultar: {area}", area = area.title());
                let shortcut = self.shortcuts.label(area.command());
                if widgets::icon_toggle(ui, area.icon(), &tip, Some(&shortcut), visible).clicked() {
                    toggled = Some(area);
                }
            }
        }
        if let Some(area) = toggled {
            self.toggle_area(area);
        }
    }
}
