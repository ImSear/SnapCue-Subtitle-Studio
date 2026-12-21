//! Timeline: ruler, draggable subtitle blocks with snapping,
//! waveform with zoom and scrolling, keyframes and minimap.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;
use snapcue_contracts::WaveformPeaks;

const RULER_H: f32 = 22.0;
const LANE_H: f32 = 40.0;
const OVERVIEW_H: f32 = 18.0;
const MIN_LINE_US: i64 = 100_000;
const SNAP_PX: f32 = 7.0;
const MAX_ZOOM: f32 = 200.0;
/// Editing: width of the column with the track names and height of the video track.
const GUTTER_W: f32 = 108.0;
const VIDEO_TRACK_H: f32 = 46.0;

/// Part of a block being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DragPart {
    Start,
    End,
    Body,
}

/// Drag of a block in progress (confirmed on release: a single undo).
#[derive(Debug, Clone, Copy)]
pub(super) struct TlDrag {
    id: u64,
    part: DragPart,
    original: (Time, Time),
    current: (Time, Time),
    /// Offset between the pointer and the start of the block when the drag begins (dragging the body).
    grab: i64,
}

/// Waveform peaks already computed for a resolution and a video.
pub(super) struct WaveCache {
    buckets: usize,
    generation: u64,
    peaks: WaveformPeaks,
}

/// Visible window of the timeline.
#[derive(Debug, Clone, Copy)]
struct View {
    left: f32,
    width: f32,
    /// Start of the window in seconds.
    start: f64,
    /// Visible duration in seconds.
    len: f64,
}

impl View {
    fn x(&self, seconds: f64) -> f32 {
        self.left + ((seconds - self.start) / self.len) as f32 * self.width
    }

    fn seconds(&self, x: f32) -> f64 {
        self.start + ((x - self.left) / self.width) as f64 * self.len
    }
}

/// Distributes the lines into rows (two at most) so that overlapping lines do not
/// collide: each line goes to the first free row at its start time.
pub(super) fn assign_rows(lines: &[(u64, Time, Time)]) -> std::collections::HashMap<u64, u8> {
    assign_rows_max(lines, 2)
}

/// Like [`assign_rows`] with a chosen maximum number of rows (the enlarged track in Editing mode allows more).
pub(super) fn assign_rows_max(
    lines: &[(u64, Time, Time)],
    max_rows: usize,
) -> std::collections::HashMap<u64, u8> {
    let max_rows = max_rows.max(1);
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|index| (lines[*index].1.0, lines[*index].2.0));
    let mut row_ends: Vec<i64> = Vec::new();
    let mut rows = std::collections::HashMap::with_capacity(lines.len());
    for index in order {
        let (id, start, end) = lines[index];
        let free = row_ends.iter().position(|row_end| *row_end <= start.0);
        let row = match free {
            Some(row) => row,
            None if row_ends.len() < max_rows => {
                row_ends.push(i64::MIN);
                row_ends.len() - 1
            }
            // All occupied: the one that ends first.
            None => row_ends
                .iter()
                .enumerate()
                .min_by_key(|(_, row_end)| **row_end)
                .map(|(row, _)| row)
                .unwrap_or(0),
        };
        row_ends[row] = end.0.max(start.0);
        rows.insert(id, row as u8);
    }
    rows
}

/// Ruler step (seconds) so that there is a mark at least every ~90 px.
pub(super) fn ruler_step(seconds_per_px: f64) -> f64 {
    const STEPS: [f64; 19] = [
        0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
        600.0, 1800.0, 3600.0, 7200.0,
    ];
    let wanted = seconds_per_px * 90.0;
    STEPS
        .iter()
        .copied()
        .find(|step| *step >= wanted)
        .unwrap_or(7200.0)
}

/// Ruler label (`m:ss`, with decimals if the step is less than 1 s).
pub(super) fn ruler_label(seconds: f64, step: f64) -> String {
    let total = seconds.max(0.0);
    let whole = total.floor() as i64;
    let (hours, minutes, secs) = (whole / 3600, (whole % 3600) / 60, whole % 60);
    let base = if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    };
    if step < 1.0 {
        let decimals = if step < 0.1 { 2 } else { 1 };
        let fraction = total - whole as f64;
        let digits = format!("{:.*}", decimals, fraction);
        // `0.50` → `.50`
        format!("{base}{}", digits.trim_start_matches('0'))
    } else {
        base
    }
}

/// Snaps `candidate` to the nearest candidate if it is within `radius` (in µs).
pub(super) fn snap_time(candidate: i64, targets: &[i64], radius: i64) -> i64 {
    targets
        .iter()
        .copied()
        .filter(|target| (target - candidate).abs() <= radius)
        .min_by_key(|target| (target - candidate).abs())
        .unwrap_or(candidate)
}

/// Computes the new times when dragging a part of a block.
pub(super) fn drag_times(
    part: DragPart,
    original: (Time, Time),
    pointer_us: i64,
    grab: i64,
    targets: &[i64],
    radius: i64,
    duration_us: i64,
) -> (Time, Time) {
    let (start, end) = (original.0.0, original.1.0);
    let max = duration_us.max(MIN_LINE_US);
    match part {
        DragPart::Start => {
            let snapped = snap_time(pointer_us, targets, radius);
            let new_start = snapped.clamp(0, end - MIN_LINE_US);
            (Time(new_start), Time(end))
        }
        DragPart::End => {
            let snapped = snap_time(pointer_us, targets, radius);
            let new_end = snapped.clamp(start + MIN_LINE_US, max.max(start + MIN_LINE_US));
            (Time(start), Time(new_end))
        }
        DragPart::Body => {
            let length = end - start;
            let wanted_start = pointer_us - grab;
            // Snapping on both edges: the closest one wins.
            let by_start = snap_time(wanted_start, targets, radius);
            let by_end = snap_time(wanted_start + length, targets, radius) - length;
            let moved_start = if (by_start - wanted_start).abs() <= (by_end - wanted_start).abs()
                && by_start != wanted_start
            {
                by_start
            } else if by_end != wanted_start {
                by_end
            } else {
                wanted_start
            };
            let new_start = moved_start.clamp(0, (max - length).max(0));
            (Time(new_start), Time(new_start + length))
        }
    }
}

impl SnapCueApp {
    /// Waveform peaks at the resolution suited to the zoom (cached).
    fn wave_peaks(&mut self, width_px: f32) -> Option<&WaveformPeaks> {
        let wanted = ((width_px * self.tl_zoom).max(256.0) as usize)
            .next_power_of_two()
            .clamp(512, 1 << 18);
        let generation = self.video_generation;
        let stale = !matches!(&self.wave_cache, Some(cache) if cache.buckets == wanted && cache.generation == generation);
        if stale {
            self.wave_cache = self.core.waveform(wanted).map(|peaks| WaveCache {
                buckets: wanted,
                generation,
                peaks,
            });
        }
        self.wave_cache.as_ref().map(|cache| &cache.peaks)
    }

    /// Changes the zoom keeping the instant `anchor` (seconds) fixed.
    pub(super) fn set_timeline_zoom(&mut self, zoom: f32, anchor_fraction: f32, duration_s: f64) {
        let zoom = zoom.clamp(1.0, MAX_ZOOM);
        let old_len = duration_s / self.tl_zoom as f64;
        let anchor = self.tl_start + old_len * anchor_fraction as f64;
        self.tl_zoom = zoom;
        let new_len = duration_s / zoom as f64;
        self.tl_start =
            (anchor - new_len * anchor_fraction as f64).clamp(0.0, (duration_s - new_len).max(0.0));
    }

