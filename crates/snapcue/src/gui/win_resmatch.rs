//! Question when the script resolution (`PlayRes`) differs from the video's: a script of 1920×1080 over a vertical
//! 1080×1920 video (libass scales the text and borders by the ratio between both resolutions, so with different shapes
//! the letters come out distorted), or a 3840×2160 script over a 1920×1080 video (it looks the same, but the numbers the
//! script holds do not match the picture). It offers to fit the script to the video (resampling styles, margins and
//! tags) or to leave it as it is.

use crate::{t, tf};
use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;
use snapcue_editor::{AspectMode, ResampleOptions, play_res, resample_document};

/// Shape difference (width/height ratio) from which a warning is shown.
const ASPECT_TOLERANCE: f32 = 0.02;

/// Pending warning to answer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ResPrompt {
    pub script: (u32, u32),
    pub video: (u32, u32),
}

/// `true` if the script and the video resolutions are known and differ (in size or in shape).
pub(super) fn resolutions_differ(script: (u32, u32), video: (u32, u32)) -> bool {
    script.0 != 0 && script.1 != 0 && video.0 != 0 && video.1 != 0 && script != video
}

/// `true` if both resolutions have different shapes (not just a different size).
pub(super) fn shapes_differ(script: (u32, u32), video: (u32, u32)) -> bool {
    if script.0 == 0 || script.1 == 0 || video.0 == 0 || video.1 == 0 {
        return false;
    }
    let a = script.0 as f32 / script.1 as f32;
    let b = video.0 as f32 / video.1 as f32;
    ((a - b) / b).abs() > ASPECT_TOLERANCE
}

impl SnapCueApp {
    /// Key under which the decision to leave a script as it is is remembered: the script's file and both sizes.
    fn resample_key(path: &std::path::Path, script: (u32, u32), video: (u32, u32)) -> String {
        format!("{}|{}x{}|{}x{}", path.display().to_string().to_lowercase(), script.0, script.1, video.0, video.1)
    }

    /// Remembers (for good) that this script is left as it is for this video size.
    fn remember_leaving_alone(&mut self, script: (u32, u32), video: (u32, u32)) {
        self.res_dismissed.push((script, video));
        if let Some(path) = self.core.document_path() {
            let key = Self::resample_key(&path, script, video);
            let list = &mut self.settings.settings_mut().resample_left_alone;
            if !list.contains(&key) {
                list.push(key);
                // Old entries go first when the list grows too long.
                if list.len() > 300 {
                    list.remove(0);
                }
            }
        }
    }

    /// Checks (once per video and script) whether the resolutions do not match and a warning is needed.
    pub(super) fn check_resolution_match(&mut self) {
        if self.res_prompt.is_some() || !self.settings.settings().ask_resample {
            return;
        }
        // Switching tabs, the document changes before its video does: only a pair that belongs together is compared.
        if !self.core.video_is_the_documents() {
            return;
        }
        let (Some(video), Some(document)) = (self.core.video.as_ref(), self.core.document()) else {
            return;
        };
        if document.lines.is_empty() {
            return;
        }
        let info = video.info();
        let video_res = (info.width, info.height);
        let script_res = play_res(document).unwrap_or((384, 288));
        let key = (self.core.video_generation(), script_res, video_res);
        if self.res_checked == Some(key) {
            return;
        }
        self.res_checked = Some(key);
        let remembered = self.core.document_path().is_some_and(|path| {
            self.settings
                .settings()
                .resample_left_alone
                .contains(&Self::resample_key(&path, script_res, video_res))
        });
        if resolutions_differ(script_res, video_res) && !remembered && !self.res_dismissed.contains(&(script_res, video_res)) {
            self.res_prompt = Some(ResPrompt { script: script_res, video: video_res });
        }
    }

