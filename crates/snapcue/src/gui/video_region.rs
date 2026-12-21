//! Area picker on the video picture, inside the window: the SearOCR panel arms it, the user drags a rectangle over
//! the video and that part of the current frame goes to OCR. Nothing is hidden or moved: the application stays as it is.

use super::*;
use crate::{t, tf};
use snapcue_ai::ppocr::ColorImage;

/// Smallest side of a selection, in screen points; a shorter drag is a click and keeps the picker armed.
const MIN_SIDE: f32 = 6.0;

/// State of the picker.
#[derive(Default)]
pub(super) struct VideoRegionState {
    armed: bool,
    /// Drag in progress: where it started and where the pointer is, in screen points.
    drag: Option<(egui::Pos2, egui::Pos2)>,
}

impl SnapCueApp {
    /// Arms the picker (the video is paused so the frame does not change under the drag).
    pub(super) fn arm_video_region(&mut self) {
        let Some(video) = self.core.video.as_mut() else {
            self.ocr
                .set_error(t!("Abra un vídeo para elegir una zona del fotograma.").to_owned());
            return;
        };
        if video.is_playing() {
            video.pause();
        }
        self.video_region = VideoRegionState { armed: true, drag: None };
    }

    pub(super) fn video_region_armed(&self) -> bool {
        self.video_region.armed
    }

    /// Esc cancels the armed picker.
    pub(super) fn video_region_keys(&mut self, ctx: &egui::Context) {
        if self.video_region.armed
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.video_region = VideoRegionState::default();
            if self.temporal.picking { self.temporal.picking = false; self.temporal.open = true; }
            ctx.request_repaint();
        }
    }

    /// Draws the armed picker over the picture (`rect` is the whole image, `area` what is visible of it), follows the
    /// drag and, when it ends, sends the chosen part of the frame to OCR.
    pub(super) fn video_region_overlay(&mut self, ui: &mut egui::Ui, area: egui::Rect, rect: egui::Rect) {
        if !self.video_region.armed {
            return;
        }
        let visible = rect.intersect(area);
        if visible.width() <= 0.0 || visible.height() <= 0.0 {
            return;
        }
        let tokens = theme::current(ui.ctx());
        let (pressed, released, position) = ui.input(|input| {
            (input.pointer.primary_pressed(), input.pointer.primary_released(), input.pointer.interact_pos())
        });
        if position.is_some_and(|pos| visible.contains(pos)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if pressed {
            if let Some(pos) = position.filter(|pos| visible.contains(*pos)) {
                self.video_region.drag = Some((pos, pos));
            }
        }
        if let (Some((start, _)), Some(pos)) = (self.video_region.drag, position) {
            let clamped = egui::pos2(
                pos.x.clamp(visible.left(), visible.right()),
                pos.y.clamp(visible.top(), visible.bottom()),
            );
            self.video_region.drag = Some((start, clamped));
        }

        let painter = ui.painter_at(area);
        if let Some((start, end)) = self.video_region.drag {
            let selection = egui::Rect::from_two_pos(start, end);
            // The part that is not chosen is dimmed, the chosen one is left as it is.
            let shade = egui::Color32::from_black_alpha(140);
            for part in [
                egui::Rect::from_min_max(visible.min, egui::pos2(visible.right(), selection.top())),
                egui::Rect::from_min_max(egui::pos2(visible.left(), selection.bottom()), visible.max),
                egui::Rect::from_min_max(
                    egui::pos2(visible.left(), selection.top()),
                    egui::pos2(selection.left(), selection.bottom()),
                ),
                egui::Rect::from_min_max(
                    egui::pos2(selection.right(), selection.top()),
                    egui::pos2(visible.right(), selection.bottom()),
                ),
            ] {
                painter.rect_filled(part, egui::CornerRadius::ZERO, shade);
            }
            painter.rect_stroke(
                selection,
                egui::CornerRadius::ZERO,
                egui::Stroke::new(2.0_f32, tokens.accent),
                egui::StrokeKind::Middle,
            );
        }

        let galley = painter.layout_no_wrap(
            t!("Arrastra sobre el vídeo para elegir la zona · Esc cancela").to_owned(),
            egui::FontId::proportional(12.5),
            tokens.text,
        );
        let size = galley.size() + egui::vec2(20.0, 10.0);
        let bg = egui::Rect::from_center_size(egui::pos2(visible.center().x, visible.bottom() - 16.0), size);
        painter.rect_filled(bg, egui::CornerRadius::same(6), tokens.surface);
        painter.rect_stroke(
            bg,
            egui::CornerRadius::same(6),
            egui::Stroke::new(1.0_f32, tokens.border),
            egui::StrokeKind::Inside,
        );
        painter.galley(bg.min + egui::vec2(10.0, 5.0), galley, tokens.text);

        if released {
            if let Some((start, end)) = self.video_region.drag.take() {
                let selection = egui::Rect::from_two_pos(start, end);
                if selection.width() >= MIN_SIDE && selection.height() >= MIN_SIDE {
                    self.video_region = VideoRegionState::default();
                    if self.temporal.picking {
                        self.temporal.pick(rect, selection);
                    } else {
                        self.send_video_region(selection, rect);
                    }
                }
            }
        }
        ui.ctx().request_repaint();
    }

    /// Crops the chosen part (`selection`, screen points over the picture drawn in `rect`) out of the current frame at
    /// its full resolution and hands it to OCR.
    fn send_video_region(&mut self, selection: egui::Rect, rect: egui::Rect) {
        let Some(frame) = self.current_rgba_frame() else {
            self.ocr
                .set_error(t!("Abra un vídeo para elegir una zona del fotograma.").to_owned());
            return;
        };
        let (x, y, width, height) = region_pixels(selection, rect, frame.width, frame.height);
        match crop_color_image(&frame, x, y, width, height) {
            Ok(image) => {
                let label = tf!("zona del vídeo en {time}", time = frame.pts.ass());
                let video_ms = Some(frame.pts.0.max(0) as u64);
                self.remember_capture(&image, label.clone(), video_ms);
                self.ocr.submit_image(image, label, Some(frame.pts));
            }
            Err(message) => self.ocr.set_error(message),
        }
    }
}

