//! Colour eyedropper and copy/paste for the colour swatches.
//!
//! The eyedropper arms one colour slot and samples the video frame under the
//! pointer. The copy/paste menu works on the hexadecimal text shared with other
//! programs (`#RRGGBB`) and also accepts the ASS `&HBBGGRR&` spelling.

use super::*;
use crate::linecolor::ColorSlot;
use crate::t;
use egui_phosphor::regular as icon;

/// Colour slot of the style draft that an eyedropper can fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StyleColorField {
    Primary,
    Secondary,
    Outline,
    Back,
}

/// Where a colour taken from the video is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColorPickTarget {
    /// Per-line override tag of the edit area (`\1c`, `\2c`, `\3c` or `\4c`).
    EditAreaSlot(ColorSlot),
    /// Field of the style draft shown by the Styles tab.
    StyleDraft(StyleColorField),
    /// Colour of an animation parameter.
    FxColor(&'static str),
}

/// State of the armed eyedropper.
#[derive(Default)]
pub(super) struct ColorPickState {
    pub target: Option<ColorPickTarget>,
    pub armed: bool,
    /// The click that armed the picker belongs to the button, not to the video.
    pub ignore_click: bool,
    /// Last rectangle of the image (screen points), used by the pointer mapping.
    pub image_rect: Option<egui::Rect>,
}

/// Actions gathered while drawing the style colour row.
#[derive(Default)]
pub(super) struct DraftColorActions {
    /// Eyedropper pressed for this field.
    pub arm: Option<StyleColorField>,
    /// Invalid clipboard text to show as a notice.
    pub message: Option<String>,
}

impl SnapCueApp {
    /// Arms the picker for `target`.
    pub(super) fn arm_color_pick(&mut self, target: ColorPickTarget) {
        self.color_pick.target = Some(target);
        self.color_pick.armed = true;
        self.color_pick.ignore_click = true;
    }

    /// Disarms the picker without changing any colour.
    pub(super) fn disarm_color_pick(&mut self) {
        self.color_pick.armed = false;
        self.color_pick.target = None;
    }

    pub(super) fn color_pick_armed(&self) -> bool {
        self.color_pick.armed
    }

    /// Esc cancels the armed picker.
    pub(super) fn color_pick_keys(&mut self, ctx: &egui::Context) {
        if !self.color_pick.armed {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.disarm_color_pick();
            ctx.request_repaint();
        }
    }

    /// Small eyedropper button next to a colour swatch.
    pub(super) fn color_pick_eyedropper(
        &mut self,
        ui: &mut egui::Ui,
        target: ColorPickTarget,
    ) -> egui::Response {
        let response = eyedropper_button(ui);
        if response.clicked() {
            self.arm_color_pick(target);
        }
        response
    }

    /// Applies a colour to the slot that was armed.
    pub(super) fn apply_color_to_target(&mut self, target: ColorPickTarget, rgb: [u8; 3]) {
        match target {
            ColorPickTarget::EditAreaSlot(slot) => {
                self.apply_line_colors(Some((slot, Some(rgb))), false);
            }
            ColorPickTarget::StyleDraft(field) => {
                let color = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                match field {
                    StyleColorField::Primary => self.styles_ed.draft.primary = color,
                    StyleColorField::Secondary => self.styles_ed.draft.secondary = color,
                    StyleColorField::Outline => self.styles_ed.draft.outline_color = color,
                    StyleColorField::Back => self.styles_ed.draft.back = color,
                }
            }
            ColorPickTarget::FxColor(id) => {
                self.fx.colors.insert(id.to_owned(), rgb);
            }
        }
    }