    pub(super) fn waveform_panel(&mut self, ctx: &egui::Context) {
        if !self.settings.settings().panels.waveform {
            self.waveform_rect = None;
            if let Some(edge) = self.hidden_tab_edge(ctx, Area::Audio) {
                self.hidden_strip(ctx, "wave-hidden", edge, &[Area::Audio]);
            }
            return;
        }
        let tokens = theme::current(ctx);
        let height = self.settings.settings().panels.waveform_height;
        let window_h = ctx.content_rect().height();
        // Moderate initial height (leaves room for the inspector in short windows); the user can
        // drag it up to 24 % of the window (40 % in Timing mode, which asks for it to be large).
        let workspace = self.settings.settings().workspace;
        let cap = match workspace {
            Workspace::Edit => 0.62,
            Workspace::Timing => 0.40,
            _ => 0.24,
        };
        let mut panel = egui::TopBottomPanel::bottom("wave")
            .default_height(
                height
                    .min(
                        window_h
                            * if workspace == Workspace::Edit {
                                cap
                            } else {
                                0.22
                            },
                    )
                    // The first time it opens at a comfortable height; the divider can take it much lower.
                    .max(110.0)
                    .min((window_h * cap).max(areas::AUDIO_MIN_HEIGHT)),
            )
            .height_range(areas::AUDIO_MIN_HEIGHT..=(window_h * cap).max(areas::AUDIO_MIN_HEIGHT))
            .resizable(true);
        if let Some((_, _, forced)) = self.forced {
            panel = panel.exact_height(forced.min(window_h * cap).max(areas::AUDIO_MIN_HEIGHT));
        }
        let response = panel
            .frame(
                egui::Frame::new()
                    .fill(tokens.wave_bg)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ctx, |ui| {
                let full = ui.max_rect();
                self.timeline_body(ui);
                // Hide button in the top right corner, above the ruler (drawn last so it takes the click).
                let corner = egui::Rect::from_min_size(
                    egui::pos2(full.right() - 24.0, full.top()),
                    egui::vec2(22.0, 22.0),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(corner));
                self.area_hide_button(&mut child, Area::Audio);
            });
        self.waveform_rect = Some(response.response.rect);
        // Visible handle on the top edge: shows that the height can be dragged.
        {
            let rect = response.response.rect;
            let grip = egui::Rect::from_center_size(
                egui::pos2(rect.center().x, rect.top() + 1.0),
                egui::vec2(44.0, 4.0),
            );
            let hovered = ctx.pointer_hover_pos().is_some_and(|pos| {
                (pos.y - rect.top()).abs() < 5.0 && rect.x_range().contains(pos.x)
            });
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("timeline-grip"),
            ));
            if hovered {
                // The whole edge is a draggable divider: it is highlighted in full when the mouse gets close.
                painter.line_segment(
                    [
                        egui::pos2(rect.left(), rect.top() + 1.0),
                        egui::pos2(rect.right(), rect.top() + 1.0),
                    ],
                    egui::Stroke::new(2.0_f32, tokens.accent),
                );
            }
            painter.rect_filled(
                grip,
                egui::CornerRadius::same(2),
                if hovered {
                    tokens.accent
                } else {
                    tokens.border_strong
                },
            );
        }
        let height = response.response.rect.height();
        if (height - self.settings.settings().panels.waveform_height).abs() > 1.0 {
            self.settings.settings_mut().panels.waveform_height = height;
        }
    }

    fn timeline_body(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, egui::Sense::hover());
        let (duration, position, playing, has_video) = match self.core.video.as_ref() {
            Some(video) => (video.duration(), video.position(), video.is_playing(), true),
            None => (Time(0), Time(0), false, false),
        };
        let duration_s = (duration.0 as f64 / 1e6).max(0.001);

        // Editing: a column with each track's name on the left and a video track between the dialogue and the audio.
        let montage = has_video && self.settings.settings().workspace == Workspace::Edit;
        let area_full = area;
        let area = if montage {
            egui::Rect::from_min_max(
                egui::pos2(area_full.left() + GUTTER_W, area_full.top()),
                area_full.max,
            )
        } else {
            area_full
        };
        let video_h = if montage { VIDEO_TRACK_H } else { 0.0 };

        // Vertical split.
        let zoomed = self.tl_zoom > 1.001;
        let overview_h = if zoomed { OVERVIEW_H } else { 0.0 };
        let ruler = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), RULER_H));
        // Dialogue track: height chosen by the user (Editing mode enlarges it), without eating into the waveform.
        // A short panel keeps a thinner dialogue track instead of drawing nothing.
        let lane_floor = LANE_H.min((area.height() - RULER_H - overview_h - video_h - 20.0).max(12.0));
        let lane_max = (area.height() - RULER_H - overview_h - video_h - 56.0).max(lane_floor);
        let lane_h = self
            .settings
            .settings()
            .panels
            .lane_height
            .clamp(lane_floor, lane_max);
        let lane = egui::Rect::from_min_size(
            egui::pos2(area.left(), ruler.bottom()),
            egui::vec2(area.width(), lane_h),
        );
        let video_track = egui::Rect::from_min_size(
            egui::pos2(area.left(), lane.bottom()),
            egui::vec2(area.width(), video_h),
        );
        let wave = egui::Rect::from_min_max(
            egui::pos2(area.left(), video_track.bottom()),
            egui::pos2(area.right(), area.bottom() - overview_h),
        );
        let overview = egui::Rect::from_min_max(
            egui::pos2(area.left(), area.bottom() - overview_h),
            area.max,
        );
        if wave.height() < 20.0 {
            return;
        }

        // Visible window.
        let len = (duration_s / self.tl_zoom as f64).max(0.001);
        self.tl_start = self.tl_start.clamp(0.0, (duration_s - len).max(0.0));
        // Follows the playhead during playback.
        if playing && zoomed && self.tl_drag.is_none() {
            let head = position.0 as f64 / 1e6;
            if head > self.tl_start + len * 0.92 || head < self.tl_start {
                self.tl_start = (head - len * 0.1).clamp(0.0, (duration_s - len).max(0.0));
            }
        }
        let view = View {
            left: area.left(),
            width: area.width().max(1.0),
            start: self.tl_start,
            len,
        };

        // Waveform interaction: click = seek, drag = selection, wheel = zoom/scroll.
        let wave_response = ui.interact(
            wave,
            ui.id().with("wave-area"),
            egui::Sense::click_and_drag(),
        );
        let ruler_response = ui.interact(
            ruler,
            ui.id().with("ruler-area"),
            egui::Sense::click_and_drag(),
        );
        let video_response = montage.then(|| {
            ui.interact(
                video_track,
                ui.id().with("video-track"),
                egui::Sense::click_and_drag(),
            )
        });
        self.timeline_scroll(ui, &view, area, &wave_response, duration_s, lane, lane_max);
        // Draggable divider between the dialogue track and the waveform.
        let split = egui::Rect::from_min_max(
            egui::pos2(area.left(), lane.bottom() - 3.0),
            egui::pos2(area.right(), lane.bottom() + 3.0),
        );
        let split_response = ui.interact(split, ui.id().with("lane-split"), egui::Sense::drag());
        if split_response.hovered() || split_response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if split_response.dragged() {
            let height = (lane_h + split_response.drag_delta().y).clamp(LANE_H, lane_max);
            self.settings.settings_mut().panels.lane_height = height;
        }

        let mut seek_to: Option<Time> = None;
        let to_time = |x: f32| Time((view.seconds(x).clamp(0.0, duration_s) * 1e6) as i64);
        if has_video {
            if wave_response.double_clicked() {
                self.waveform_selection = None;
            } else {
                self.wave_selection_drag(ui, &view, &wave_response, duration);
            }
            if wave_response.drag_stopped() {
                self.wave_drag_anchor = None;
            }
            let video_scrub = video_response
                .as_ref()
                .filter(|r| r.clicked() || r.dragged());
            if wave_response.clicked()
                || ruler_response.clicked()
                || ruler_response.dragged()
                || video_scrub.is_some()
            {
                let response = if ruler_response.clicked() || ruler_response.dragged() {
                    &ruler_response
                } else if let Some(video) = video_scrub {
                    video
                } else {
                    &wave_response
                };
                if let Some(pointer) = response.interact_pointer_pos() {
                    seek_to = Some(to_time(pointer.x));
                }
            }
        }

        let painter = ui.painter_at(area);

        // Background of the ruler and of the block strip.
        painter.rect_filled(ruler, 0.0, tokens.surface);
        painter.rect_filled(lane, 0.0, tokens.background);
        painter.line_segment(
            [ruler.left_bottom(), ruler.right_bottom()],
            egui::Stroke::new(1.0_f32, tokens.border),
        );

        self.paint_ruler(&painter, ruler, &view, duration_s);
        if montage {
            self.paint_video_track(&painter, video_track, &view, duration_s, &tokens);
        }
        self.paint_wave(&painter, wave, &view, duration, &tokens);
        self.paint_selection(&painter, wave, &view, duration_s, &tokens);
        let drag_commit =
            self.paint_lane(ui, &painter, lane, wave, &view, duration, position, &tokens);
        if zoomed {
            self.paint_overview(ui, &painter, overview, duration_s, &tokens);
        }

        // Handle of the track divider.
        {
            let hot = split_response.hovered() || split_response.dragged();
            let grip = egui::Rect::from_center_size(
                egui::pos2(area.center().x, lane.bottom()),
                egui::vec2(36.0, 4.0),
            );
            if hot {
                painter.line_segment(
                    [
                        egui::pos2(area.left(), lane.bottom()),
                        egui::pos2(area.right(), lane.bottom()),
                    ],
                    egui::Stroke::new(2.0_f32, tokens.accent),
                );
            }
            painter.rect_filled(
                grip,
                egui::CornerRadius::same(2),
                if hot {
                    tokens.accent
                } else {
                    tokens.border_strong
                },
            );
        }

        if montage {
            self.paint_track_headers(ui, area_full, ruler, lane, video_track, wave, &tokens);
        }

        // Playhead.
        let head_x = view.x(position.0.max(0) as f64 / 1e6);
        if head_x >= area.left() && head_x <= area.right() {
            painter.line_segment(
                [
                    egui::pos2(head_x, ruler.top()),
                    egui::pos2(head_x, wave.bottom()),
                ],
                egui::Stroke::new(2.0_f32, tokens.playhead),
            );
            let tri = [
                egui::pos2(head_x - 5.0, ruler.top()),
                egui::pos2(head_x + 5.0, ruler.top()),
                egui::pos2(head_x, ruler.top() + 8.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                tri.to_vec(),
                tokens.playhead,
                egui::Stroke::NONE,
            ));
        }
        if has_video {
            self.timeline_tools(ui, wave, lane_max, duration_s);
        }
        if !has_video {
            painter.text(
                wave.center(),
                egui::Align2::CENTER_CENTER,
                t!("Abre un vídeo para ver la onda de audio"),
                egui::FontId::proportional(14.0),
                tokens.text_weak,
            );
        }

        if let Some(time) = seek_to {
            self.apply_transport(Transport::Seek(time));
        }
        if let Some((id, start, end)) = drag_commit {
            self.core.update_times(id, start, end);
        }
    }

    /// Wheel: a notched mouse wheel scrolls the time axis horizontally (10 % of the visible span per
    /// notch), two fingers on the trackpad keep their smooth scroll, Ctrl (or pinch) zooms under the
    /// pointer, Shift changes the amplitude and Alt jumps to the previous/next line. Over the dialogue
    /// lane in the Edit workspace, Ctrl+Shift changes the lane height. Middle button: drag.
    fn timeline_scroll(
        &mut self,
        ui: &mut egui::Ui,
        view: &View,
        area: egui::Rect,
        response: &egui::Response,
        duration_s: f64,
        lane: egui::Rect,
        lane_max: f32,
    ) {
        if self.divider_wheel {
            // The wheel resized a panel edge a moment ago: the timeline does not scroll too.
        } else if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
            if area.contains(pointer) {
                // The raw event keeps the unit (line or points) and its modifiers, which the smoothed
                // deltas have already mixed (egui turns Shift/Alt scrolls into horizontal/vertical ones).
                let wheel = ui.input(|i| {
                    i.raw.events.iter().rev().find_map(|event| match event {
                        egui::Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                        } => Some((*unit, *delta, *modifiers)),
                        _ => None,
                    })
                });
                let zoom_delta = ui.input(|i| i.zoom_delta());
                let notches = |unit: egui::MouseWheelUnit, delta: egui::Vec2| match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Point => delta.y / 40.0,
                    egui::MouseWheelUnit::Page => delta.y,
                };
                let workspace = self.settings.settings().workspace;
                let over_lane = workspace == Workspace::Edit && lane.contains(pointer);
                let fraction = ((pointer.x - view.left) / view.width).clamp(0.0, 1.0);
                if let Some((unit, delta, modifiers)) = wheel {
                    let steps = notches(unit, delta);
                    if modifiers.command && modifiers.shift && over_lane {
                        if steps != 0.0 {
                            let panels = &mut self.settings.settings_mut().panels;
                            panels.lane_height =
                                (panels.lane_height + steps * 36.0).clamp(LANE_H, lane_max);
                        }
                    } else if modifiers.command {
                        if (zoom_delta - 1.0).abs() > 1e-4 {
                            self.set_timeline_zoom(self.tl_zoom * zoom_delta, fraction, duration_s);
                        }
                    } else if modifiers.shift {
                        if steps != 0.0 {
                            let panels = &mut self.settings.settings_mut().panels;
                            panels.wave_amp =
                                (panels.wave_amp * (steps * 0.2).exp()).clamp(0.25, 8.0);
                        }
                    } else if modifiers.alt {
                        if steps != 0.0 {
                            self.core.select_adjacent_line(steps < 0.0);
                            self.seek_to_active_line();
                        }
                    } else if unit == egui::MouseWheelUnit::Line {
                        // One notch before/after, 10 % of the visible span.
                        if steps != 0.0 {
                            let seconds = -(steps as f64) * view.len * 0.1;
                            self.tl_start = (self.tl_start + seconds)
                                .clamp(0.0, (duration_s - view.len).max(0.0));
                        }
                    } else {
                        // Trackpad: keep the smooth horizontal/vertical scrolling.
                        let scroll = ui.input(|i| i.smooth_scroll_delta);
                        if scroll.x != 0.0 || scroll.y != 0.0 {
                            let delta = if scroll.x != 0.0 { scroll.x } else { scroll.y };
                            let seconds = -(delta as f64) / view.width as f64 * view.len * 1.2;
                            self.tl_start = (self.tl_start + seconds)
                                .clamp(0.0, (duration_s - view.len).max(0.0));
                        }
                    }
                } else if (zoom_delta - 1.0).abs() > 1e-4 {
                    // Pinch gesture.
                    self.set_timeline_zoom(self.tl_zoom * zoom_delta, fraction, duration_s);
                }
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            let delta = response.drag_delta().x as f64;
            let seconds = -delta / view.width as f64 * view.len;
            self.tl_start = (self.tl_start + seconds).clamp(0.0, (duration_s - view.len).max(0.0));
        }
    }

    /// Selection of a span over the waveform: dragging outside creates a new one, dragging its edges
    /// adjusts it, and dragging inside moves it (keeping its duration).
    fn wave_selection_drag(
        &mut self,
        ui: &mut egui::Ui,
        view: &View,
        response: &egui::Response,
        duration: Time,
    ) {
        const EDGE_PX: f32 = 6.0;
        const MIN_US: i64 = 20_000;
        let id = ui.id().with("wave-sel-drag");
        let to_time =
            |x: f32| Time((view.seconds(x).clamp(0.0, duration.0 as f64 / 1e6) * 1e6) as i64);
        // 0 = new, 1 = left edge, 2 = right edge, 3 = move.
        let mode_at = |selection: Option<(Time, Time)>, x: f32| -> u8 {
            let Some((start, end)) = selection else {
                return 0;
            };
            let (x0, x1) = (view.x(start.0 as f64 / 1e6), view.x(end.0 as f64 / 1e6));
            if (x - x0).abs() <= EDGE_PX {
                1
            } else if (x - x1).abs() <= EDGE_PX {
                2
            } else if x > x0 && x < x1 {
                3
            } else {
                0
            }
        };
        if response.hovered() {
            if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                match mode_at(self.waveform_selection, pointer.x) {
                    1 | 2 => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
                    3 => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
                    _ => {}
                }
            }
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            if let Some(origin) = ui.input(|i| i.pointer.press_origin()) {
                let mode = mode_at(self.waveform_selection, origin.x);
                let grab = self
                    .waveform_selection
                    .map(|(start, _)| to_time(origin.x).0 - start.0)
                    .unwrap_or(0);
                ui.data_mut(|d| d.insert_temp(id, (mode, grab)));
            }
        }
        if !response.dragged_by(egui::PointerButton::Primary) {
            return;
        }
        let Some(pointer) = response.interact_pointer_pos() else {
            return;
        };
        let (mode, grab) = ui.data(|d| d.get_temp::<(u8, i64)>(id)).unwrap_or((0, 0));
        let time = to_time(pointer.x);
        match (mode, self.waveform_selection) {
            (1, Some((_, end))) => {
                self.waveform_selection = Some((time.min(Time(end.0 - MIN_US)), end))
            }
            (2, Some((start, _))) => {
                self.waveform_selection = Some((start, time.max(Time(start.0 + MIN_US))))
            }
            (3, Some((start, end))) => {
                let length = end.0 - start.0;
                let new_start = (time.0 - grab).clamp(0, (duration.0 - length).max(0));
                self.waveform_selection = Some((Time(new_start), Time(new_start + length)));
            }
            _ => {
                let anchor = *self.wave_drag_anchor.get_or_insert(time);
                self.waveform_selection = Some((anchor.min(time), anchor.max(time)));
            }
        }
    }

    /// Adjusts the window to show `[start, end]` (seconds) with a margin.
    pub(super) fn zoom_timeline_to(&mut self, start: f64, end: f64, duration_s: f64) {
        let span = (end - start).max(0.05) * 1.25;
        let zoom = ((duration_s / span) as f32).clamp(1.0, MAX_ZOOM);
        let len = duration_s / zoom as f64;
        self.tl_zoom = zoom;
        self.tl_start =
            (start - (len - (end - start)) / 2.0).clamp(0.0, (duration_s - len).max(0.0));
    }

    fn paint_ruler(
        &self,
        painter: &egui::Painter,
        ruler: egui::Rect,
        view: &View,
        duration_s: f64,
    ) {
        let tokens = theme::current(painter.ctx());
        let step = ruler_step(view.len / view.width as f64);
        let first = (view.start / step).floor() as i64;
        let last = ((view.start + view.len) / step).ceil() as i64;
        let minor = step / 5.0;
        for index in first..=last {
            let seconds = index as f64 * step;
            if seconds < -1e-9 || seconds > duration_s + step {
                continue;
            }
            let x = view.x(seconds);
            painter.line_segment(
                [
                    egui::pos2(x, ruler.bottom() - 9.0),
                    egui::pos2(x, ruler.bottom()),
                ],
                egui::Stroke::new(1.0_f32, tokens.text_weak),
            );
            painter.text(
                egui::pos2(x + 4.0, ruler.top() + 3.0),
                egui::Align2::LEFT_TOP,
                ruler_label(seconds, step),
                egui::FontId::monospace(10.5),
                tokens.text_weak,
            );
            for sub in 1..5 {
                let sub_x = view.x(seconds + minor * sub as f64);
                if sub_x > ruler.left() && sub_x < ruler.right() {
                    painter.line_segment(
                        [
                            egui::pos2(sub_x, ruler.bottom() - 4.0),
                            egui::pos2(sub_x, ruler.bottom()),
                        ],
                        egui::Stroke::new(1.0_f32, tokens.border_strong),
                    );
                }
            }
        }
        // Keyframes.
        if let Some(video) = self.core.video.as_ref() {
            let info = video.info();
            let pixels_per_second = view.width as f64 / view.len;
            if pixels_per_second > 2.0 {
                for index in &info.keyframes {
                    let Some(time) = info.timecodes.get(*index) else {
                        continue;
                    };
                    let x = view.x(time.0 as f64 / 1e6);
                    if x < ruler.left() - 2.0 || x > ruler.right() + 2.0 {
                        continue;
                    }
                    painter.line_segment(
                        [
                            egui::pos2(x, ruler.bottom() - 6.0),
                            egui::pos2(x, ruler.bottom()),
                        ],
                        egui::Stroke::new(2.0_f32, tokens.marker),
                    );
                }
            }
        }
    }

    fn paint_wave(
        &mut self,
        painter: &egui::Painter,
        wave: egui::Rect,
        view: &View,
        duration: Time,
        tokens: &theme::Tokens,
    ) {
        painter.rect_filled(wave, 0.0, tokens.wave_bg);
        let mid = wave.center().y;
        painter.line_segment(
            [egui::pos2(wave.left(), mid), egui::pos2(wave.right(), mid)],
            egui::Stroke::new(1.0_f32, tokens.border),
        );
        let duration_s = (duration.0 as f64 / 1e6).max(0.001);
        let amp = self.settings.settings().panels.wave_amp;
        let Some(peaks) = self.wave_peaks(view.width) else {
            if self.core.video.is_some() {
                painter.text(
                    wave.center() + egui::vec2(0.0, 14.0),
                    egui::Align2::CENTER_CENTER,
                    if self.core.is_loading_audio() {
                        t!("Cargando audio…")
                    } else {
                        t!("Sin audio analizado")
                    },
                    egui::FontId::proportional(13.0),
                    tokens.text_weak,
                );
            }
            return;
        };
        let count = peaks.min.len().min(peaks.max.len());
        if count == 0 {
            return;
        }
        let half = wave.height() * 0.46;
        let columns = wave.width().floor() as usize;
        let per_second = count as f64 / duration_s;
        let stroke = egui::Stroke::new(1.0_f32, tokens.wave_fg);
        for column in 0..columns {
            let t0 = view.seconds(wave.left() + column as f32);
            let t1 = view.seconds(wave.left() + column as f32 + 1.0);
            if t1 < 0.0 || t0 > duration_s {
                continue;
            }
            let i0 = ((t0.max(0.0) * per_second) as usize).min(count - 1);
            let i1 = ((t1.max(0.0) * per_second).ceil() as usize).clamp(i0 + 1, count);
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for index in i0..i1 {
                lo = lo.min(peaks.min[index]);
                hi = hi.max(peaks.max[index]);
            }
            let x = wave.left() + column as f32 + 0.5;
            let y0 = mid - (hi * amp).clamp(-1.0, 1.0) * half;
            let y1 = mid - (lo * amp).clamp(-1.0, 1.0) * half;
            painter.line_segment(
                [
                    egui::pos2(x, y0.min(y1 - 1.0)),
                    egui::pos2(x, y1.max(y0 + 1.0)),
                ],
                stroke,
            );
        }
    }

    fn paint_selection(
        &self,
        painter: &egui::Painter,
        wave: egui::Rect,
        view: &View,
        duration_s: f64,
        tokens: &theme::Tokens,
    ) {
        let mut regions: Vec<(Time, Time)> = Vec::new();
        if let Some(selection) = self.waveform_selection {
            regions.push(selection);
        }
        if let (Some(document), Some(active)) = (self.core.document(), self.core.selection.active) {
            if let Some(line) = document.lines.iter().find(|line| line.id == active) {
                regions.push((line.start, line.end));
            }
        }
        for (start, end) in regions {
            let x0 = view
                .x(start.0 as f64 / 1e6)
                .clamp(wave.left(), wave.right());
            let x1 = view.x(end.0 as f64 / 1e6).clamp(wave.left(), wave.right());
            if x1 > x0 && start.0 as f64 / 1e6 <= duration_s + 1.0 {
                painter.rect_filled(
                    egui::Rect::from_x_y_ranges(x0..=x1, wave.y_range()),
                    0.0,
                    tokens.wave_sel,
                );
            }
        }
    }

    /// Draws the subtitle blocks and handles click and drag. Returns the
    /// times to confirm when a drag is released.
    #[allow(clippy::too_many_arguments)]
    fn paint_lane(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        lane: egui::Rect,
        wave: egui::Rect,
        view: &View,
        duration: Time,
        position: Time,
        tokens: &theme::Tokens,
    ) -> Option<(u64, Time, Time)> {
        let document = self.core.document()?;
        let active = self.core.selection.active;
        let selected = self.core.selection.selected.clone();
        let blocks: Vec<(u64, Time, Time, String, bool)> = document
            .lines
            .iter()
            .filter(|line| {
                let (s, e) = (line.start.0 as f64 / 1e6, line.end.0 as f64 / 1e6);
                e >= view.start && s <= view.start + view.len
            })
            .map(|line| {
                (
                    line.id,
                    line.start,
                    line.end,
                    crate::subtext::one_line(&line.text),
                    line.comment,
                )
            })
            .collect();
        // Snap candidates: edges of the other lines, the playhead and the start/end of the video.
        let mut targets: Vec<i64> = document
            .lines
            .iter()
            .flat_map(|line| [line.start.0, line.end.0])
            .collect();
        targets.push(position.0);
        targets.push(0);
        targets.push(duration.0);
        let radius_us = (SNAP_PX as f64 * view.len / view.width as f64 * 1e6) as i64;

        // Rows so that overlaps do not collide (cached per revision).
        let revision = super::doc_stamp(self.core.doc_key());
        let max_rows = ((lane.height() - 6.0) / 22.0).floor().clamp(2.0, 8.0) as u8;
        if self.lane_rev != revision || self.lane_max_rows != max_rows {
            let all: Vec<(u64, Time, Time)> = document
                .lines
                .iter()
                .map(|line| (line.id, line.start, line.end))
                .collect();
            self.lane_rows = assign_rows_max(&all, max_rows as usize);
            self.lane_max_rows = max_rows;
            self.lane_row_count = self
                .lane_rows
                .values()
                .copied()
                .max()
                .map(|max| max + 1)
                .unwrap_or(1);
            self.lane_rev = revision;
        }
        let row_count = self.lane_row_count.max(1) as f32;
        let row_height = ((lane.height() - 6.0) / row_count).min(40.0);

        let mut select: Option<(u64, bool)> = None;
        let mut seek: Option<Time> = None;
        let mut commit: Option<(u64, Time, Time)> = None;
        let mut started: Option<TlDrag> = None;
        let modifiers = ui.input(|i| i.modifiers);

        for (id, start, end, text, comment) in &blocks {
            let (mut start, mut end) = (*start, *end);
            let dragging_this = matches!(self.tl_drag, Some(drag) if drag.id == *id);
            if let Some(drag) = self.tl_drag.filter(|drag| drag.id == *id) {
                start = drag.current.0;
                end = drag.current.1;
            }
            let x0 = view.x(start.0 as f64 / 1e6).max(lane.left() - 4.0);
            let x1 = view.x(end.0 as f64 / 1e6).min(lane.right() + 4.0);
            if x1 < lane.left() || x0 > lane.right() {
                continue;
            }
            let row = self.lane_rows.get(id).copied().unwrap_or(0) as f32;
            let top = lane.top() + 3.0 + row * row_height;
            let block = egui::Rect::from_min_max(
                egui::pos2(x0 + 1.0, top),
                egui::pos2((x1 - 1.0).max(x0 + 3.0), top + row_height - 2.0),
            );
            let is_active = active == Some(*id);
            let is_selected = is_active || selected.contains(id);
            let response = ui.interact(
                block,
                egui::Id::new(("tl-block", *id)),
                egui::Sense::click_and_drag(),
            );
            let fill = if *comment {
                tokens.surface_high
            } else if is_selected {
                tokens.accent_soft
            } else {
                widgets::blend(
                    tokens.info,
                    tokens.background,
                    if tokens.dark { 0.22 } else { 0.16 },
                )
            };
            let stroke_color = if is_selected {
                tokens.accent
            } else if *comment {
                tokens.border
            } else {
                widgets::blend(
                    tokens.info,
                    tokens.background,
                    if tokens.dark { 0.55 } else { 0.85 },
                )
            };
            painter.rect(
                block,
                egui::CornerRadius::same(4),
                fill,
                egui::Stroke::new(
                    if is_active || dragging_this {
                        2.0_f32
                    } else {
                        1.0_f32
                    },
                    stroke_color,
                ),
                egui::StrokeKind::Inside,
            );
            if block.width() > 26.0 {
                super::grid::paint_clipped(
                    painter,
                    (block.left() + 6.0, block.right() - 5.0),
                    block.center().y,
                    text,
                    egui::FontId::proportional(12.0),
                    if *comment {
                        tokens.text_weak
                    } else {
                        tokens.text
                    },
                );
            }
            // Edge handles.
            let handle = 6.0_f32.min(block.width() / 3.0);
            let left_handle =
                egui::Rect::from_min_size(block.min, egui::vec2(handle, block.height()));
            let right_handle = egui::Rect::from_min_size(
                egui::pos2(block.right() - handle, block.top()),
                egui::vec2(handle, block.height()),
            );
            let pointer = ui.input(|i| i.pointer.hover_pos());
            let over_left = pointer.is_some_and(|p| left_handle.contains(p));
            let over_right = pointer.is_some_and(|p| right_handle.contains(p));
            if (over_left || over_right || dragging_this) && response.hovered() || dragging_this {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                painter.rect_filled(
                    if over_right {
                        right_handle
                    } else {
                        left_handle
                    },
                    egui::CornerRadius::same(3),
                    tokens.accent,
                );
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }

            let block_label = format!("Bloque {} → {}: {}", start.ass(), end.ass(), text);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    true,
                    is_selected,
                    block_label.clone(),
                )
            });
            if response.clicked() {
                select = Some((*id, modifiers.ctrl || modifiers.command));
            }
            if response.double_clicked() {
                seek = Some(start);
            }
            // Without video there is no duration to respect: dragging is not allowed.
            if response.drag_started() && duration.0 > 0 {
                // The part is decided where it was pressed, not where the pointer is now.
                let origin = ui.input(|i| i.pointer.press_origin());
                if let Some(pointer) = origin.or(response.interact_pointer_pos()) {
                    let part = if left_handle.contains(pointer) {
                        DragPart::Start
                    } else if right_handle.contains(pointer) {
                        DragPart::End
                    } else {
                        DragPart::Body
                    };
                    let pointer_us = (view.seconds(pointer.x).max(0.0) * 1e6) as i64;
                    started = Some(TlDrag {
                        id: *id,
                        part,
                        original: (start, end),
                        current: (start, end),
                        grab: pointer_us - start.0,
                    });
                }
            }
            if response.dragged() && dragging_this {
                if let (Some(drag), Some(pointer)) = (self.tl_drag, response.interact_pointer_pos())
                {
                    let pointer_us = (view.seconds(pointer.x).max(0.0) * 1e6) as i64;
                    // The block itself is not a candidate for its own snapping.
                    let own = [drag.original.0.0, drag.original.1.0];
                    let others: Vec<i64> = targets
                        .iter()
                        .copied()
                        .filter(|target| !own.contains(target))
                        .collect();
                    let current = drag_times(
                        drag.part,
                        drag.original,
                        pointer_us,
                        drag.grab,
                        &others,
                        radius_us,
                        duration.0,
                    );
                    self.tl_drag = Some(TlDrag { current, ..drag });
                }
            }
            if response.drag_stopped() && dragging_this {
                if let Some(drag) = self.tl_drag.take() {
                    if drag.current != drag.original {
                        commit = Some((drag.id, drag.current.0, drag.current.1));
                    }
                }
            }
        }
        if let Some(drag) = started {
            self.tl_drag = Some(drag);
            select = select.or(Some((drag.id, false)));
        }
        if let Some((id, add)) = select {
            self.core.selection.select(id, add);
        }
        if let Some(time) = seek {
            self.apply_transport(Transport::Seek(time));
        }
        // Guide line for the edges while dragging.
        if let Some(drag) = self.tl_drag {
            for edge in [drag.current.0, drag.current.1] {
                let x = view.x(edge.0 as f64 / 1e6);
                painter.line_segment(
                    [egui::pos2(x, lane.top()), egui::pos2(x, wave.bottom())],
                    egui::Stroke::new(1.0_f32, tokens.accent),
                );
            }
            let text = format!(
                "{} → {}  ({:.2} s)",
                drag.current.0.ass(),
                drag.current.1.ass(),
                (drag.current.1.0 - drag.current.0.0) as f64 / 1e6
            );
            let anchor = egui::pos2(
                view.x(drag.current.0.0 as f64 / 1e6)
                    .clamp(wave.left() + 4.0, wave.right() - 190.0),
                wave.top() + 6.0,
            );
            let galley = painter.layout_no_wrap(text, egui::FontId::monospace(12.0), tokens.text);
            let rect =
                egui::Rect::from_min_size(anchor, galley.size()).expand2(egui::vec2(8.0, 4.0));
            painter.rect_filled(rect, egui::CornerRadius::same(4), tokens.surface);
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(4),
                egui::Stroke::new(1.0_f32, tokens.accent),
                egui::StrokeKind::Inside,
            );
            painter.galley(anchor, galley, tokens.text);
        }
        commit
    }

    /// Floating bar over the waveform: time zoom, amplitude zoom and height of the dialogue track.
    /// Editing: video track (a clip with the file name and marks on the keyframes).
    fn paint_video_track(
        &self,
        painter: &egui::Painter,
        track: egui::Rect,
        view: &View,
        duration_s: f64,
        tokens: &theme::Tokens,
    ) {
        painter.rect_filled(track, 0.0, tokens.background);
        let Some(video) = self.core.video.as_ref() else {
            return;
        };
        let x0 = view.x(0.0).max(track.left());
        let x1 = view.x(duration_s).min(track.right());
        if x1 <= x0 {
            return;
        }
        let clip = egui::Rect::from_min_max(
            egui::pos2(x0, track.top() + 4.0),
            egui::pos2(x1, track.bottom() - 4.0),
        );
        let base = widgets::blend(tokens.info, tokens.surface, 0.28);
        painter.rect_filled(clip, egui::CornerRadius::same(5), base);
        let thumbs_drawn = {
            let strip = super::thumb_strip::ThumbStrip::shared(painter.ctx());
            let mut strip = strip.lock().unwrap_or_else(|p| p.into_inner());
            strip.paint(painter.ctx(), &painter.with_clip_rect(clip), clip, video.info(), |s| view.x(s), |x| view.seconds(x))
        };
        painter.rect_stroke(
            clip,
            egui::CornerRadius::same(5),
            egui::Stroke::new(1.0_f32, widgets::blend(tokens.info, tokens.surface, 0.6)),
            egui::StrokeKind::Inside,
        );
        // Marks of the visible keyframes (where the jump is instantaneous).
        let info = video.info();
        let step_px = (view.width as f64 * (duration_s / view.len)
            / info.keyframes.len().max(1) as f64) as f32;
        if step_px >= 6.0 {
            let tick = widgets::blend(tokens.info, tokens.text, 0.55).gamma_multiply(0.7);
            for &frame in &info.keyframes {
                let Some(time) = info.timecodes.get(frame) else {
                    continue;
                };
                let x = view.x(time.0 as f64 / 1e6);
                if x >= clip.left() && x <= clip.right() {
                    painter.line_segment(
                        [
                            egui::pos2(x, clip.bottom() - 9.0),
                            egui::pos2(x, clip.bottom() - 3.0),
                        ],
                        egui::Stroke::new(1.0_f32, tick),
                    );
                }
            }
        }
        let name = info
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let label = format!(
            "{}  {}  ·  {}×{}",
            icon::FILM_STRIP,
            name,
            info.width,
            info.height
        );
        let galley = painter.layout_no_wrap(label, egui::FontId::proportional(12.5), tokens.text);
        let at = egui::pos2(clip.left().max(track.left()) + 8.0, clip.top() + 6.0);
        if thumbs_drawn {
            // A scrim keeps the label readable over any frame.
            let scrim = egui::Rect::from_min_size(at, galley.size()).expand2(egui::vec2(6.0, 2.0));
            painter.with_clip_rect(clip).rect_filled(scrim, egui::CornerRadius::same(4), egui::Color32::from_black_alpha(150));
        }
        painter
            .with_clip_rect(clip.shrink2(egui::vec2(4.0, 0.0)))
            .galley(at, galley, tokens.text);
    }

    /// Editing: column of track names (dialogue, video and audio with its mute).
    #[allow(clippy::too_many_arguments)]
    fn paint_track_headers(
        &mut self,
        ui: &mut egui::Ui,
        area_full: egui::Rect,
        ruler: egui::Rect,
        lane: egui::Rect,
        video_track: egui::Rect,
        wave: egui::Rect,
        tokens: &theme::Tokens,
    ) {
        let gutter =
            egui::Rect::from_min_max(area_full.min, egui::pos2(ruler.left(), area_full.bottom()));
        let painter = ui.painter_at(gutter);
        painter.rect_filled(gutter, 0.0, tokens.surface);
        painter.line_segment(
            [gutter.right_top(), gutter.right_bottom()],
            egui::Stroke::new(1.0_f32, tokens.border),
        );
        let lines = self.core.document().map_or(0, |d| d.lines.len());
        let header = |row: egui::Rect, glyph: &str, title: &str, note: Option<String>| {
            painter.line_segment(
                [row.left_bottom(), egui::pos2(gutter.right(), row.bottom())],
                egui::Stroke::new(1.0_f32, tokens.border),
            );
            painter.text(
                egui::pos2(gutter.left() + 10.0, row.top() + 8.0),
                egui::Align2::LEFT_TOP,
                format!("{glyph}  {title}"),
                egui::FontId::proportional(12.5),
                tokens.text,
            );
            if let Some(note) = note {
                painter.text(
                    egui::pos2(gutter.left() + 10.0, row.top() + 26.0),
                    egui::Align2::LEFT_TOP,
                    note,
                    egui::FontId::proportional(11.0),
                    tokens.text_weak,
                );
            }
        };
        let row = |r: egui::Rect| {
            egui::Rect::from_min_max(
                egui::pos2(gutter.left(), r.top()),
                egui::pos2(gutter.right(), r.bottom()),
            )
        };
        header(
            row(lane),
            icon::SUBTITLES,
            t!("Subtítulos"),
            Some(tf!("{lines} líneas", lines = lines)),
        );
        header(row(video_track), icon::FILM_STRIP, t!("Vídeo"), None);
        let wave_row = row(egui::Rect::from_min_max(
            wave.left_top(),
            egui::pos2(wave.right(), wave.bottom()),
        ));
        header(wave_row, icon::SPEAKER_HIGH, t!("Audio"), None);
        // Mute or unmute the audio with a click.
        let muted = self.core.volume <= 0.0;
        let mute_rect = egui::Rect::from_min_size(
            egui::pos2(gutter.left() + 10.0, wave.top() + 28.0),
            egui::vec2(88.0, 24.0),
        );
        let response = ui
            .interact(mute_rect, ui.id().with("track-mute"), egui::Sense::click())
            .on_hover_text(if muted {
                t!("Activar el audio")
            } else {
                t!("Silenciar el audio")
            });
        let fill = if muted {
            widgets::blend(tokens.warning, tokens.surface, 0.25)
        } else if response.hovered() {
            tokens.surface_high
        } else {
            tokens.background
        };
        painter.rect_filled(mute_rect, egui::CornerRadius::same(5), fill);
        painter.text(
            mute_rect.center(),
            egui::Align2::CENTER_CENTER,
            format!(
                "{}  {}",
                if muted {
                    icon::SPEAKER_X
                } else {
                    icon::SPEAKER_HIGH
                },
                if muted {
                    t!("Silenciado")
                } else {
                    t!("Silenciar")
                }
            ),
            egui::FontId::proportional(12.0),
            if muted {
                tokens.warning
            } else {
                tokens.text_weak
            },
        );
        if response.clicked() {
            let volume = if muted { 1.0 } else { 0.0 };
            self.apply_transport(Transport::Volume(volume));
        }
    }

    fn timeline_tools(
        &mut self,
        ui: &mut egui::Ui,
        wave: egui::Rect,
        lane_max: f32,
        duration_s: f64,
    ) {
        let tokens = theme::current(ui.ctx());
        let wide = wave.width() >= 520.0;
        let width = if wide { 490.0 } else { 328.0 };
        let rect = egui::Rect::from_min_size(
            egui::pos2(
                (wave.right() - width - 8.0).max(wave.left() + 4.0),
                wave.top() + 4.0,
            ),
            egui::vec2(width, 30.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let (zoom, amp, lane_height) = {
            let panels = &self.settings.settings().panels;
            (self.tl_zoom, panels.wave_amp, panels.lane_height)
        };
        // Span shown by «Zoom to selection»: the waveform selection or, if there is none, the active line.
        let focus: Option<(f64, f64)> = self
            .waveform_selection
            .map(|(s, e)| (s.0 as f64 / 1e6, e.0 as f64 / 1e6))
            .or_else(|| {
                let document = self.core.document()?;
                let active = self.core.selection.active?;
                let line = document.lines.iter().find(|line| line.id == active)?;
                Some((line.start.0 as f64 / 1e6, line.end.0 as f64 / 1e6))
            });
        let mut zoom_range: Option<(f64, f64)> = None;
        let mut split_request = false;
        let mut new_zoom: Option<f32> = None;
        let mut new_amp: Option<f32> = None;
        let mut new_lane: Option<f32> = None;
        egui::Frame::new()
            .fill(tokens.surface.gamma_multiply(0.94))
            .stroke(egui::Stroke::new(1.0_f32, tokens.border))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(4, 1))
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if widgets::icon_button(
                    ui,
                    icon::MAGNIFYING_GLASS_MINUS,
                    t!("Alejar el tiempo (Ctrl + rueda sobre la onda)"),
                    None,
                    true,
                )
                .clicked()
                {
                    new_zoom = Some(zoom / 1.5);
                }
                ui.label(
                    egui::RichText::new(format!("{zoom:.0}×"))
                        .monospace()
                        .size(12.0)
                        .color(tokens.text),
                )
                .on_hover_text(t!("Zoom horizontal (tiempo)"));
                if widgets::icon_button(
                    ui,
                    icon::MAGNIFYING_GLASS_PLUS,
                    t!("Acercar el tiempo (Ctrl + rueda sobre la onda)"),
                    None,
                    true,
                )
                .clicked()
                {
                    new_zoom = Some(zoom * 1.5);
                }
                if widgets::icon_button(
                    ui,
                    icon::ARROWS_IN_LINE_HORIZONTAL,
                    t!("Ver todo el audio"),
                    None,
                    zoom > 1.001,
                )
                .clicked()
                {
                    new_zoom = Some(1.0);
                }
                if widgets::icon_button(
                    ui,
                    icon::SCISSORS,
                    t!("Dividir el subtítulo bajo el cabezal"),
                    None,
                    true,
                )
                .clicked()
                {
                    split_request = true;
                }
                if widgets::icon_button(
                    ui,
                    icon::FRAME_CORNERS,
                    t!("Acercar a la selección (o a la línea activa)"),
                    None,
                    focus.is_some(),
                )
                .clicked()
                {
                    zoom_range = focus;
                }
                ui.separator();
                if widgets::icon_button(
                    ui,
                    icon::ARROWS_IN_LINE_VERTICAL,
                    t!("Reducir la amplitud de la onda (Alt + rueda)"),
                    None,
                    amp > 0.26,
                )
                .clicked()
                {
                    new_amp = Some(amp / 1.25);
                }
                ui.label(
                    egui::RichText::new(format!("{amp:.1}×"))
                        .monospace()
                        .size(12.0)
                        .color(tokens.text),
                )
                .on_hover_text(t!("Zoom vertical (amplitud)"));
                if widgets::icon_button(
                    ui,
                    icon::ARROWS_OUT_LINE_VERTICAL,
                    t!("Aumentar la amplitud de la onda (Alt + rueda)"),
                    None,
                    amp < 7.9,
                )
                .clicked()
                {
                    new_amp = Some(amp * 1.25);
                }
                if wide {
                    ui.separator();
                    if widgets::icon_button(
                        ui,
                        icon::CARET_UP,
                        t!("Pista de diálogos más baja (o arrastra el divisor)"),
                        None,
                        lane_height > 41.0,
                    )
                    .clicked()
                    {
                        new_lane = Some(lane_height - 36.0);
                    }
                    ui.label(
                        egui::RichText::new(format!("{}", icon::ROWS))
                            .size(13.0)
                            .color(tokens.text_weak),
                    )
                    .on_hover_text(t!("Alto de la pista de diálogos"));
                    if widgets::icon_button(
                        ui,
                        icon::CARET_DOWN,
                        t!("Pista de diálogos más alta (o arrastra el divisor)"),
                        None,
                        lane_height + 1.0 < lane_max,
                    )
                    .clicked()
                    {
                        new_lane = Some(lane_height + 36.0);
                    }
                    if widgets::icon_toggle(
                        ui,
                        icon::FILM_STRIP,
                        t!("Ampliar o recoger la pista de diálogos"),
                        None,
                        lane_height > 60.0,
                    )
                    .clicked()
                    {
                        new_lane = Some(if lane_height > 60.0 {
                            LANE_H + 4.0
                        } else {
                            150.0
                        });
                    }
                }
            });
        if split_request {
            let ctx = ui.ctx().clone();
            self.run_command(Command::LineSplitPlayhead, &ctx);
        }
        if let Some((start, end)) = zoom_range {
            self.zoom_timeline_to(start, end, duration_s);
        }
        if let Some(zoom) = new_zoom {
            self.set_timeline_zoom(zoom, 0.5, duration_s);
        }
        if let Some(amp) = new_amp {
            self.settings.settings_mut().panels.wave_amp = amp.clamp(0.25, 8.0);
        }
        if let Some(height) = new_lane {
            self.settings.settings_mut().panels.lane_height = height.clamp(LANE_H, lane_max);
        }
    }

    /// Minimap: the whole duration with the visible window; dragging scrolls.
    fn paint_overview(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        overview: egui::Rect,
        duration_s: f64,
        tokens: &theme::Tokens,
    ) {
        painter.rect_filled(overview, 0.0, tokens.surface);
        painter.line_segment(
            [overview.left_top(), overview.right_top()],
            egui::Stroke::new(1.0_f32, tokens.border),
        );
        let len = duration_s / self.tl_zoom as f64;
        let x0 = overview.left() + (self.tl_start / duration_s) as f32 * overview.width();
        let x1 = overview.left() + ((self.tl_start + len) / duration_s) as f32 * overview.width();
        let window = egui::Rect::from_x_y_ranges(x0..=x1.max(x0 + 6.0), overview.y_range())
            .shrink2(egui::vec2(0.0, 2.0));
        painter.rect(
            window,
            egui::CornerRadius::same(3),
            tokens.accent_soft,
            egui::Stroke::new(1.0_f32, tokens.accent),
            egui::StrokeKind::Inside,
        );
        let response = ui.interact(
            overview,
            ui.id().with("overview"),
            egui::Sense::click_and_drag(),
        );
        if response.clicked() || response.dragged() {
            if let Some(pointer) = response.interact_pointer_pos() {
                let center = ((pointer.x - overview.left()) / overview.width()).clamp(0.0, 1.0)
                    as f64
                    * duration_s;
                self.tl_start = (center - len / 2.0).clamp(0.0, (duration_s - len).max(0.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_lines_go_to_different_rows() {
        let lines = [
            (1, Time(0), Time(2_000_000)),
            (2, Time(1_000_000), Time(3_000_000)),
            (3, Time(2_500_000), Time(4_000_000)),
            (4, Time(5_000_000), Time(6_000_000)),
        ];
        let rows = assign_rows(&lines);
        assert_eq!(rows[&1], 0);
        assert_eq!(rows[&2], 1, "se solapa con la 1");
        assert_eq!(rows[&3], 0, "la fila 0 ya quedó libre");
        assert_eq!(rows[&4], 0);
        assert!(assign_rows(&[]).is_empty());
    }

    #[test]
    fn triple_overlap_never_uses_more_than_two_rows() {
        let lines = [
            (1, Time(0), Time(9_000_000)),
            (2, Time(1_000_000), Time(9_000_000)),
            (3, Time(2_000_000), Time(9_000_000)),
        ];
        let rows = assign_rows(&lines);
        assert!(rows.values().all(|row| *row < 2));
    }

    #[test]
    fn the_expanded_lane_allows_more_rows_for_overlapping_dialogues() {
        let lines: Vec<(u64, Time, Time)> = (0..6)
            .map(|i| (i, Time(i as i64 * 100_000), Time(9_000_000)))
            .collect();
        let few = assign_rows_max(&lines, 2);
        let many = assign_rows_max(&lines, 6);
        assert!(few.values().all(|row| *row < 2));
        let mut rows: Vec<u8> = many.values().copied().collect();
        rows.sort_unstable();
        assert_eq!(
            rows,
            [0, 1, 2, 3, 4, 5],
            "cada diálogo solapado tiene su fila"
        );
    }

    #[test]
    fn laying_out_thousands_of_overlapping_dialogues_in_eight_rows_is_fast() {
        // Wide margin compared with the 16 ms of a frame: the row layout is cached per revision.
        let lines: Vec<(u64, Time, Time)> = (0..5000u64)
            .map(|i| {
                (
                    i,
                    Time(i as i64 * 40_000),
                    Time(i as i64 * 40_000 + 3_000_000),
                )
            })
            .collect();
        let started = std::time::Instant::now();
        let rows = assign_rows_max(&lines, 8);
        let elapsed = started.elapsed();
        assert_eq!(rows.len(), 5000);
        assert!(rows.values().all(|row| *row < 8));
        assert!(elapsed.as_millis() < 100, "demasiado lento: {elapsed:?}");
    }

    #[test]
    fn ruler_step_grows_as_the_view_zooms_out() {
        // 100 px per second → a mark every second (90 px ≈ 0.9 s → 1 s).
        assert_eq!(ruler_step(0.01), 1.0);
        // Very zoomed in: hundredths marks.
        assert_eq!(ruler_step(0.0001), 0.01);
        // One hour in 1000 px.
        assert!(ruler_step(3.6) >= 300.0);
    }

    #[test]
    fn ruler_labels_use_minutes_and_fractions() {
        assert_eq!(ruler_label(0.0, 1.0), "0:00");
        assert_eq!(ruler_label(75.0, 5.0), "1:15");
        assert_eq!(ruler_label(3725.0, 5.0), "1:02:05");
        assert_eq!(ruler_label(3.5, 0.5), "0:03.5");
        assert_eq!(ruler_label(3.25, 0.05), "0:03.25");
    }

    #[test]
    fn snap_picks_the_nearest_target_within_the_radius() {
        let targets = [1_000_000, 2_000_000, 2_050_000];
        assert_eq!(snap_time(1_040_000, &targets, 100_000), 1_000_000);
        assert_eq!(snap_time(2_030_000, &targets, 100_000), 2_050_000);
        assert_eq!(snap_time(1_500_000, &targets, 100_000), 1_500_000);
        assert_eq!(snap_time(5, &[], 100), 5);
    }

    #[test]
    fn dragging_the_start_never_crosses_the_end() {
        let original = (Time(1_000_000), Time(2_000_000));
        let (start, end) = drag_times(DragPart::Start, original, 5_000_000, 0, &[], 0, 10_000_000);
        assert_eq!(end, Time(2_000_000));
        assert_eq!(start, Time(2_000_000 - MIN_LINE_US));
        let (start, _) = drag_times(DragPart::Start, original, -5, 0, &[], 0, 10_000_000);
        assert_eq!(start, Time(0));
    }

    #[test]
    fn dragging_the_end_stays_inside_the_media() {
        let original = (Time(1_000_000), Time(2_000_000));
        let (_, end) = drag_times(DragPart::End, original, 99_000_000, 0, &[], 0, 10_000_000);
        assert_eq!(end, Time(10_000_000));
        let (start, end) = drag_times(DragPart::End, original, 0, 0, &[], 0, 10_000_000);
        assert_eq!(start, Time(1_000_000));
        assert_eq!(end, Time(1_000_000 + MIN_LINE_US));
    }

    #[test]
    fn dragging_the_body_keeps_the_duration_and_snaps() {
        let original = (Time(1_000_000), Time(2_000_000));
        // The pointer grabbed the block 200 ms from its start.
        let (start, end) = drag_times(
            DragPart::Body,
            original,
            3_200_000,
            200_000,
            &[],
            0,
            10_000_000,
        );
        assert_eq!((start, end), (Time(3_000_000), Time(4_000_000)));
        // Snapping on the end edge towards 5 s.
        let (start, end) = drag_times(
            DragPart::Body,
            original,
            3_200_000 + 960_000,
            200_000,
            &[5_000_000],
            100_000,
            10_000_000,
        );
        assert_eq!(end.0 - start.0, 1_000_000);
        assert_eq!(end, Time(5_000_000));
        // It does not go past the video.
        let (start, end) = drag_times(DragPart::Body, original, -9_000_000, 0, &[], 0, 10_000_000);
        assert_eq!((start, end), (Time(0), Time(1_000_000)));
    }
}
