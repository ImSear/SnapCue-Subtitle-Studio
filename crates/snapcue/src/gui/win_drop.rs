//! Drag and drop files onto the window: subtitles (`.ass`, `.ssa`, `.srt`) and videos.
//! While dragging a drop zone is shown; on drop each file is opened according to its extension.

use crate::{t, tf};
use super::*;
use egui_phosphor::regular as icon;

/// What a dropped file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropKind {
    Subtitles,
    Video,
    Unknown,
}

const SUBTITLE_EXT: [&str; 5] = ["ass", "ssa", "srt", "vtt", "sbv"];
const VIDEO_EXT: [&str; 18] = [
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "ogv", "mxf", "vob", "divx",
];

/// Classifies by extension, case-insensitive (`.MOV` from the iPhone).
pub(super) fn classify(path: &Path) -> DropKind {
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    if SUBTITLE_EXT.contains(&ext.as_str()) {
        DropKind::Subtitles
    } else if VIDEO_EXT.contains(&ext.as_str()) {
        DropKind::Video
    } else {
        DropKind::Unknown
    }
}

impl SnapCueApp {
    /// Opens whatever is dropped on the window: first the subtitles (it may ask to confirm unsaved
    /// changes) and then the video, which does not touch the document.
    pub(super) fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect());
        if dropped.is_empty() {
            return;
        }
        let subtitles = dropped.iter().find(|p| classify(p) == DropKind::Subtitles).cloned();
        let video = dropped.iter().find(|p| classify(p) == DropKind::Video).cloned();
        if subtitles.is_none() && video.is_none() {
            let names: Vec<String> = dropped
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect();
            self.core.say(
                StatusKind::Warning,
                tf!("No sé abrir «{names}»: suelta un vídeo (mp4, mov, mkv…) o subtítulos (ass, srt)", names = names.join(", ")),
            );
            return;
        }
        if let Some(path) = subtitles {
            self.begin_action(Action::OpenSubtitles(path), ctx);
        }
        if let Some(path) = video {
            self.execute(Action::OpenVideo(path), ctx);
        }
    }

    /// Full-screen drop zone while files are dragged over the window.
    pub(super) fn drop_overlay(&mut self, ctx: &egui::Context) {
        let hovered: Vec<PathBuf> = ctx.input(|i| i.raw.hovered_files.iter().filter_map(|file| file.path.clone()).collect());
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let tokens = theme::current(ctx);
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop-overlay")));
        painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
        let frame = screen.shrink(18.0);
        painter.rect_stroke(
            frame,
            egui::CornerRadius::same(14),
            egui::Stroke::new(2.5_f32, tokens.accent),
            egui::StrokeKind::Inside,
        );
        let kinds: Vec<DropKind> = hovered.iter().map(|p| classify(p)).collect();
        let (glyph, title) = if kinds.iter().any(|k| *k == DropKind::Video) && kinds.iter().any(|k| *k == DropKind::Subtitles) {
            (icon::FILM_STRIP, t!("Suelta para abrir el vídeo y los subtítulos"))
        } else if kinds.iter().any(|k| *k == DropKind::Video) {
            (icon::FILM_STRIP, t!("Suelta para abrir el vídeo"))
        } else if kinds.iter().any(|k| *k == DropKind::Subtitles) {
            (icon::SUBTITLES, t!("Suelta para abrir los subtítulos"))
        } else if hovered.is_empty() {
            (icon::DOWNLOAD_SIMPLE, t!("Suelta un vídeo o unos subtítulos para abrirlos"))
        } else {
            (icon::WARNING, t!("Este tipo de archivo no se puede abrir"))
        };
        let center = screen.center();
        painter.text(center - egui::vec2(0.0, 26.0), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(54.0), tokens.accent);
        painter.text(center + egui::vec2(0.0, 28.0), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(20.0), egui::Color32::WHITE);
        if let Some(name) = hovered.first().and_then(|p| p.file_name()) {
            painter.text(
                center + egui::vec2(0.0, 58.0),
                egui::Align2::CENTER_CENTER,
                name.to_string_lossy(),
                egui::FontId::proportional(13.0),
                egui::Color32::from_gray(200),
            );
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_classified_by_extension_ignoring_case() {
        assert_eq!(classify(Path::new("D:/Videos/Testimonio 3.MOV")), DropKind::Video);
        assert_eq!(classify(Path::new("clip.mkv")), DropKind::Video);
        assert_eq!(classify(Path::new("episodio.ASS")), DropKind::Subtitles);
        assert_eq!(classify(Path::new("sub.srt")), DropKind::Subtitles);
        assert_eq!(classify(Path::new("notas.txt")), DropKind::Unknown);
        assert_eq!(classify(Path::new("sin_extension")), DropKind::Unknown);
    }
}