    /// Draws the armed picker over the image, applies the click and samples the pixel.
    pub(super) fn color_pick_overlay(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        rect: egui::Rect,
        _response: &egui::Response,
    ) {
        self.color_pick.image_rect = Some(rect);
        if !self.color_pick.armed {
            return;
        }
        let tokens = theme::current(ui.ctx());
        if self.color_pick.ignore_click {
            // The release that armed the picker happened on its button.
            self.color_pick.ignore_click = false;
        } else if ui.input(|input| input.pointer.any_click()) {
            let primary = ui.input(|input| input.pointer.primary_clicked());
            let click = ui.input(|input| input.pointer.interact_pos());
            let Some(pos) = click else {
                self.disarm_color_pick();
                return;
            };
            if primary && rect.contains(pos) {
                if let (Some(frame), Some(target)) =
                    (self.current_rgba_frame(), self.color_pick.target)
                {
                    if let Some(rgb) = sample_frame_at(&frame, rect, pos) {
                        self.apply_color_to_target(target, rgb);
                    }
                }
            }
            self.disarm_color_pick();
            return;
        }

        let pointer = ui.input(|input| input.pointer.hover_pos());
        if let Some(pos) = pointer.filter(|pos| rect.contains(*pos)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            if let Some(frame) = self.current_rgba_frame() {
                if let Some(rgb) = sample_frame_at(&frame, rect, pos) {
                    draw_sample(ui.painter_at(area), pos, rect.intersect(area), rgb);
                }
            }
        }

        let visible = rect.intersect(area);
        if visible.width() > 0.0 && visible.height() > 0.0 {
            let painter = ui.painter_at(area);
            let galley = painter.layout_no_wrap(
                t!("Haz clic en el vídeo para tomar el color · Esc cancela").to_owned(),
                egui::FontId::proportional(12.5),
                tokens.text,
            );
            let size = galley.size() + egui::vec2(20.0, 10.0);
            let bg = egui::Rect::from_center_size(
                egui::pos2(visible.center().x, visible.bottom() - 16.0),
                size,
            );
            painter.rect_filled(bg, egui::CornerRadius::same(6), tokens.surface);
            painter.rect_stroke(
                bg,
                egui::CornerRadius::same(6),
                egui::Stroke::new(1.0_f32, tokens.border),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                bg.min + egui::vec2(10.0, 5.0),
                galley,
                tokens.text,
            );
        }
    }
}

/// `#RRGGBB` (uppercase) of an RGB colour.
pub(super) fn hex_text(rgb: [u8; 3]) -> String {
    super::color_editor::hex_text(rgb)
}

/// Reads any of the colour codes accepted by the editor.
pub(super) fn parse_color_text(text: &str) -> Option<[u8; 3]> {
    super::color_editor::parse_color(text)
}

/// Screen point → pixel of the video image (the image is drawn in `rect`).
pub(super) fn screen_to_pixel(
    pos: egui::Pos2,
    rect: egui::Rect,
    frame_size: [usize; 2],
) -> Option<[usize; 2]> {
    if frame_size[0] == 0
        || frame_size[1] == 0
        || rect.width() <= 0.0
        || rect.height() <= 0.0
        || !rect.contains(pos)
    {
        return None;
    }
    let u = (pos.x - rect.left()) / rect.width();
    let v = (pos.y - rect.top()) / rect.height();
    let x = ((u * frame_size[0] as f32) as usize).min(frame_size[0] - 1);
    let y = ((v * frame_size[1] as f32) as usize).min(frame_size[1] - 1);
    Some([x, y])
}

/// RGBA pixel at `pixel` of the frame.
pub(super) fn sample_pixel(frame: &VideoFrame, pixel: [usize; 2]) -> Option<[u8; 3]> {
    let [x, y] = pixel;
    if x >= frame.width as usize || y >= frame.height as usize {
        return None;
    }
    if frame.stride < frame.width as usize * 4 {
        return None;
    }
    let offset = y * frame.stride + x * 4;
    let bytes = frame.rgba.get(offset..offset + 3)?;
    Some([bytes[0], bytes[1], bytes[2]])
}

/// Samples the frame pixel under a screen point.
pub(super) fn sample_frame_at(
    frame: &VideoFrame,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<[u8; 3]> {
    let pixel = screen_to_pixel(pos, rect, [frame.width as usize, frame.height as usize])?;
    sample_pixel(frame, pixel)
}

/// Small eyedropper button.
pub(super) fn eyedropper_button(ui: &mut egui::Ui) -> egui::Response {
    let response = ui.add(
        egui::Button::new(egui::RichText::new(icon::EYEDROPPER).size(14.0))
            .frame(false)
            .min_size(egui::vec2(20.0, 20.0)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            t!("Tomar un color del vídeo"),
        )
    });
    response.on_hover_text(t!("Tomar un color del vídeo"))
}

/// Clipboard text: the paste event of this frame (tests) or the system clipboard.
pub(super) fn clipboard_color_text(ctx: &egui::Context) -> Option<String> {
    let pasted = ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Paste(text) => Some(text.clone()),
            _ => None,
        })
    });
    #[cfg(not(test))]
    let pasted = pasted.or_else(|| arboard::Clipboard::new().ok()?.get_text().ok());
    pasted
}

