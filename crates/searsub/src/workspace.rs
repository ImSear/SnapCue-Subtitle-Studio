//! Workspaces (predefined interface layouts) and the
//! tabs of the side panel. Data only: it does not depend on the window.

use crate::{t};
use egui_phosphor::regular as icon;
use serde::{Deserialize, Serialize};

/// Tabs of the side panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockTab {
    Inspector,
    Styles,
    Layout,
    Fx,
    Tools,
    Timecodes,
    Fonts,
    Ocr,
    Voice,
    Automation,
    Spectrum,
}

impl DockTab {
    pub const ALL: [DockTab; 11] = [
        DockTab::Inspector,
        DockTab::Styles,
        DockTab::Layout,
        DockTab::Fx,
        DockTab::Tools,
        DockTab::Ocr,
        DockTab::Voice,
        DockTab::Timecodes,
        DockTab::Fonts,
        DockTab::Automation,
        DockTab::Spectrum,
    ];

    pub fn title(self) -> &'static str {
        match self {
            DockTab::Inspector => "Inspector",
            DockTab::Styles => t!("Estilos"),
            DockTab::Layout => t!("Posición"),
            DockTab::Fx => t!("Animaciones"),
            DockTab::Tools => t!("Herramientas"),
            DockTab::Timecodes => "Timecodes",
            DockTab::Fonts => t!("Fuentes"),
            DockTab::Ocr => "OCR",
            DockTab::Voice => t!("Voz"),
            DockTab::Automation => t!("Automatización"),
            DockTab::Spectrum => t!("Espectro"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            DockTab::Inspector => icon::SLIDERS_HORIZONTAL,
            DockTab::Styles => icon::PALETTE,
            DockTab::Layout => icon::ARROWS_OUT_CARDINAL,
            DockTab::Fx => icon::SPARKLE,
            DockTab::Tools => icon::WRENCH,
            DockTab::Timecodes => icon::CLOCK,
            DockTab::Fonts => icon::TEXT_AA,
            DockTab::Ocr => icon::SCAN,
            DockTab::Voice => icon::MICROPHONE,
            DockTab::Automation => icon::LIGHTNING,
            DockTab::Spectrum => icon::CHART_BAR,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            DockTab::Inspector => t!("Edición de la línea activa"),
            DockTab::Styles => t!("Crear, editar y aplicar estilos del documento"),
            DockTab::Layout => t!("Posición, tamaño y forma de los subtítulos (varias líneas a la vez)"),
            DockTab::Fx => t!("36 animaciones y presets de karaoke para rótulos, texto y movimiento"),
            DockTab::Tools => t!("Tiempos, buscar/reemplazar y remuestreo"),
            DockTab::Timecodes => t!("Timecodes v1/v2 y navegación por keyframes"),
            DockTab::Fonts => t!("Auditoría de fuentes y recolector"),
            DockTab::Ocr => t!("OCR PP-OCRv5 del fotograma o de una imagen"),
            DockTab::Voice => t!("Transcripción local con whisper.cpp"),
            DockTab::Automation => t!("Macros y filtros de Automation 4"),
            DockTab::Spectrum => t!("Espectro FFT del audio"),
        }
    }
}

/// Predefined interface layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Workspace {
    /// Write and review: table, video and inspector. The «ocr», «voice» and «typesetting» workspaces of earlier versions
    /// no longer exist: they are tools in the side panel (OCR, Voice, Styles) and the video's safe area.
    #[default]
    #[serde(alias = "ocr", alias = "voice", alias = "typesetting")]
    Subtitling,
    /// Sync: large timeline.
    Timing,
    /// Video and subtitles only (below): review and edit with a double click.
    Review,
    /// Editing: large timeline with the dialogue track enlarged above the waveform, like a video editor.
    Edit,
}

/// Sizes and tabs of a workspace.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub subtitles: bool,
    pub video: bool,
    pub dock: bool,
    pub timeline: bool,
    pub subtitles_width: f32,
    pub dock_width: f32,
    pub timeline_height: f32,
    /// Height of the dialogue track of the timeline.
    pub lane_height: f32,
    pub tab: DockTab,
}

impl Workspace {
    pub const ALL: [Workspace; 4] = [
        Workspace::Subtitling,
        Workspace::Review,
        Workspace::Timing,
        Workspace::Edit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Workspace::Subtitling => t!("Subtitulado"),
            Workspace::Timing => "Timing",
            Workspace::Review => t!("Revisión"),
            Workspace::Edit => t!("Montaje"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Workspace::Subtitling => icon::SUBTITLES,
            Workspace::Timing => icon::WAVEFORM,
            Workspace::Review => icon::EYE,
            Workspace::Edit => icon::FILM_STRIP,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Workspace::Subtitling => t!("Tabla, vídeo e inspector para escribir y revisar"),
            Workspace::Timing => t!("Línea de tiempo amplia para sincronizar"),
            Workspace::Review => t!("Solo el vídeo y los subtítulos abajo: doble clic en el vídeo para editar"),
            Workspace::Edit => t!("Línea de tiempo grande: diálogos en pistas sobre la onda, con zoom de tiempo y de amplitud"),
        }
    }

    pub fn layout(self) -> Layout {
        let base = Layout {
            subtitles: true,
            video: true,
            dock: true,
            timeline: true,
            subtitles_width: 460.0,
            dock_width: 360.0,
            timeline_height: 150.0,
            lane_height: 44.0,
            tab: DockTab::Inspector,
        };
        match self {
            Workspace::Subtitling => base,
            Workspace::Timing => Layout {
                subtitles_width: 360.0,
                dock_width: 340.0,
                timeline_height: 290.0,
                ..base
            },
            Workspace::Edit => Layout {
                subtitles_width: 300.0,
                dock_width: 340.0,
                timeline_height: 380.0,
                lane_height: 150.0,
                ..base
            },
            // Video and table only (below): without the side panel or the timeline.
            Workspace::Review => Layout {
                dock: false,
                timeline: false,
                ..base
            },
        }
    }
}

