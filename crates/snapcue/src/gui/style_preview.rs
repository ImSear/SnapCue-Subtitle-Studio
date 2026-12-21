//! Preview of a style drawn with **libass**, the same engine that paints the video, so the font,
//! the bold, the italics, the scale, the spacing, the angle and the thickness of the outline and shadow are seen
//! exactly as they will come out. It is only redrawn when the style or the sample text changes.

use super::*;
use snapcue_contracts::{SubtitleRenderer, Time, VideoFrame};
use snapcue_render::LibassRenderer;
use std::hash::{Hash, Hasher};

/// Script scale of the preview: 1280×160 units drawn in 640×80 pixels.
const PLAY_W: u32 = 1280;
const PLAY_H: u32 = 160;
const FRAME_W: u32 = 640;
const FRAME_H: u32 = 80;

#[derive(Default)]
pub(super) struct StylePreviewer {
    /// `None` = not started yet; `Some(None)` = libass is not available (the simple drawing is used).
    renderer: Option<Option<LibassRenderer>>,
    cache: Option<(u64, egui::TextureHandle)>,
}

impl StylePreviewer {
    /// Draws the preview and returns `true`; `false` if there is no libass (the caller draws the fallback).
    /// `style_line` is `Name,Font,Size,...` (without the `Style:` prefix).
    pub(super) fn show(&mut self, ui: &mut egui::Ui, style_line: &str, sample: &str, background: egui::Color32) -> bool {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (style_line, sample, background.to_array()).hash(&mut hasher);
        let key = hasher.finish();
        if self.cache.as_ref().map(|(k, _)| *k) != Some(key) {
            let renderer = self.renderer.get_or_insert_with(|| LibassRenderer::new().ok());
            let Some(renderer) = renderer.as_mut() else { return false };
            let Some(image) = render(renderer, style_line, sample, background) else { return false };
            let texture = ui.ctx().load_texture("style-preview", image, egui::TextureOptions::LINEAR);
            self.cache = Some((key, texture));
        }
        let Some((_, texture)) = &self.cache else { return false };
        let width = ui.available_width();
        let height = width * FRAME_H as f32 / FRAME_W as f32;
        let size = egui::vec2(width, height.clamp(48.0, 120.0));
        ui.add(egui::Image::new((texture.id(), size)).corner_radius(6.0));
        true
    }
}

/// Keeps the style's font, colors, scale, spacing, angle and border, but centers the text
/// and removes the margins (the style's are in the script's resolution and would take it out of the box) and limits the size.
fn centered_for_preview(style_line: &str) -> String {
    let mut fields: Vec<String> = style_line.split(',').map(str::to_owned).collect();
    if fields.len() >= 23 {
        if let Ok(size) = fields[2].trim().parse::<f32>() {
            fields[2] = format!("{}", size.clamp(8.0, 90.0));
        }
        fields[18] = "5".to_owned();
        fields[19] = "0".to_owned();
        fields[20] = "0".to_owned();
        fields[21] = "0".to_owned();
    }
    fields.join(",")
}

fn render(renderer: &mut LibassRenderer, style_line: &str, sample: &str, background: egui::Color32) -> Option<egui::ColorImage> {
    let style_line = centered_for_preview(style_line);
    let style_line = style_line.as_str();
    let name = style_line.split(',').next().unwrap_or("Default").trim().to_owned();
    let ass = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {PLAY_W}\nPlayResY: {PLAY_H}\nScaledBorderAndShadow: yes\nWrapStyle: 2\n\n\
         [V4+ Styles]\nFormat: {}\nStyle: {style_line}\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
         Dialogue: 0,0:00:00.00,0:00:10.00,{name},,0,0,0,,{sample}\n",
        snapcue_editor::default_style_format().join(", ")
    );
    let mut pixels = Vec::with_capacity((FRAME_W * FRAME_H * 4) as usize);
    for _ in 0..FRAME_W * FRAME_H {
        pixels.extend_from_slice(&[background.r(), background.g(), background.b(), 255]);
    }
    let frame = VideoFrame {
        number: 0,
        pts: Time(0),
        width: FRAME_W,
        height: FRAME_H,
        stride: FRAME_W as usize * 4,
        rgba: std::sync::Arc::from(pixels),
    };
    let out = renderer.render(&frame, &ass, Time(1_000_000)).ok()?;
    Some(egui::ColorImage::from_rgba_unmultiplied([FRAME_W as usize, FRAME_H as usize], &out.rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_style_with_large_document_margins_still_shows_its_sample() {
        let Ok(mut renderer) = LibassRenderer::new() else { return };
        let background = egui::Color32::from_rgb(52, 62, 76);
        // Margins and alignment of a 1080p script: they must not leave the box empty.
        let line = "Names,Bebas Neue,60,&H00FFFFFF,&H0007077E,&H00000000,&H96000000,-1,-1,0,0,100,100,0,0,1,2.27,1.14,2,15,15,211,1";
        let image = render(&mut renderer, line, "Texto de ejemplo AaBb 0123", background).expect("render");
        assert!(image.pixels.iter().filter(|p| **p != background).count() > 500);
        assert!(centered_for_preview(line).contains(",5,0,0,0,"));
    }

    #[test]
    fn a_bigger_outline_draws_more_pixels_than_a_thin_one() {
        let Ok(mut renderer) = LibassRenderer::new() else {
            return; // no libass on this machine, nothing to check
        };
        let line = |outline: f32, size: f32| format!("Prueba,Arial,{size},&H00FFFFFF,&H000000FF,&H000000FF,&H80000000,0,0,0,0,100,100,0,0,1,{outline},0,5,20,20,20,1");
        let background = egui::Color32::from_rgb(52, 62, 76);
        let count = |image: &egui::ColorImage| image.pixels.iter().filter(|p| **p != background).count();
        let thin = render(&mut renderer, &line(0.0, 60.0), "Aa Bb", background).expect("render");
        let thick = render(&mut renderer, &line(8.0, 60.0), "Aa Bb", background).expect("render");
        assert!(count(&thick) > count(&thin), "el contorno de 8 dibuja más píxeles que sin contorno");
        // The font size also shows: a bigger text takes more room.
        let small = render(&mut renderer, &line(0.0, 30.0), "Aa Bb", background).expect("render");
        assert!(count(&thin) > count(&small));
    }
}