/// Screen rectangle over the picture drawn in `rect` → pixels `(x, y, width, height)` of a frame of
/// `frame_width` x `frame_height`, clamped to the frame and at least one pixel wide and tall.
pub(super) fn region_pixels(
    selection: egui::Rect,
    rect: egui::Rect,
    frame_width: u32,
    frame_height: u32,
) -> (u32, u32, u32, u32) {
    let scale_x = frame_width as f32 / rect.width().max(1.0);
    let scale_y = frame_height as f32 / rect.height().max(1.0);
    let x0 = ((selection.left() - rect.left()) * scale_x).round().clamp(0.0, frame_width as f32) as u32;
    let y0 = ((selection.top() - rect.top()) * scale_y).round().clamp(0.0, frame_height as f32) as u32;
    let x1 = ((selection.right() - rect.left()) * scale_x)
        .round()
        .clamp(x0 as f32, frame_width as f32) as u32;
    let y1 = ((selection.bottom() - rect.top()) * scale_y)
        .round()
        .clamp(y0 as f32, frame_height as f32) as u32;
    let width = (x1 - x0).max(1).min(frame_width.saturating_sub(x0).max(1));
    let height = (y1 - y0).max(1).min(frame_height.saturating_sub(y0).max(1));
    (x0.min(frame_width.saturating_sub(1)), y0.min(frame_height.saturating_sub(1)), width, height)
}

/// The RGB crop `(x, y, width, height)` of an RGBA frame (honouring its stride).
pub(super) fn crop_color_image(
    frame: &VideoFrame,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<ColorImage, String> {
    let row_bytes = frame.width as usize * 4;
    if frame.stride < row_bytes || frame.rgba.len() < frame.stride * frame.height as usize {
        return Err(tf!("fotograma incompleto: {bytes} bytes", bytes = frame.rgba.len()));
    }
    if x + width > frame.width || y + height > frame.height || width == 0 || height == 0 {
        return Err(t!("La zona elegida queda fuera del fotograma.").to_owned());
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for row in y..y + height {
        let start = row as usize * frame.stride + x as usize * 4;
        for pixel in frame.rgba[start..start + width as usize * 4].chunks_exact(4) {
            rgb.extend_from_slice(&pixel[..3]);
        }
    }
    ColorImage::from_rgb8(width, height, rgb).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_selection_over_the_picture_maps_to_frame_pixels() {
        // A 1920x1080 frame drawn at half size in a rectangle that starts at (100, 50).
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(960.0, 540.0));
        let selection = egui::Rect::from_min_max(egui::pos2(200.0, 150.0), egui::pos2(400.0, 250.0));
        assert_eq!(region_pixels(selection, rect, 1920, 1080), (200, 200, 400, 200));
        // Dragged past the picture: clamped to the frame.
        let outside = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(5000.0, 5000.0));
        assert_eq!(region_pixels(outside, rect, 1920, 1080), (0, 0, 1920, 1080));
    }

    #[test]
    fn the_crop_takes_the_chosen_rows_and_drops_the_alpha() {
        // 3x2 frame with a stride of 16 bytes (12 of pixels and 4 of padding per row).
        let mut rgba = vec![0u8; 32];
        for (index, pixel) in (0..6).zip(0u8..) {
            let (row, column) = (index / 3, index % 3);
            let offset = row * 16 + column * 4;
            rgba[offset..offset + 4].copy_from_slice(&[pixel * 10, pixel * 10 + 1, pixel * 10 + 2, 255]);
        }
        let frame = VideoFrame { number: 0, pts: Time(0), width: 3, height: 2, stride: 16, rgba: Arc::from(rgba) };
        let cut = crop_color_image(&frame, 1, 1, 2, 1).expect("crop");
        assert_eq!((cut.width, cut.height), (2, 1));
        assert_eq!(cut.rgb, vec![40, 41, 42, 50, 51, 52]);
        assert!(crop_color_image(&frame, 2, 0, 2, 1).is_err(), "outside the frame");
    }
}