    pub(super) fn resolution_match_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.res_prompt else { return };
        let tokens = theme::current(ctx);
        let mut adjust = false;
        let mut keep = false;
        let mut details = false;
        let response = widgets::modal(ctx, "dialog-res-match", icon::ARROWS_OUT, t!("La resolución del guion no coincide con el vídeo"), tokens.warning, 540.0, |ui| {
            if shapes_differ(prompt.script, prompt.video) {
                ui.label(tf!(
                    "El guion está hecho para {script_w}×{script_h} y el vídeo mide {video_w}×{video_h}. Con formas distintas el texto sale deformado y los contornos y las sombras no se ven como los configuraste.",
                    script_w = prompt.script.0, script_h = prompt.script.1, video_w = prompt.video.0, video_h = prompt.video.1
                ));
            } else {
                ui.label(tf!(
                    "El guion está hecho para {script_w}×{script_h} y el vídeo mide {video_w}×{video_h}. Se ve igual, pero ajustar el guion a la resolución del vídeo hace que los tamaños, márgenes y posiciones que ves al editar coincidan con la imagen.",
                    script_w = prompt.script.0, script_h = prompt.script.1, video_w = prompt.video.0, video_h = prompt.video.1
                ));
            }
            ui.add_space(theme::space::SM);
            ui.label(
                egui::RichText::new(t!("Ajustar cambia la resolución del guion y escala estilos, márgenes, posiciones y etiquetas; se puede deshacer con un solo Ctrl+Z."))
                    .size(12.0)
                    .color(tokens.text_weak),
            );
            ui.add_space(theme::space::MD);
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_button(ui, &tf!("Ajustar el guion a {w}×{h}", w = prompt.video.0, h = prompt.video.1)).clicked() {
                    adjust = true;
                }
                if ui.button(t!("Más opciones…")).on_hover_text(t!("Abre el remuestreo con todas las opciones")).clicked() {
                    details = true;
                }
                if ui.button(t!("Dejarlo como está")).clicked() {
                    keep = true;
                }
            });
        });
        if adjust {
            let options = ResampleOptions { aspect: AspectMode::Stretch, ..ResampleOptions::new(prompt.script, prompt.video) };
            let mut report = None;
            self.core.transform_document(&tf!("Ajustar el guion a {w}×{h}", w = prompt.video.0, h = prompt.video.1), |doc| {
                report = Some(resample_document(doc, &options));
            });
            self.core.say(
                StatusKind::Info,
                tf!("Guion ajustado a {w}×{h} ({styles} estilos y {lines} líneas remuestreados)", w = prompt.video.0, h = prompt.video.1, styles = report.as_ref().map_or(0, |r| r.styles_changed), lines = report.as_ref().map_or(0, |r| r.lines_changed)),
            );
            self.res_prompt = None;
            self.arm_overlay_refresh();
        } else if details {
            self.open_resample_dialog();
            self.res_dismissed.push((prompt.script, prompt.video));
            self.res_prompt = None;
            self.arm_overlay_refresh();
        } else if keep || response.should_close() {
            self.remember_leaving_alone(prompt.script, prompt.video);
            self.res_prompt = None;
            self.arm_overlay_refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_different_shape_triggers_the_warning() {
        assert!(shapes_differ((1920, 1080), (1080, 1920)), "horizontal sobre vertical");
        assert!(shapes_differ((384, 288), (1920, 1080)), "4:3 sobre 16:9");
        assert!(!shapes_differ((1280, 720), (1920, 1080)), "misma forma, otro tamaño: libass lo escala bien");
        assert!(!shapes_differ((1920, 1080), (1920, 1080)));
        assert!(!shapes_differ((0, 0), (1920, 1080)), "sin datos no se avisa");
    }

    #[test]
    fn any_difference_of_resolution_asks_whether_to_resample() {
        assert!(resolutions_differ((3840, 2160), (1920, 1080)), "mismo formato, otro tamaño: también se pregunta");
        assert!(resolutions_differ((1920, 1080), (3840, 2160)));
        assert!(resolutions_differ((1920, 1080), (1080, 1920)));
        assert!(!resolutions_differ((1920, 1080), (1920, 1080)));
        assert!(!resolutions_differ((0, 0), (1920, 1080)), "sin datos no se pregunta");
        assert!(!shapes_differ((3840, 2160), (1920, 1080)), "la forma es la misma: el texto del aviso cambia");
    }
}