/// Floating swatch and `#RRGGBB` next to the cursor.
fn draw_sample(
    painter: egui::Painter,
    cursor: egui::Pos2,
    area: egui::Rect,
    rgb: [u8; 3],
) {
    let galley = painter.layout_no_wrap(
        hex_text(rgb),
        egui::FontId::monospace(12.0),
        egui::Color32::WHITE,
    );
    let swatch = 16.0;
    let pad = 6.0;
    let size = egui::vec2(
        swatch + 6.0 + galley.size().x + pad * 2.0,
        galley.size().y.max(swatch) + pad * 2.0,
    );
    let mut pos = cursor + egui::vec2(16.0, 16.0);
    if pos.x + size.x > area.right() {
        pos.x = cursor.x - size.x - 16.0;
    }
    if pos.y + size.y > area.bottom() {
        pos.y = cursor.y - size.y - 16.0;
    }
    pos.x = pos.x.max(area.left());
    pos.y = pos.y.max(area.top());
    let bg = egui::Rect::from_min_size(pos, size);
    painter.rect_filled(
        bg,
        egui::CornerRadius::same(5),
        egui::Color32::from_black_alpha(220),
    );
    painter.rect_stroke(
        bg,
        egui::CornerRadius::same(5),
        egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(60)),
        egui::StrokeKind::Inside,
    );
    let swatch_rect =
        egui::Rect::from_min_size(bg.min + egui::vec2(pad, pad), egui::vec2(swatch, swatch));
    painter.rect_filled(
        swatch_rect,
        egui::CornerRadius::same(2),
        egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
    );
    painter.galley(
        egui::pos2(
            swatch_rect.right() + 6.0,
            bg.center().y - galley.size().y / 2.0,
        ),
        galley,
        egui::Color32::WHITE,
    );
}

/// Label of the style colour field.
pub(super) fn style_field_label(field: StyleColorField) -> &'static str {
    match field {
        StyleColorField::Primary => t!("Texto"),
        StyleColorField::Secondary => t!("Karaoke"),
        StyleColorField::Outline => t!("Contorno"),
        StyleColorField::Back => t!("Sombra"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn frame(pixels: &[[u8; 4]], width: u32, height: u32) -> VideoFrame {
        let rgba: Vec<u8> = pixels.iter().flat_map(|p| p.iter().copied()).collect();
        VideoFrame {
            number: 0,
            pts: Time(0),
            width,
            height,
            stride: width as usize * 4,
            rgba: Arc::from(rgba),
        }
    }

    #[test]
    fn hex_text_is_uppercase_with_hash() {
        assert_eq!(hex_text([0, 0x12, 0xFF]), "#0012FF");
    }

    #[test]
    fn parse_accepts_the_documented_forms() {
        assert_eq!(parse_color_text("#12AB34"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color_text("12ab34"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color_text("#F0A"), Some([0xFF, 0x00, 0xAA]));
        assert_eq!(parse_color_text(" rgb(1, 2, 3) "), Some([1, 2, 3]));
        assert_eq!(parse_color_text("rgb(300,0,0)"), None);
        assert_eq!(parse_color_text("#12345"), None);
        assert_eq!(parse_color_text("not a colour"), None);
    }

    #[test]
    fn parse_uses_ass_bgr_order_and_ignores_the_alpha() {
        // &HBBGGRR: BB=00, GG=00, RR=FF → red.
        assert_eq!(parse_color_text("&H0000FF&"), Some([0xFF, 0, 0]));
        assert_eq!(parse_color_text("&HFF0000"), Some([0, 0, 0xFF]));
        // &H00BBGGRR&: AA=00, BB=11, GG=22, RR=33.
        assert_eq!(parse_color_text("&H00112233&"), Some([0x33, 0x22, 0x11]));
        assert_eq!(parse_color_text("&H112233&"), Some([0x33, 0x22, 0x11]));
    }

    #[test]
    fn the_screen_point_maps_to_the_middle_pixel_of_a_known_rectangle() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
        assert_eq!(screen_to_pixel(rect.center(), rect, [100, 50]), Some([50, 25]));
        assert_eq!(
            screen_to_pixel(egui::pos2(199.0, 99.0), rect, [100, 50]),
            Some([99, 49])
        );
        assert_eq!(
            screen_to_pixel(egui::pos2(201.0, 99.0), rect, [100, 50]),
            None
        );
        assert_eq!(screen_to_pixel(rect.center(), rect, [0, 50]), None);
    }

    #[test]
    fn a_pixel_is_read_from_the_frame_rgba_buffer() {
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let white = [255, 255, 255, 255];
        let image = frame(&[red, green, blue, white], 2, 2);
        assert_eq!(sample_pixel(&image, [0, 0]), Some([255, 0, 0]));
        assert_eq!(sample_pixel(&image, [1, 1]), Some([255, 255, 255]));
        assert_eq!(sample_pixel(&image, [2, 0]), None);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(20.0, 20.0));
        assert_eq!(sample_frame_at(&image, rect, egui::pos2(1.0, 1.0)), Some([255, 0, 0]));
        assert_eq!(
            sample_frame_at(&image, rect, egui::pos2(11.0, 11.0)),
            Some([255, 255, 255])
        );
    }
}
