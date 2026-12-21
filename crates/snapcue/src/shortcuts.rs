//! Keyboard shortcuts with contexts and user customization
//! (`%APPDATA%/SnapCue/hotkeys.json`, which stores only the differences from the factory defaults).
//!
//! The factory values are those in the Shortcuts help (contexts `Default`, `Audio`, `Video`,
//! `Subtitle Grid` and `Subtitle Edit Box`). Notes:
//!
//! - egui does not distinguish the numeric keypad from the number row; the physical state of the key is queried
//!   (`numpad.rs`) so that they can be bound separately («Num 1»).
//! - Contexts are resolved by focus and pointer position, and they **add to** the `Default` context.
//! - Combinations with more modifiers are resolved before simpler ones.

use crate::{t, tf};
use eframe::egui;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Keyboard context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Context {
    /// Always available (general commands live here).
    Default,
    /// Pointer over the waveform / spectrum.
    Audio,
    /// Pointer over the video.
    Video,
    /// Pointer over the subtitle table.
    SubtitleGrid,
    /// A text field has focus.
    SubtitleEditBox,
}

impl Context {
    /// Name in the file.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::SubtitleGrid => "Subtitle Grid",
            Self::SubtitleEditBox => "Subtitle Edit Box",
        }
    }

    pub const ALL: [Context; 5] = [
        Context::Default,
        Context::Audio,
        Context::Video,
        Context::SubtitleGrid,
        Context::SubtitleEditBox,
    ];
}

/// Application command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Command {
    // File
    SubtitleNew,
    SubtitleOpen,
    SubtitleSave,
    SubtitleSaveAs,
    AppExit,
    // Edit
    EditUndo,
    EditRedo,
    LineCut,
    LineCopy,
    LinePaste,
    LinePasteOver,
    LineDelete,
    LineDuplicate,
    LineInsert,
    LineSplitBefore,
    LineSplitAfter,
    LineSplitPlayhead,
    LineJoin,
    LineToggleComment,
    LineMoveUp,
    LineMoveDown,
    SubtitleSelectAll,
    SelectBy,
    SubtitleFind,
    SubtitleFindNext,
    SubtitleFindPrev,
    EditFindReplace,
    // Timing
    TimeShift,
    TimeSnapStartVideo,
    TimeSnapEndVideo,
    TimeSnapBothVideo,
    // Video
    VideoPlay,
    VideoStop,
    VideoJumpStart,
    VideoJumpEnd,
    VideoLineStart,
    VideoLineEnd,
    VideoOpen,
    VideoJump,
    VideoZoomIn,
    VideoZoomOut,
    VideoZoomFit,
    VideoZoomActual,
    VideoPlayer,
    VideoFocusSeek,
    VideoFramePrev,
    VideoFrameNext,
    VideoFramePrevKeyframe,
    VideoFrameNextKeyframe,
    VideoFramePrevBoundary,
    VideoFrameNextBoundary,
    VideoFramePrevLarge,
    VideoFrameNextLarge,
    VideoSaveFrame,
    VideoCopyFrame,
    PlayheadPrevLine,
    PlayheadNextLine,
    CopyPlayheadTime,
    TimelineZoomSelection,
    // Audio
    AudioPlaySelection,
    AudioPlayToggle,
    AudioVolumeUp,
    AudioVolumeDown,
    AudioMute,
    // Table
    GridLinePrev,
    GridLineNext,
    SelectionPrev,
    SelectionNext,
    WarningPrev,
    WarningNext,
    // Tools and panels
    ToolStyles,
    ToolLayout,
    ToolFx,
    VideoLayoutTool,
    ToolResample,
    ToolTimecodes,
    ToolFonts,
    ToolTools,
    ToolVoice,
    ToolOcr,
    ToolTemporal,
    ToolReview,
    OcrCurrentFrame,
    OcrScreenPicker,
    ToolStyleManager,
    ToolAutomation,
    ViewToggleVideo,
    ViewToggleSubtitles,
    ViewToggleWaveform,
    ViewToggleSpectrum,
    ViewToggleEditArea,
    ViewToggleDock,
    WorkspaceSubtitling,
    WorkspaceTiming,
    WorkspaceReview,
    WorkspaceEdit,
    // Help
    HelpContents,
    AppOptions,
}

impl Command {
    /// Stable identifier.
    pub fn id(self) -> &'static str {
        match self {
            Self::SubtitleNew => "subtitle/new",
            Self::SubtitleOpen => "subtitle/open",
            Self::SubtitleSave => "subtitle/save",
            Self::SubtitleSaveAs => "subtitle/save/as",
            Self::AppExit => "app/exit",
            Self::EditUndo => "edit/undo",
            Self::EditRedo => "edit/redo",
            Self::LineCut => "edit/line/cut",
            Self::LineCopy => "edit/line/copy",
            Self::LinePaste => "edit/line/paste",
            Self::LinePasteOver => "edit/line/paste/over",
            Self::LineDelete => "edit/line/delete",
            Self::LineDuplicate => "edit/line/duplicate",
            Self::LineInsert => "edit/line/insert",
            Self::LineSplitBefore => "edit/line/split/before",
            Self::LineSplitAfter => "edit/line/split/after",
            Self::LineSplitPlayhead => "edit/line/split/playhead",
            Self::LineJoin => "edit/line/join",
            Self::LineToggleComment => "edit/line/comment",
            Self::LineMoveUp => "grid/move/up",
            Self::LineMoveDown => "grid/move/down",
            Self::SubtitleSelectAll => "subtitle/select/all",
            Self::SelectBy => "subtitle/select/by",
            Self::SubtitleFind => "subtitle/find",
            Self::SubtitleFindNext => "subtitle/find/next",
            Self::SubtitleFindPrev => "subtitle/find/prev",
            Self::EditFindReplace => "edit/find_replace",
            Self::TimeShift => "time/shift",
            Self::TimeSnapStartVideo => "time/snap/start_video",
            Self::TimeSnapEndVideo => "time/snap/end_video",
            Self::TimeSnapBothVideo => "time/snap/both_video",
            Self::VideoPlay => "video/play",
            Self::VideoStop => "audio/stop",
            Self::VideoJumpStart => "video/jump/start",
            Self::VideoJumpEnd => "video/jump/end",
            Self::VideoLineStart => "video/line/start",
            Self::VideoLineEnd => "video/line/end",
            Self::VideoOpen => "video/open",
            Self::VideoJump => "video/jump",
            Self::VideoZoomIn => "video/zoom/in",
            Self::VideoZoomOut => "video/zoom/out",
            Self::VideoZoomFit => "video/zoom/fit",
            Self::VideoZoomActual => "video/zoom/actual",
            Self::VideoPlayer => "video/player",
            Self::VideoFocusSeek => "video/focus_seek",
            Self::VideoFramePrev => "video/frame/prev",
            Self::VideoFrameNext => "video/frame/next",
            Self::VideoFramePrevKeyframe => "video/frame/prev/keyframe",
            Self::VideoFrameNextKeyframe => "video/frame/next/keyframe",
            Self::VideoFramePrevBoundary => "video/frame/prev/boundary",
            Self::VideoFrameNextBoundary => "video/frame/next/boundary",
            Self::VideoFramePrevLarge => "video/frame/prev/large",
            Self::VideoFrameNextLarge => "video/frame/next/large",
            Self::VideoSaveFrame => "video/frame/save",
            Self::VideoCopyFrame => "video/frame/copy",
            Self::PlayheadPrevLine => "video/playhead/prev",
            Self::PlayheadNextLine => "video/playhead/next",
            Self::CopyPlayheadTime => "video/time/copy",
            Self::TimelineZoomSelection => "timeline/zoom/selection",
            Self::AudioPlaySelection => "audio/play/selection",
            Self::AudioPlayToggle => "audio/play/toggle",
            Self::AudioVolumeUp => "audio/volume/up",
            Self::AudioVolumeDown => "audio/volume/down",
            Self::AudioMute => "audio/mute",
            Self::GridLinePrev => "grid/line/prev",
            Self::GridLineNext => "grid/line/next",
            Self::SelectionPrev => "grid/selection/prev",
            Self::SelectionNext => "grid/selection/next",
            Self::WarningPrev => "subtitle/warning/prev",
            Self::WarningNext => "subtitle/warning/next",
            Self::ToolStyles => "tool/styles",
            Self::ToolLayout => "tool/layout",
            Self::ToolFx => "tool/fx",
            Self::VideoLayoutTool => "video/layout_tool",
            Self::ToolResample => "tool/resample",
            Self::ToolTimecodes => "tool/timecodes",
            Self::ToolFonts => "tool/fonts",
            Self::ToolTools => "tool/edit_tools",
            Self::ToolVoice => "tool/voice",
            Self::ToolOcr => "tool/searocr",
            Self::ToolTemporal => "tool/temporal",
            Self::ToolReview => "tool/review",
            Self::OcrCurrentFrame => "tool/ocr/frame",
            Self::OcrScreenPicker => "tool/ocr/screen",
            Self::ToolStyleManager => "tool/style_manager",
            Self::ToolAutomation => "tool/automation",
            Self::ViewToggleVideo => "view/video",
            Self::ViewToggleSubtitles => "view/subtitles",
            Self::ViewToggleWaveform => "view/waveform",
            Self::ViewToggleSpectrum => "view/spectrum",
            Self::ViewToggleEditArea => "view/edit_area",
            Self::ViewToggleDock => "view/side_panel",
            Self::WorkspaceSubtitling => "workspace/subtitling",
            Self::WorkspaceTiming => "workspace/timing",
            Self::WorkspaceReview => "workspace/review",
            Self::WorkspaceEdit => "workspace/edit",
            Self::HelpContents => "help/contents",
            Self::AppOptions => "app/options",
        }
    }

    /// Source label (Spanish) for the menu and the shortcut list, translated at run time.
    pub fn label(self) -> &'static str {
        match self {
            Self::SubtitleNew => t!("Nuevo subtítulo"),
            Self::SubtitleOpen => t!("Abrir subtítulos…"),
            Self::SubtitleSave => t!("Guardar"),
            Self::SubtitleSaveAs => t!("Guardar como…"),
            Self::AppExit => t!("Salir"),
            Self::EditUndo => t!("Deshacer"),
            Self::EditRedo => t!("Rehacer"),
            Self::LineCut => t!("Cortar líneas"),
            Self::LineCopy => t!("Copiar líneas"),
            Self::LinePaste => t!("Pegar líneas"),
            Self::LinePasteOver => t!("Pegar reemplazando"),
            Self::LineDelete => t!("Eliminar líneas"),
            Self::LineDuplicate => t!("Duplicar líneas"),
            Self::LineInsert => t!("Agregar línea"),
            Self::LineSplitBefore => t!("Dividir antes del vídeo"),
            Self::LineSplitAfter => t!("Dividir después del vídeo"),
            Self::LineSplitPlayhead => t!("Dividir en el cabezal"),
            Self::LineJoin => t!("Unir líneas"),
            Self::LineToggleComment => t!("Alternar comentario"),
            Self::LineMoveUp => t!("Subir línea"),
            Self::LineMoveDown => t!("Bajar línea"),
            Self::SubtitleSelectAll => t!("Seleccionar todo"),
            Self::SelectBy => t!("Seleccionar por…"),
            Self::SubtitleFind => t!("Buscar…"),
            Self::SubtitleFindNext => t!("Buscar siguiente"),
            Self::SubtitleFindPrev => t!("Buscar anterior"),
            Self::EditFindReplace => t!("Buscar y reemplazar…"),
            Self::TimeShift => t!("Desplazar tiempos…"),
            Self::TimeSnapStartVideo => t!("Inicio = posición del vídeo"),
            Self::TimeSnapEndVideo => t!("Fin = posición del vídeo"),
            Self::TimeSnapBothVideo => t!("Inicio y fin = posición del vídeo"),
            Self::VideoPlay => t!("Reproducir/Pausar"),
            Self::VideoStop => t!("Detener"),
            Self::VideoJumpStart => t!("Ir al inicio del vídeo"),
            Self::VideoJumpEnd => t!("Ir al final del vídeo"),
            Self::VideoLineStart => t!("Ir al inicio de la línea activa"),
            Self::VideoLineEnd => t!("Ir al final de la línea activa"),
            Self::VideoOpen => t!("Abrir vídeo…"),
            Self::VideoJump => t!("Ir a tiempo…"),
            Self::VideoZoomIn => t!("Ampliar vídeo"),
            Self::VideoZoomOut => t!("Reducir vídeo"),
            Self::VideoZoomFit => t!("Ajustar vídeo a la ventana"),
            Self::VideoZoomActual => t!("Vídeo a tamaño real (100 %)"),
            Self::VideoPlayer => t!("Modo reproductor (pantalla completa)"),
            Self::VideoFocusSeek => t!("Enfocar el control de posición"),
            Self::VideoFramePrev => t!("Fotograma anterior"),
            Self::VideoFrameNext => t!("Fotograma siguiente"),
            Self::VideoFramePrevKeyframe => t!("Keyframe anterior"),
            Self::VideoFrameNextKeyframe => t!("Keyframe siguiente"),
            Self::VideoFramePrevBoundary => t!("Límite de línea anterior"),
            Self::VideoFrameNextBoundary => t!("Límite de línea siguiente"),
            Self::VideoFramePrevLarge => t!("Retroceso grande"),
            Self::VideoFrameNextLarge => t!("Avance grande"),
            Self::VideoSaveFrame => t!("Guardar fotograma…"),
            Self::VideoCopyFrame => t!("Copiar fotograma"),
            Self::PlayheadPrevLine => t!("Cabezal a la línea anterior"),
            Self::PlayheadNextLine => t!("Cabezal a la línea siguiente"),
            Self::CopyPlayheadTime => t!("Copiar el tiempo del cabezal"),
            Self::TimelineZoomSelection => t!("Acercar la línea de tiempo a la selección"),
            Self::AudioPlaySelection => t!("Reproducir selección"),
            Self::AudioPlayToggle => t!("Reproducir/Pausar audio"),
            Self::AudioVolumeUp => t!("Subir volumen"),
            Self::AudioVolumeDown => t!("Bajar volumen"),
            Self::AudioMute => t!("Silenciar"),
            Self::GridLinePrev => t!("Línea anterior"),
            Self::GridLineNext => t!("Línea siguiente"),
            Self::SelectionPrev => t!("Ir a la anterior seleccionada"),
            Self::SelectionNext => t!("Ir a la siguiente seleccionada"),
            Self::WarningPrev => t!("Aviso anterior"),
            Self::WarningNext => t!("Aviso siguiente"),
            Self::ToolStyles => t!("Panel de estilos"),
            Self::ToolLayout => t!("Posición y tamaño de los subtítulos"),
            Self::ToolFx => t!("Animaciones"),
            Self::VideoLayoutTool => t!("Mover subtítulos sobre el vídeo"),
            Self::ToolResample => t!("Remuestrear resolución"),
            Self::ToolTimecodes => t!("Timecodes"),
            Self::ToolFonts => t!("Fuentes"),
            Self::ToolTools => t!("Herramientas de edición"),
            Self::ToolVoice => t!("Voz (transcripción)"),
            Self::ToolOcr => t!("OCR"),
            Self::ToolTemporal => t!("OCR temporal"),
            Self::ToolReview => t!("Revisión inteligente"),
            Self::OcrCurrentFrame => t!("OCR del fotograma"),
            Self::OcrScreenPicker => t!("OCR de una zona de la pantalla"),
            Self::ToolStyleManager => t!("Gestor de estilos"),
            Self::ToolAutomation => t!("Automatización"),
            Self::ViewToggleVideo => t!("Mostrar/ocultar vídeo"),
            Self::ViewToggleSubtitles => t!("Mostrar/ocultar subtítulos"),
            Self::ViewToggleWaveform => t!("Mostrar/ocultar forma de onda"),
            Self::ViewToggleSpectrum => t!("Mostrar/ocultar espectro"),
            Self::ViewToggleEditArea => t!("Mostrar/ocultar área de edición"),
            Self::ViewToggleDock => t!("Mostrar/ocultar panel de herramientas"),
            Self::WorkspaceSubtitling => t!("Espacio: subtitulado"),
            Self::WorkspaceTiming => t!("Espacio: timing"),
            Self::WorkspaceReview => t!("Espacio: revisión"),
            Self::WorkspaceEdit => t!("Espacio: montaje"),
            Self::HelpContents => t!("Ayuda / Acerca de"),
            Self::AppOptions => t!("Preferencias…"),
        }
    }

    /// All commands (for the shortcut list).
    pub const ALL: [Command; 98] = [
        Command::SubtitleNew,
        Command::SubtitleOpen,
        Command::SubtitleSave,
        Command::SubtitleSaveAs,
        Command::AppExit,
        Command::EditUndo,
        Command::EditRedo,
        Command::LineCut,
        Command::LineCopy,
        Command::LinePaste,
        Command::LinePasteOver,
        Command::LineDelete,
        Command::LineDuplicate,
        Command::LineInsert,
        Command::LineSplitBefore,
        Command::LineSplitAfter,
        Command::LineSplitPlayhead,
        Command::LineJoin,
        Command::LineToggleComment,
        Command::LineMoveUp,
        Command::LineMoveDown,
        Command::SubtitleSelectAll,
        Command::SelectBy,
        Command::SubtitleFind,
        Command::SubtitleFindNext,
        Command::SubtitleFindPrev,
        Command::EditFindReplace,
        Command::TimeShift,
        Command::TimeSnapStartVideo,
        Command::TimeSnapEndVideo,
        Command::TimeSnapBothVideo,
        Command::VideoPlay,
        Command::VideoStop,
        Command::VideoJumpStart,
        Command::VideoJumpEnd,
        Command::VideoLineStart,
        Command::VideoLineEnd,
        Command::VideoOpen,
        Command::VideoJump,
        Command::VideoZoomIn,
        Command::VideoZoomOut,
        Command::VideoZoomFit,
        Command::VideoZoomActual,
        Command::VideoPlayer,
        Command::VideoFocusSeek,
        Command::VideoFramePrev,
        Command::VideoFrameNext,
        Command::VideoFramePrevKeyframe,
        Command::VideoFrameNextKeyframe,
        Command::VideoFramePrevBoundary,
        Command::VideoFrameNextBoundary,
        Command::VideoFramePrevLarge,
        Command::VideoFrameNextLarge,
        Command::VideoSaveFrame,
        Command::VideoCopyFrame,
        Command::PlayheadPrevLine,
        Command::PlayheadNextLine,
        Command::CopyPlayheadTime,
        Command::TimelineZoomSelection,
        Command::AudioPlaySelection,
        Command::AudioPlayToggle,
        Command::AudioVolumeUp,
        Command::AudioVolumeDown,
        Command::AudioMute,
        Command::GridLinePrev,
        Command::GridLineNext,
        Command::SelectionPrev,
        Command::SelectionNext,
        Command::WarningPrev,
        Command::WarningNext,
        Command::ToolStyles,
        Command::ToolLayout,
        Command::ToolFx,
        Command::VideoLayoutTool,
        Command::ToolResample,
        Command::ToolTimecodes,
        Command::ToolFonts,
        Command::ToolTools,
        Command::ToolVoice,
        Command::ToolOcr,
        Command::ToolTemporal,
        Command::ToolReview,
        Command::OcrCurrentFrame,
        Command::OcrScreenPicker,
        Command::ToolStyleManager,
        Command::ToolAutomation,
        Command::ViewToggleVideo,
        Command::ViewToggleSubtitles,
        Command::ViewToggleWaveform,
        Command::ViewToggleSpectrum,
        Command::ViewToggleEditArea,
        Command::ViewToggleDock,
        Command::WorkspaceSubtitling,
        Command::WorkspaceTiming,
        Command::WorkspaceReview,
        Command::WorkspaceEdit,
        Command::HelpContents,
        Command::AppOptions,
    ];
}

/// Key combination (key plus exact modifiers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KeyChord {
    pub key: egui::Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Only the numeric keypad key (`Num 1`) matches, not the number-row key.
    pub numpad: bool,
}

impl KeyChord {
    pub fn new(key: egui::Key) -> Self {
        Self {
            key,
            ctrl: false,
            shift: false,
            alt: false,
            numpad: false,
        }
    }

    /// The same combination, but only with the numeric keypad key.
    pub fn on_numpad(self) -> Self {
        Self { numpad: crate::numpad::numpad_capable(self.key), ..self }
    }

    pub fn ctrl(key: egui::Key) -> Self {
        Self {
            ctrl: true,
            ..Self::new(key)
        }
    }

    pub fn ctrl_shift(key: egui::Key) -> Self {
        Self {
            ctrl: true,
            shift: true,
            ..Self::new(key)
        }
    }

    pub fn shift(key: egui::Key) -> Self {
        Self {
            shift: true,
            ..Self::new(key)
        }
    }

    pub fn alt(key: egui::Key) -> Self {
        Self {
            alt: true,
            ..Self::new(key)
        }
    }

    /// Equivalent egui modifiers.
    pub fn modifiers(self) -> egui::Modifiers {
        let mut modifiers = egui::Modifiers::NONE;
        modifiers.ctrl = self.ctrl;
        modifiers.command = self.ctrl;
        modifiers.shift = self.shift;
        modifiers.alt = self.alt;
        modifiers
    }

    /// Human-readable form (`Ctrl+Shift+S`).
    pub fn label(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.numpad {
            parts.push(format!("Num {}", key_name(self.key)));
        } else {
            parts.push(key_name(self.key).to_owned());
        }
        parts.join("+")
    }

    /// Stable string for the file (`Ctrl-Shift-S`).
    pub fn to_file(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.numpad {
            parts.push(format!("KP_{}", file_key_name(self.key)));
        } else {
            parts.push(file_key_name(self.key).to_owned());
        }
        parts.join("-")
    }

    /// Reads a string from the file; `None` if it is not recognized.
    pub fn from_file(text: &str) -> Option<Self> {
        let mut chord = Self::new(egui::Key::Space);
        let mut key = None;
        for part in text.split('-') {
            match part {
                "Ctrl" | "Command" | "Cmd" => chord.ctrl = true,
                "Shift" => chord.shift = true,
                "Alt" => chord.alt = true,
                other => {
                    if let Some(rest) = other.strip_prefix("KP_") {
                        let parsed = parse_key_name(rest)?;
                        if !crate::numpad::numpad_capable(parsed) {
                            return None;
                        }
                        chord.numpad = true;
                        key = Some(parsed);
                    } else {
                        key = Some(parse_key_name(other)?);
                    }
                }
            }
        }
        chord.key = key?;
        Some(chord)
    }

    /// Reads the combination the user is pressing right now (for the
    /// shortcut dialog): the first non-modifier key with its modifiers.
    pub fn capture(input: &egui::InputState) -> Option<Self> {
        for event in &input.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = event
            {
                // Only "real" keys: lone modifiers are ignored.
                if is_bindable_key(*key) {
                    let reported = crate::altgr::ModSet {
                        ctrl: modifiers.ctrl || modifiers.command,
                        shift: modifiers.shift,
                        alt: modifiers.alt,
                    };
                    let right_alt = crate::altgr::right_alt_down();
                    let left_ctrl = crate::altgr::left_ctrl_down();
                    // The dialog records the chord the user means. AltGr is Alt, not Ctrl+Alt.
                    let effective = crate::altgr::match_modifiers(false, reported, right_alt, left_ctrl)
                        .unwrap_or(reported);
                    return Some(Self {
                        key: *key,
                        ctrl: effective.ctrl,
                        shift: effective.shift,
                        alt: effective.alt,
                        numpad: crate::numpad::numpad_capable(*key) && crate::numpad::numpad_pressed(*key),
                    });
                }
            }
        }
        None
    }
}

/// Keys that can be assigned to a shortcut (Escape is excluded: it cancels the capture).
fn is_bindable_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::Space
            | egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::ArrowLeft
            | egui::Key::ArrowRight
            | egui::Key::Enter
            | egui::Key::Tab
            | egui::Key::Backspace
            | egui::Key::Delete
            | egui::Key::Insert
            | egui::Key::Home
            | egui::Key::End
            | egui::Key::PageUp
            | egui::Key::PageDown
            | egui::Key::F13
            | egui::Key::F14
            | egui::Key::F15
            | egui::Key::F16
            | egui::Key::F17
            | egui::Key::F18
            | egui::Key::F19
            | egui::Key::F20
            | egui::Key::F35
            |
        egui::Key::A
            | egui::Key::B
            | egui::Key::C
            | egui::Key::D
            | egui::Key::E
            | egui::Key::F
            | egui::Key::G
            | egui::Key::H
            | egui::Key::I
            | egui::Key::J
            | egui::Key::K
            | egui::Key::L
            | egui::Key::M
            | egui::Key::N
            | egui::Key::O
            | egui::Key::P
            | egui::Key::Q
            | egui::Key::R
            | egui::Key::S
            | egui::Key::T
            | egui::Key::U
            | egui::Key::V
            | egui::Key::W
            | egui::Key::X
            | egui::Key::Y
            | egui::Key::Z
            | egui::Key::Num0
            | egui::Key::Num1
            | egui::Key::Num2
            | egui::Key::Num3
            | egui::Key::Num4
            | egui::Key::Num5
            | egui::Key::Num6
            | egui::Key::Num7
            | egui::Key::Num8
            | egui::Key::Num9
            | egui::Key::F1
            | egui::Key::F2
            | egui::Key::F3
            | egui::Key::F4
            | egui::Key::F5
            | egui::Key::F6
            | egui::Key::F7
            | egui::Key::F8
            | egui::Key::F9
            | egui::Key::F10
            | egui::Key::F11
            | egui::Key::F12
            | egui::Key::Plus
            | egui::Key::Minus
            | egui::Key::Equals
            | egui::Key::Comma
            | egui::Key::Period
            | egui::Key::Slash
            | egui::Key::Semicolon
            | egui::Key::Quote
            | egui::Key::OpenBracket
            | egui::Key::CloseBracket
            | egui::Key::Backslash
            | egui::Key::Backtick
    )
}

fn is_function_key(key: egui::Key) -> bool {
    use egui::Key::*;
    matches!(key, F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12 | F13 | F14 | F15 | F16 | F17 | F18 | F19 | F20)
}

/// Picks the name of a key for the interface language (key names are not dictionary entries: «Inicio» would clash
/// with the «Inicio» of a subtitle start).
fn localized(spanish: &'static str, english: &'static str) -> &'static str {
    if crate::i18n::current() == crate::i18n::Lang::En {
        english
    } else {
        spanish
    }
}

/// Human-readable name of a key.
pub fn key_name(key: egui::Key) -> &'static str {
    match key {
        egui::Key::ArrowDown => "↓",
        egui::Key::ArrowLeft => "←",
        egui::Key::ArrowRight => "→",
        egui::Key::ArrowUp => "↑",
        egui::Key::Escape => "Esc",
        egui::Key::Tab => "Tab",
        egui::Key::Backspace => localized("Retroceso", "Backspace"),
        egui::Key::Enter => "Enter",
        egui::Key::Space => localized("Espacio", "Space"),
        egui::Key::Insert => "Insert",
        egui::Key::Delete => localized("Supr", "Del"),
        egui::Key::Home => localized("Inicio", "Home"),
        egui::Key::End => localized("Fin", "End"),
        egui::Key::PageUp => localized("RePág", "PgUp"),
        egui::Key::PageDown => localized("AvPág", "PgDn"),
        egui::Key::Num0 => "0",
        egui::Key::Num1 => "1",
        egui::Key::Num2 => "2",
        egui::Key::Num3 => "3",
        egui::Key::Num4 => "4",
        egui::Key::Num5 => "5",
        egui::Key::Num6 => "6",
        egui::Key::Num7 => "7",
        egui::Key::Num8 => "8",
        egui::Key::Num9 => "9",
        egui::Key::F35 => "*",
        egui::Key::Plus => "+",
        egui::Key::Minus => "-",
        egui::Key::Equals => "=",
        egui::Key::Comma => ",",
        egui::Key::Period => ".",
        egui::Key::Slash => "/",
        egui::Key::Semicolon => ";",
        egui::Key::Quote => "'",
        egui::Key::OpenBracket => "[",
        egui::Key::CloseBracket => "]",
        egui::Key::Backslash => "\\",
        egui::Key::Backtick => "`",
        egui::Key::A => "A",
        egui::Key::B => "B",
        egui::Key::C => "C",
        egui::Key::D => "D",
        egui::Key::E => "E",
        egui::Key::F => "F",
        egui::Key::G => "G",
        egui::Key::H => "H",
        egui::Key::I => "I",
        egui::Key::J => "J",
        egui::Key::K => "K",
        egui::Key::L => "L",
        egui::Key::M => "M",
        egui::Key::N => "N",
        egui::Key::O => "O",
        egui::Key::P => "P",
        egui::Key::Q => "Q",
        egui::Key::R => "R",
        egui::Key::S => "S",
        egui::Key::T => "T",
        egui::Key::U => "U",
        egui::Key::V => "V",
        egui::Key::W => "W",
        egui::Key::X => "X",
        egui::Key::Y => "Y",
        egui::Key::Z => "Z",
        egui::Key::F1 => "F1",
        egui::Key::F2 => "F2",
        egui::Key::F3 => "F3",
        egui::Key::F4 => "F4",
        egui::Key::F5 => "F5",
        egui::Key::F6 => "F6",
        egui::Key::F7 => "F7",
        egui::Key::F8 => "F8",
        egui::Key::F9 => "F9",
        egui::Key::F10 => "F10",
        egui::Key::F11 => "F11",
        egui::Key::F12 => "F12",
        other => {
            let _ = other;
            "?"
        }
    }
}

/// Name of the key in the file.
fn file_key_name(key: egui::Key) -> &'static str {
    match key {
        egui::Key::ArrowDown => "Down",
        egui::Key::ArrowLeft => "Left",
        egui::Key::ArrowRight => "Right",
        egui::Key::ArrowUp => "Up",
        egui::Key::Escape => "Escape",
        egui::Key::Space => "Space",
        egui::Key::Delete => "Delete",
        egui::Key::Home => "Home",
        egui::Key::End => "End",
        egui::Key::PageUp => "PageUp",
        egui::Key::PageDown => "PageDown",
        egui::Key::Insert => "Insert",
        egui::Key::Enter => "Enter",
        egui::Key::Tab => "Tab",
        egui::Key::Backspace => "Backspace",
        egui::Key::Num0 => "0",
        egui::Key::Num1 => "1",
        egui::Key::Num2 => "2",
        egui::Key::Num3 => "3",
        egui::Key::Num4 => "4",
        egui::Key::Num5 => "5",
        egui::Key::Num6 => "6",
        egui::Key::Num7 => "7",
        egui::Key::Num8 => "8",
        egui::Key::Num9 => "9",
        egui::Key::F35 => "Multiply",
        egui::Key::Plus | egui::Key::Equals => "=",
        egui::Key::Minus => "-",
        egui::Key::Comma => ",",
        egui::Key::Period => ".",
        egui::Key::Slash => "/",
        egui::Key::Semicolon => ";",
        egui::Key::Quote => "'",
        egui::Key::OpenBracket => "[",
        egui::Key::CloseBracket => "]",
        egui::Key::Backslash => "\\",
        egui::Key::Backtick => "`",
        other => letter_file_name(other),
    }
}

fn letter_file_name(key: egui::Key) -> &'static str {
    match key {
        egui::Key::A => "A",
        egui::Key::B => "B",
        egui::Key::C => "C",
        egui::Key::D => "D",
        egui::Key::E => "E",
        egui::Key::F => "F",
        egui::Key::G => "G",
        egui::Key::H => "H",
        egui::Key::I => "I",
        egui::Key::J => "J",
        egui::Key::K => "K",
        egui::Key::L => "L",
        egui::Key::M => "M",
        egui::Key::N => "N",
        egui::Key::O => "O",
        egui::Key::P => "P",
        egui::Key::Q => "Q",
        egui::Key::R => "R",
        egui::Key::S => "S",
        egui::Key::T => "T",
        egui::Key::U => "U",
        egui::Key::V => "V",
        egui::Key::W => "W",
        egui::Key::X => "X",
        egui::Key::Y => "Y",
        egui::Key::Z => "Z",
        egui::Key::F1 => "F1",
        egui::Key::F2 => "F2",
        egui::Key::F3 => "F3",
        egui::Key::F4 => "F4",
        egui::Key::F5 => "F5",
        egui::Key::F6 => "F6",
        egui::Key::F7 => "F7",
        egui::Key::F8 => "F8",
        egui::Key::F9 => "F9",
        egui::Key::F10 => "F10",
        egui::Key::F11 => "F11",
        egui::Key::F12 => "F12",
        _ => "?",
    }
}

fn parse_key_name(name: &str) -> Option<egui::Key> {
    let key = match name {
        "Down" => egui::Key::ArrowDown,
        "Left" => egui::Key::ArrowLeft,
        "Right" => egui::Key::ArrowRight,
        "Up" => egui::Key::ArrowUp,
        "Escape" | "Esc" => egui::Key::Escape,
        "Space" => egui::Key::Space,
        "Delete" | "Supr" => egui::Key::Delete,
        "Home" => egui::Key::Home,
        "End" => egui::Key::End,
        "PageUp" => egui::Key::PageUp,
        "PageDown" => egui::Key::PageDown,
        "Insert" => egui::Key::Insert,
        "Enter" | "Return" => egui::Key::Enter,
        "Tab" => egui::Key::Tab,
        "Backspace" => egui::Key::Backspace,
        "0" => egui::Key::Num0,
        "1" => egui::Key::Num1,
        "2" => egui::Key::Num2,
        "3" => egui::Key::Num3,
        "4" => egui::Key::Num4,
        "5" => egui::Key::Num5,
        "6" => egui::Key::Num6,
        "7" => egui::Key::Num7,
        "8" => egui::Key::Num8,
        "9" => egui::Key::Num9,
        "Multiply" | "*" => egui::Key::F35,
        "=" | "+" => egui::Key::Equals,
        "-" => egui::Key::Minus,
        "," => egui::Key::Comma,
        "." => egui::Key::Period,
        "/" => egui::Key::Slash,
        ";" => egui::Key::Semicolon,
        "'" => egui::Key::Quote,
        "[" => egui::Key::OpenBracket,
        "]" => egui::Key::CloseBracket,
        "\\" => egui::Key::Backslash,
        "`" => egui::Key::Backtick,
        "A" => egui::Key::A,
        "B" => egui::Key::B,
        "C" => egui::Key::C,
        "D" => egui::Key::D,
        "E" => egui::Key::E,
        "F" => egui::Key::F,
        "G" => egui::Key::G,
        "H" => egui::Key::H,
        "I" => egui::Key::I,
        "J" => egui::Key::J,
        "K" => egui::Key::K,
        "L" => egui::Key::L,
        "M" => egui::Key::M,
        "N" => egui::Key::N,
        "O" => egui::Key::O,
        "P" => egui::Key::P,
        "Q" => egui::Key::Q,
        "R" => egui::Key::R,
        "S" => egui::Key::S,
        "T" => egui::Key::T,
        "U" => egui::Key::U,
        "V" => egui::Key::V,
        "W" => egui::Key::W,
        "X" => egui::Key::X,
        "Y" => egui::Key::Y,
        "Z" => egui::Key::Z,
        "F1" => egui::Key::F1,
        "F2" => egui::Key::F2,
        "F3" => egui::Key::F3,
        "F4" => egui::Key::F4,
        "F5" => egui::Key::F5,
        "F6" => egui::Key::F6,
        "F7" => egui::Key::F7,
        "F8" => egui::Key::F8,
        "F9" => egui::Key::F9,
        "F10" => egui::Key::F10,
        "F11" => egui::Key::F11,
        "F12" => egui::Key::F12,
        _ => return None,
    };
    Some(key)
}

/// Conflict: two different commands with the same combination in one context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub context: Context,
    pub chord: KeyChord,
    pub first: Command,
    pub second: Command,
}

/// Shortcut table (context → command → combinations), with overrides.
#[derive(Debug, Clone)]
pub struct Shortcuts {
    bindings: BTreeMap<Context, BTreeMap<Command, Vec<KeyChord>>>,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl Shortcuts {
    /// Factory table (the shortcuts documented in the help).
    pub fn with_defaults() -> Self {
        use egui::Key::*;
        let mut bindings: BTreeMap<Context, BTreeMap<Command, Vec<KeyChord>>> = BTreeMap::new();
        let mut default: BTreeMap<Command, Vec<KeyChord>> = BTreeMap::new();
        let mut audio: BTreeMap<Command, Vec<KeyChord>> = BTreeMap::new();
        let mut video: BTreeMap<Command, Vec<KeyChord>> = BTreeMap::new();
        let mut grid: BTreeMap<Command, Vec<KeyChord>> = BTreeMap::new();
        let mut edit_box: BTreeMap<Command, Vec<KeyChord>> = BTreeMap::new();

        // --- Default ---
        default.insert(Command::SubtitleNew, vec![KeyChord::ctrl(N)]);
        default.insert(Command::SubtitleOpen, vec![KeyChord::ctrl(O)]);
        default.insert(
            Command::SubtitleSave,
            vec![KeyChord::ctrl(S), KeyChord::new(F2)],
        );
        default.insert(Command::SubtitleSaveAs, vec![KeyChord::ctrl_shift(S)]);
        default.insert(Command::AppExit, vec![KeyChord::ctrl(Q)]);
        default.insert(Command::AppOptions, vec![KeyChord::alt(O)]);
        default.insert(Command::EditUndo, vec![KeyChord::ctrl(Z)]);
        default.insert(Command::EditRedo, vec![KeyChord::ctrl(Y)]);
        default.insert(Command::LineCut, vec![KeyChord::ctrl(X)]);
        default.insert(Command::LineCopy, vec![KeyChord::ctrl(C)]);
        default.insert(Command::LinePaste, vec![KeyChord::ctrl(V)]);
        default.insert(Command::LinePasteOver, vec![KeyChord::ctrl_shift(V)]);
        default.insert(Command::LineDelete, vec![KeyChord::ctrl(Delete)]);
        default.insert(Command::LineSplitBefore, vec![KeyChord::ctrl(D)]);
        default.insert(Command::LineSplitAfter, vec![KeyChord::ctrl_shift(D)]);
        default.insert(Command::LineSplitPlayhead, vec![KeyChord { alt: true, ..KeyChord::ctrl(D) }]);
        default.insert(Command::SubtitleFind, vec![KeyChord::ctrl(F)]);
        default.insert(Command::SubtitleFindNext, vec![KeyChord::new(F3)]);
        default.insert(Command::SubtitleFindPrev, vec![KeyChord::shift(F3)]);
        default.insert(Command::EditFindReplace, vec![KeyChord::ctrl(H)]);
        default.insert(Command::TimeShift, vec![KeyChord::ctrl(I)]);
        default.insert(Command::TimeSnapStartVideo, vec![KeyChord::ctrl(Num3)]);
        default.insert(Command::TimeSnapEndVideo, vec![KeyChord::ctrl(Num4)]);
        default.insert(Command::VideoJumpStart, vec![KeyChord::ctrl(Num1)]);
        default.insert(Command::VideoJumpEnd, vec![KeyChord::ctrl(Num2)]);
        default.insert(Command::VideoJump, vec![KeyChord::ctrl(G)]);
        default.insert(Command::VideoPlay, vec![KeyChord::new(Space), KeyChord::ctrl(P)]);
        default.insert(Command::VideoFocusSeek, vec![KeyChord::ctrl(Space)]);
        // Zoom in and out with the numeric keypad: pending (see the module note).
        default.insert(Command::VideoZoomIn, vec![KeyChord::ctrl(Equals)]);
        default.insert(Command::VideoZoomOut, vec![KeyChord::ctrl(Minus)]);
        default.insert(Command::HelpContents, vec![KeyChord::new(F1)]);

        // --- Extra ---
        default.insert(Command::VideoZoomFit, vec![KeyChord::ctrl(Num0)]);
        default.insert(Command::VideoPlayer, vec![KeyChord::new(F11)]);
        default.insert(Command::LineDuplicate, vec![KeyChord::alt(D)]);
        default.insert(Command::LineInsert, vec![KeyChord::new(Insert), KeyChord::ctrl(Enter)]);
        default.insert(Command::VideoLineStart, vec![KeyChord::alt(Home)]);
        default.insert(Command::VideoLineEnd, vec![KeyChord::alt(End)]);
        default.insert(Command::VideoOpen, vec![KeyChord::ctrl_shift(O)]);
        default.insert(Command::LineJoin, vec![KeyChord::alt(J)]);
        default.insert(Command::SubtitleSelectAll, vec![KeyChord::ctrl(A)]);
        default.insert(Command::TimeSnapBothVideo, vec![KeyChord::ctrl(Num5)]);
        default.insert(Command::VideoStop, vec![KeyChord::ctrl(Period)]);
        default.insert(
            Command::AudioVolumeUp,
            vec![KeyChord {
                key: ArrowUp,
                ctrl: true,
                shift: false,
                alt: true,
                numpad: false,
            }],
        );
        default.insert(
            Command::AudioVolumeDown,
            vec![KeyChord {
                key: ArrowDown,
                ctrl: true,
                shift: false,
                alt: true,
                numpad: false,
            }],
        );
        default.insert(
            Command::AudioMute,
            vec![KeyChord {
                key: M,
                ctrl: true,
                shift: false,
                alt: true,
                numpad: false,
            }],
        );
        default.insert(Command::GridLinePrev, vec![KeyChord::new(PageUp), KeyChord::new(ArrowUp)]);
        default.insert(Command::GridLineNext, vec![KeyChord::new(PageDown), KeyChord::new(ArrowDown)]);
        default.insert(Command::SelectionPrev, vec![KeyChord::ctrl_shift(ArrowUp)]);
        default.insert(Command::SelectionNext, vec![KeyChord::ctrl_shift(ArrowDown)]);
        default.insert(Command::ToolStyles, vec![KeyChord::alt(Y)]);
        default.insert(Command::ToolLayout, vec![KeyChord::alt(L)]);
        default.insert(Command::ToolFx, vec![KeyChord::alt(N)]);
        default.insert(Command::ToolResample, vec![KeyChord::alt(E)]);
        default.insert(Command::ToolTimecodes, vec![KeyChord::alt(T)]);
        default.insert(Command::ToolFonts, vec![KeyChord::alt(F)]);
        default.insert(Command::ToolTools, vec![KeyChord::alt(H)]);
        default.insert(Command::ToolVoice, vec![KeyChord::alt(V)]);
        default.insert(Command::ToolOcr, vec![KeyChord::alt(C)]);
        default.insert(Command::ToolAutomation, vec![KeyChord::alt(A)]);
        default.insert(Command::ViewToggleVideo, vec![KeyChord::alt(Num1)]);
        default.insert(Command::ViewToggleSubtitles, vec![KeyChord::alt(Num2)]);
        default.insert(Command::ViewToggleWaveform, vec![KeyChord::alt(Num3)]);
        default.insert(Command::ViewToggleSpectrum, vec![KeyChord::alt(Num4)]);
        default.insert(Command::ViewToggleEditArea, vec![KeyChord::alt(Num5)]);
        default.insert(Command::ViewToggleDock, vec![KeyChord::alt(Num6)]);
        // Frame steps also live here, so they work with the pointer over the timeline,
        // the audio, or a side panel. A text field still ignores a chord that has no Ctrl or Alt.
        default.insert(Command::VideoFramePrev, vec![KeyChord::new(ArrowLeft)]);
        default.insert(Command::VideoFrameNext, vec![KeyChord::new(ArrowRight)]);
        default.insert(Command::VideoFramePrevKeyframe, vec![KeyChord::shift(ArrowLeft)]);
        default.insert(Command::VideoFrameNextKeyframe, vec![KeyChord::shift(ArrowRight)]);
        default.insert(Command::VideoFramePrevBoundary, vec![KeyChord::ctrl(ArrowLeft)]);
        default.insert(Command::VideoFrameNextBoundary, vec![KeyChord::ctrl(ArrowRight)]);
        default.insert(
            Command::VideoFramePrevLarge,
            vec![KeyChord::alt(ArrowLeft), KeyChord::ctrl_shift(ArrowLeft)],
        );
        default.insert(
            Command::VideoFrameNextLarge,
            vec![KeyChord::alt(ArrowRight), KeyChord::ctrl_shift(ArrowRight)],
        );
        default.insert(Command::LineToggleComment, vec![KeyChord::ctrl_shift(K)]);
        default.insert(Command::VideoSaveFrame, vec![KeyChord::ctrl_shift(E)]);
        default.insert(Command::VideoCopyFrame, vec![KeyChord::ctrl_shift(C)]);
        default.insert(Command::PlayheadPrevLine, vec![KeyChord::ctrl(ArrowUp)]);
        default.insert(Command::PlayheadNextLine, vec![KeyChord::ctrl(ArrowDown)]);
        default.insert(Command::CopyPlayheadTime, vec![KeyChord::ctrl_shift(U)]);
        default.insert(Command::TimelineZoomSelection, vec![KeyChord::ctrl_shift(Z)]);
        default.insert(Command::WarningPrev, vec![KeyChord::alt(PageUp)]);
        default.insert(Command::WarningNext, vec![KeyChord::alt(PageDown)]);
        default.insert(Command::OcrCurrentFrame, vec![KeyChord::ctrl_shift(R)]);
        default.insert(Command::OcrScreenPicker, vec![KeyChord::ctrl_shift(G)]);
        default.insert(Command::ToolStyleManager, vec![KeyChord::ctrl_shift(M)]);
        default.insert(Command::WorkspaceSubtitling, vec![KeyChord::new(F5)]);
        default.insert(Command::WorkspaceTiming, vec![KeyChord::new(F6)]);
        default.insert(Command::WorkspaceReview, vec![KeyChord::new(F7)]);
        default.insert(Command::WorkspaceEdit, vec![KeyChord::new(F8)]);

        // --- Audio ---
        audio.insert(Command::AudioPlaySelection, vec![KeyChord::shift(Space)]);
        audio.insert(Command::AudioPlayToggle, vec![KeyChord::new(B)]);
        audio.insert(Command::VideoStop, vec![KeyChord::new(H)]);
        audio.insert(Command::VideoFramePrev, vec![KeyChord::new(ArrowLeft), KeyChord::new(Z)]);
        audio.insert(
            Command::VideoFrameNext,
            vec![KeyChord::new(ArrowRight), KeyChord::new(X)],
        );
        audio.insert(Command::VideoPlay, vec![KeyChord::new(R)]);

        // --- Video and table ---
        for table in [&mut video, &mut grid] {
            table.insert(Command::VideoFramePrev, vec![KeyChord::new(ArrowLeft)]);
            table.insert(Command::VideoFrameNext, vec![KeyChord::new(ArrowRight)]);
            table.insert(Command::VideoFramePrevKeyframe, vec![KeyChord::shift(ArrowLeft)]);
            table.insert(Command::VideoFrameNextKeyframe, vec![KeyChord::shift(ArrowRight)]);
            table.insert(Command::VideoFramePrevBoundary, vec![KeyChord::ctrl(ArrowLeft)]);
            table.insert(Command::VideoFrameNextBoundary, vec![KeyChord::ctrl(ArrowRight)]);
            table.insert(Command::VideoFramePrevLarge, vec![KeyChord::alt(ArrowLeft)]);
            table.insert(Command::VideoFrameNextLarge, vec![KeyChord::alt(ArrowRight)]);
        }
        grid.insert(Command::SubtitleSelectAll, vec![KeyChord::ctrl(A)]);
        grid.insert(Command::LineMoveUp, vec![KeyChord::alt(ArrowUp)]);
        grid.insert(Command::LineMoveDown, vec![KeyChord::alt(ArrowDown)]);

        // --- Edit box ---
        edit_box.insert(Command::GridLineNext, vec![KeyChord::new(Enter)]);

        bindings.insert(Context::Default, default);
        bindings.insert(Context::Audio, audio);
        bindings.insert(Context::Video, video);
        bindings.insert(Context::SubtitleGrid, grid);
        bindings.insert(Context::SubtitleEditBox, edit_box);
        Self { bindings }
    }

    /// Combinations of a command in a context (empty if it has none).
    pub fn chords(&self, context: Context, command: Command) -> &[KeyChord] {
        self.bindings
            .get(&context)
            .and_then(|table| table.get(&command))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Combinations in any context (for the menu: shows the first one).
    pub fn any_chord(&self, command: Command) -> Option<KeyChord> {
        self.chords(Context::Default, command)
            .first()
            .or_else(|| {
                Context::ALL
                    .iter()
                    .find_map(|context| self.chords(*context, command).first())
            })
            .copied()
    }

    /// Shortcut label for the menu (`Ctrl+S`), or an empty string.
    /// This is the first chord only. Tooltips that should list every chord use [`Self::chord_list`].
    pub fn label(&self, command: Command) -> String {
        self.any_chord(command)
            .map(KeyChord::label)
            .unwrap_or_default()
    }

    /// Every distinct chord of a command, default context first, joined for a tooltip.
    pub fn chord_list(&self, command: Command) -> String {
        let mut seen = Vec::new();
        for context in Context::ALL {
            for chord in self.chords(context, command) {
                if !seen.contains(chord) {
                    seen.push(*chord);
                }
            }
        }
        seen.into_iter().map(KeyChord::label).collect::<Vec<_>>().join(", ")
    }

    /// Assigns a combination to a command (it replaces its combinations in the context
    /// and removes the combination from any other command in the same context).
    pub fn assign(&mut self, context: Context, command: Command, chord: KeyChord) {
        for (other, chords) in self.bindings.entry(context).or_default().iter_mut() {
            chords.retain(|existing| *existing != chord);
            let _ = other;
        }
        let entry = self
            .bindings
            .entry(context)
            .or_default()
            .entry(command)
            .or_default();
        if !entry.contains(&chord) {
            entry.push(chord);
        }
    }

    /// Leaves a command with no shortcuts in a context.
    pub fn clear(&mut self, context: Context, command: Command) {
        if let Some(table) = self.bindings.get_mut(&context) {
            table.insert(command, Vec::new());
        }
    }

    /// Restores the default values (keeps nothing from the user).
    pub fn reset_to_defaults(&mut self) {
        *self = Self::with_defaults();
    }

    /// Conflicts: the same combination on two commands in the same context.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut conflicts = Vec::new();
        for (context, table) in &self.bindings {
            let mut seen: BTreeMap<KeyChord, Command> = BTreeMap::new();
            for (command, chords) in table {
                for chord in chords {
                    if let Some(first) = seen.get(chord) {
                        if first != command {
                            conflicts.push(Conflict {
                                context: *context,
                                chord: *chord,
                                first: *first,
                                second: *command,
                            });
                        }
                    } else {
                        seen.insert(*chord, *command);
                    }
                }
            }
        }
        conflicts
    }

    /// Real usage conflicts: contexts add to `Default`, so it
    /// checks the union of `Default` with each context.
    pub fn effective_conflicts(&self) -> Vec<Conflict> {
        let mut conflicts = self.conflicts();
        for context in Context::ALL {
            if context == Context::Default {
                continue;
            }
            let mut seen: BTreeMap<KeyChord, Command> = BTreeMap::new();
            let mut union: Vec<(Command, Vec<KeyChord>)> = Vec::new();
            for source in [Context::Default, context] {
                if let Some(table) = self.bindings.get(&source) {
                    for (command, chords) in table {
                        union.push((*command, chords.clone()));
                    }
                }
            }
            for (command, chords) in union {
                for chord in chords {
                    if let Some(first) = seen.get(&chord) {
                        if *first != command {
                            let conflict = Conflict {
                                context,
                                chord,
                                first: *first,
                                second: command,
                            };
                            if !conflicts.contains(&conflict) {
                                conflicts.push(conflict);
                            }
                        }
                    } else {
                        seen.insert(chord, command);
                    }
                }
            }
        }
        conflicts
    }

    /// Is this command's combination pressed? (consumes the key).
    pub fn consume(&self, input: &mut egui::InputState, context: Context, command: Command) -> bool {
        self.consume_with(input, context, command, false)
    }

    /// Numeric keypad rule: a keypad combination requires that key; the number-row one
    /// also works with the keypad unless a keypad-specific combination with the same modifiers exists.
    fn numpad_rule_allows(&self, chord: &KeyChord) -> bool {
        if !crate::numpad::numpad_capable(chord.key) {
            return true;
        }
        let pressed = crate::numpad::numpad_pressed(chord.key);
        if chord.numpad {
            return pressed;
        }
        if !pressed {
            return true;
        }
        !self.bindings.values().flat_map(|table| table.values()).flatten().any(|other| {
            other.numpad && other.key == chord.key && other.ctrl == chord.ctrl && other.shift == chord.shift && other.alt == chord.alt
        })
    }

    /// Largest number of modifiers among the command's combinations: the most
    /// specific ones are consumed first (Ctrl+Shift+S before Ctrl+S), because egui ignores extra Shift and Alt when comparing.
    pub fn specificity(&self, context: Context, command: Command) -> u8 {
        let count = |chord: &KeyChord| chord.ctrl as u8 + chord.shift as u8 + chord.alt as u8;
        let mut best = self.chords(context, command).iter().map(count).max().unwrap_or(0);
        if context != Context::Default {
            best = best.max(self.chords(Context::Default, command).iter().map(count).max().unwrap_or(0));
        }
        best
    }

    /// One chord. The right Alt is matched as Alt. A text field keeps plain keys and right-Alt characters.
    pub fn consume_chord(&self, input: &mut egui::InputState, chord: &KeyChord, typing: bool) -> bool {
        let altgr = crate::altgr::is_altgr(crate::altgr::right_alt_down(), crate::altgr::left_ctrl_down());
        let plain = !chord.ctrl && !chord.alt && !is_function_key(chord.key);
        // A text field keeps the character. Do not rewrite the event in that case.
        if (typing && plain) || (typing && altgr && !chord.ctrl) || (altgr && chord.ctrl) || !self.numpad_rule_allows(chord) {
            return false;
        }
        if altgr {
            crate::altgr::show_as_alt(input);
        }
        input.consume_key(chord.modifiers(), chord.key)
    }

    /// Like [`Self::consume`]; with `typing` (a text field has focus) keys without
    /// Ctrl or Alt (Space, arrows, letters…) are ignored so that typing does not trigger commands.
    pub fn consume_with(&self, input: &mut egui::InputState, context: Context, command: Command, typing: bool) -> bool {
        let right_alt = crate::altgr::right_alt_down();
        let left_ctrl = crate::altgr::left_ctrl_down();
        let altgr = crate::altgr::is_altgr(right_alt, left_ctrl);
        if altgr && !typing {
            crate::altgr::show_as_alt(input);
        }
        let usable = |chord: &KeyChord| {
            let plain = !chord.ctrl && !chord.alt && !is_function_key(chord.key);
            // Right Alt in a text field types the character (@, |, { …). Left Alt still runs Alt chords.
            let altgr_types = typing && altgr && !chord.ctrl;
            !(typing && plain) && !altgr_types && !(altgr && chord.ctrl) && self.numpad_rule_allows(chord)
        };
        let mut pressed = false;
        for chord in self.chords(context, command) {
            if usable(chord) && input.consume_key(chord.modifiers(), chord.key) {
                pressed = true;
            }
        }
        // General commands live in `Default` and apply in any
        // context that does not redefine them (contexts add up, see the header).
        if context != Context::Default {
            for chord in self.chords(Context::Default, command) {
                if usable(chord) && input.consume_key(chord.modifiers(), chord.key) {
                    pressed = true;
                }
            }
        }
        pressed
    }

    /// User overrides relative to the default values
    /// (`context → command → combinations`).
    pub fn overrides(&self) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
        let defaults = Self::with_defaults();
        let mut out: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
        for context in Context::ALL {
            for command in Command::ALL {
                let mine = self.chords(context, command);
                let base = defaults.chords(context, command);
                if mine != base {
                    out.entry(context.file_name().to_owned())
                        .or_default()
                        .insert(
                            command.id().to_owned(),
                            mine.iter().map(|chord| chord.to_file()).collect(),
                        );
                }
            }
        }
        out
    }

    /// Applies overrides on top of the default values.
    pub fn apply_overrides(&mut self, overrides: &BTreeMap<String, BTreeMap<String, Vec<String>>>) {
        for (context_name, table) in overrides {
            let Some(context) = Context::ALL
                .iter()
                .copied()
                .find(|context| context.file_name() == context_name)
            else {
                continue;
            };
            for (command_id, chords) in table {
                let Some(command) = Command::ALL
                    .iter()
                    .copied()
                    .find(|command| command.id() == command_id)
                else {
                    continue;
                };
                let parsed: Vec<KeyChord> = chords.iter().filter_map(|c| KeyChord::from_file(c)).collect();
                if let Some(entry) = self.bindings.entry(context).or_default().get_mut(&command) {
                    *entry = parsed;
                } else {
                    self.bindings
                        .entry(context)
                        .or_default()
                        .insert(command, parsed);
                }
            }
        }
    }

    /// Loads the overrides from the file (if it does not exist, the default values are used).
    pub fn load(path: &Path) -> Self {
        let mut shortcuts = Self::with_defaults();
        let Ok(text) = std::fs::read_to_string(path) else {
            return shortcuts;
        };
        match serde_json::from_str::<BTreeMap<String, BTreeMap<String, Vec<String>>>>(text.trim_start_matches('\u{feff}')) {
            Ok(overrides) => {
                shortcuts.apply_overrides(&overrides);
                shortcuts
            }
            Err(_) => shortcuts,
        }
    }

    /// Saves the overrides (atomic write). Returns the path written.
    pub fn save(&self, path: &Path) -> Result<PathBuf, String> {
        let overrides = self.overrides();
        let json = serde_json::to_string_pretty(&overrides).map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| tf!("no se pudo crear {dir}: {e}", dir = parent.display(), e = e))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| tf!("no se pudo escribir: {e}", e = e))?;
        std::fs::rename(&tmp, path).map_err(|e| tf!("no se pudo guardar: {e}", e = e))?;
        Ok(path.to_path_buf())
    }

    /// Default path: `%APPDATA%/SnapCue/hotkeys.json`.
    pub fn default_path() -> Option<PathBuf> {
        snapcue_platform::paths::config_dir()
            .ok()
            .map(|dir| dir.join("hotkeys.json"))
    }

    /// Loads from the default path.
    pub fn load_default() -> Self {
        match Self::default_path() {
            Some(path) => Self::load(&path),
            None => Self::with_defaults(),
        }
    }

    /// Saves to the default path.
    pub fn save_default(&self) -> Result<PathBuf, String> {
        let path = Self::default_path().ok_or_else(|| t!("sin %APPDATA%").to_owned())?;
        self.save(&path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editable_key_can_be_captured_including_space_arrows_and_edit_keys() {
        use egui::Key::*;
        for key in [Space, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Enter, Tab, Backspace, Delete, Insert, Home, End, PageUp, PageDown, F1, F12, A, Num0] {
            assert!(is_bindable_key(key), "{key:?} debe poder asignarse");
        }
        assert!(!is_bindable_key(Escape), "Escape cancela la captura");
    }

    #[test]
    fn more_specific_chords_are_resolved_first_and_typing_ignores_plain_keys() {
        let shortcuts = Shortcuts::with_defaults();
        assert!(
            shortcuts.specificity(Context::Default, Command::SubtitleSaveAs) > shortcuts.specificity(Context::Default, Command::SubtitleSave),
            "Ctrl+Mayús+S se resuelve antes que Ctrl+S"
        );
        assert!(shortcuts.specificity(Context::Default, Command::LinePasteOver) > shortcuts.specificity(Context::Default, Command::LinePaste));
        // While typing, Space and the arrows belong to the text field; Ctrl+P and the F keys still apply.
        assert!(is_function_key(egui::Key::F3) && !is_function_key(egui::Key::Space));
        assert!(Command::ALL.contains(&Command::AppOptions), "Preferencias figura en la lista de atajos editables");
    }

    #[test]
    fn numpad_chords_have_their_own_label_file_name_and_rule() {
        use crate::numpad::FAKE_DOWN;
        use egui::Key::*;
        let numpad = KeyChord::ctrl(Num1).on_numpad();
        assert!(numpad.numpad);
        assert_eq!(numpad.label(), "Ctrl+Num 1");
        assert_eq!(numpad.to_file(), "Ctrl-KP_1");
        assert_eq!(KeyChord::from_file("Ctrl-KP_1"), Some(numpad));
        assert_ne!(KeyChord::ctrl(Num1), numpad, "fila de números y numpad son combinaciones distintas");
        assert_eq!(KeyChord::from_file("KP_Enter"), None, "Intro del numpad no se distingue");
        assert_eq!(KeyChord::from_file("KP_A"), None, "las letras no existen en el numpad");
        assert!(!KeyChord::new(A).on_numpad().numpad, "una letra nunca es de numpad");

        let mut shortcuts = Shortcuts::with_defaults();
        let row = KeyChord::ctrl(Num1);
        FAKE_DOWN.with(|d| d.borrow_mut().clear());
        assert!(shortcuts.numpad_rule_allows(&row), "con la fila de números pulsada vale");
        // Keypad pressed: the number-row combination still applies as long as there is no identical keypad one.
        FAKE_DOWN.with(|d| d.borrow_mut().push(Num1));
        assert!(shortcuts.numpad_rule_allows(&row), "sin variante de numpad, ambas teclas valen");
        assert!(shortcuts.numpad_rule_allows(&numpad));
        // An action is bound to the keypad: the number row stops responding to the keypad, and the keypad does.
        shortcuts.assign(Context::Default, Command::VideoJumpEnd, numpad);
        assert!(!shortcuts.numpad_rule_allows(&row), "ahora el numpad tiene su propia acción");
        assert!(shortcuts.numpad_rule_allows(&numpad));
        // Without the keypad pressed, the keypad combination does not apply and the number-row one does.
        FAKE_DOWN.with(|d| d.borrow_mut().clear());
        assert!(!shortcuts.numpad_rule_allows(&numpad));
        assert!(shortcuts.numpad_rule_allows(&row));
    }

    #[test]
    fn the_documented_defaults_are_in_place() {
        let shortcuts = Shortcuts::with_defaults();
        let default = Context::Default;
        // Factory shortcuts documented in the Shortcuts help.
        let expected = [
            (Command::SubtitleNew, KeyChord::ctrl(egui::Key::N)),
            (Command::SubtitleOpen, KeyChord::ctrl(egui::Key::O)),
            (Command::SubtitleSave, KeyChord::ctrl(egui::Key::S)),
            (Command::SubtitleSaveAs, KeyChord::ctrl_shift(egui::Key::S)),
            (Command::AppExit, KeyChord::ctrl(egui::Key::Q)),
            (Command::AppOptions, KeyChord::alt(egui::Key::O)),
            (Command::EditUndo, KeyChord::ctrl(egui::Key::Z)),
            (Command::EditRedo, KeyChord::ctrl(egui::Key::Y)),
            (Command::LineCut, KeyChord::ctrl(egui::Key::X)),
            (Command::LineCopy, KeyChord::ctrl(egui::Key::C)),
            (Command::LinePaste, KeyChord::ctrl(egui::Key::V)),
            (Command::LinePasteOver, KeyChord::ctrl_shift(egui::Key::V)),
            (Command::LineDelete, KeyChord::ctrl(egui::Key::Delete)),
            (Command::LineSplitBefore, KeyChord::ctrl(egui::Key::D)),
            (Command::LineSplitAfter, KeyChord::ctrl_shift(egui::Key::D)),
            (Command::SubtitleFind, KeyChord::ctrl(egui::Key::F)),
            (Command::SubtitleFindNext, KeyChord::new(egui::Key::F3)),
            (Command::EditFindReplace, KeyChord::ctrl(egui::Key::H)),
            (Command::TimeShift, KeyChord::ctrl(egui::Key::I)),
            (Command::TimeSnapStartVideo, KeyChord::ctrl(egui::Key::Num3)),
            (Command::TimeSnapEndVideo, KeyChord::ctrl(egui::Key::Num4)),
            (Command::VideoJumpStart, KeyChord::ctrl(egui::Key::Num1)),
            (Command::VideoJumpEnd, KeyChord::ctrl(egui::Key::Num2)),
            (Command::VideoJump, KeyChord::ctrl(egui::Key::G)),
            (Command::VideoPlay, KeyChord::new(egui::Key::Space)),
            (Command::VideoPlay, KeyChord::ctrl(egui::Key::P)),
            (Command::HelpContents, KeyChord::new(egui::Key::F1)),
        ];
        for (command, chord) in expected {
            assert!(
                shortcuts.chords(default, command).contains(&chord),
                "{} debería tener {}",
                command.id(),
                chord.label()
            );
        }
        // Save also with F2.
        assert!(shortcuts
            .chords(default, Command::SubtitleSave)
            .contains(&KeyChord::new(egui::Key::F2)));

        // Own contexts.
        assert!(shortcuts
            .chords(Context::Audio, Command::AudioPlaySelection)
            .contains(&KeyChord::shift(egui::Key::Space)));
        assert!(shortcuts
            .chords(Context::Audio, Command::AudioPlayToggle)
            .contains(&KeyChord::new(egui::Key::B)));
        for context in [Context::Video, Context::SubtitleGrid] {
            assert!(shortcuts
                .chords(context, Command::VideoFramePrev)
                .contains(&KeyChord::new(egui::Key::ArrowLeft)));
            assert!(shortcuts
                .chords(context, Command::VideoFrameNextKeyframe)
                .contains(&KeyChord::shift(egui::Key::ArrowRight)));
            assert!(shortcuts
                .chords(context, Command::VideoFramePrevBoundary)
                .contains(&KeyChord::ctrl(egui::Key::ArrowLeft)));
            assert!(shortcuts
                .chords(context, Command::VideoFramePrevLarge)
                .contains(&KeyChord::alt(egui::Key::ArrowLeft)));
        }
        assert!(shortcuts
            .chords(Context::SubtitleGrid, Command::LineMoveUp)
            .contains(&KeyChord::alt(egui::Key::ArrowUp)));

        // The frame-step family also belongs to Default, so it works away from the video and the grid.
        // Large steps keep Alt+arrow first (the menu label) and add Ctrl+Shift+arrow.
        for (command, chord) in [
            (Command::VideoFramePrev, KeyChord::new(egui::Key::ArrowLeft)),
            (Command::VideoFrameNext, KeyChord::new(egui::Key::ArrowRight)),
            (Command::VideoFramePrevKeyframe, KeyChord::shift(egui::Key::ArrowLeft)),
            (Command::VideoFrameNextKeyframe, KeyChord::shift(egui::Key::ArrowRight)),
            (Command::VideoFramePrevBoundary, KeyChord::ctrl(egui::Key::ArrowLeft)),
            (Command::VideoFrameNextBoundary, KeyChord::ctrl(egui::Key::ArrowRight)),
            (Command::VideoFramePrevLarge, KeyChord::alt(egui::Key::ArrowLeft)),
            (Command::VideoFrameNextLarge, KeyChord::alt(egui::Key::ArrowRight)),
            (Command::VideoFramePrevLarge, KeyChord::ctrl_shift(egui::Key::ArrowLeft)),
            (Command::VideoFrameNextLarge, KeyChord::ctrl_shift(egui::Key::ArrowRight)),
            (Command::SubtitleFindPrev, KeyChord::shift(egui::Key::F3)),
        ] {
            assert!(
                shortcuts.chords(default, command).contains(&chord),
                "{} debería tener {}",
                command.id(),
                chord.label()
            );
        }
        assert_eq!(shortcuts.label(Command::VideoFramePrevLarge), "Alt+←");
        assert_eq!(shortcuts.label(Command::VideoFrameNextLarge), "Alt+→");
        assert_eq!(shortcuts.chord_list(Command::VideoFramePrevLarge), "Alt+←, Ctrl+Shift+←");
        assert_eq!(shortcuts.chord_list(Command::VideoFrameNextLarge), "Alt+→, Ctrl+Shift+→");
        assert_eq!(shortcuts.label(Command::SubtitleFindPrev), "Shift+F3");
    }

    #[test]
    fn no_conflicts_in_the_default_table() {
        let shortcuts = Shortcuts::with_defaults();
        let conflicts = shortcuts.conflicts();
        assert!(
            conflicts.is_empty(),
            "conflictos por omisión: {conflicts:?}"
        );
        // Nor when each context is added to Default (real usage).
        let effective = shortcuts.effective_conflicts();
        assert!(
            effective.is_empty(),
            "conflictos efectivos por omisión: {effective:?}"
        );
    }

    #[test]
    fn file_format_round_trips() {
        for chord in [
            KeyChord::ctrl(egui::Key::S),
            KeyChord::ctrl_shift(egui::Key::S),
            KeyChord::new(egui::Key::F3),
            KeyChord::alt(egui::Key::ArrowUp),
            KeyChord::ctrl(egui::Key::Num3),
            KeyChord::shift(egui::Key::ArrowRight),
            KeyChord::ctrl(egui::Key::Delete),
        ] {
            let text = chord.to_file();
            assert_eq!(
                KeyChord::from_file(&text),
                Some(chord),
                "ida y vuelta de {text}"
            );
        }
        assert_eq!(KeyChord::from_file("Ctrl-Shift-S").map(|c| c.label()), Some("Ctrl+Shift+S".to_owned()));
        assert_eq!(KeyChord::from_file("KP_Enter"), None, "teclado numérico no soportado");
        assert_eq!(KeyChord::from_file("basura"), None);
    }

    #[test]
    fn assign_removes_the_previous_owner_and_reports_conflicts() {
        let mut shortcuts = Shortcuts::with_defaults();
        // Ctrl+S already belongs to Save; binding it to Save removes the previous one
        // (Save keeps its other shortcut, F2).
        shortcuts.assign(Context::Default, Command::SubtitleSaveAs, KeyChord::ctrl(egui::Key::S));
        assert!(
            !shortcuts
                .chords(Context::Default, Command::SubtitleSave)
                .contains(&KeyChord::ctrl(egui::Key::S)),
            "Guardar ya no responde a Ctrl+S"
        );
        assert!(shortcuts
            .chords(Context::Default, Command::SubtitleSave)
            .contains(&KeyChord::new(egui::Key::F2)));
        assert!(shortcuts
            .chords(Context::Default, Command::SubtitleSaveAs)
            .contains(&KeyChord::ctrl(egui::Key::S)));
        assert!(shortcuts.conflicts().is_empty());

        // Unbound, there is no owner of the shortcut and no conflict is invented.
        shortcuts.clear(Context::Default, Command::SubtitleSaveAs);
        assert!(shortcuts.chords(Context::Default, Command::SubtitleSaveAs).is_empty());
    }

    #[test]
    fn overrides_persist_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hotkeys.json");
        let mut shortcuts = Shortcuts::with_defaults();
        shortcuts.assign(Context::Default, Command::LineDuplicate, KeyChord::ctrl(egui::Key::L));
        shortcuts.clear(Context::Default, Command::HelpContents);
        shortcuts.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("edit/line/duplicate"), "{text}");
        assert!(text.contains("Ctrl-L"), "{text}");

        let loaded = Shortcuts::load(&path);
        assert!(loaded
            .chords(Context::Default, Command::LineDuplicate)
            .contains(&KeyChord::ctrl(egui::Key::L)));
        assert!(loaded.chords(Context::Default, Command::HelpContents).is_empty());
        // Anything untouched stays at the default values.
        assert!(loaded
            .chords(Context::Default, Command::SubtitleSave)
            .contains(&KeyChord::ctrl(egui::Key::S)));

        // The saved overrides are only the diff (a small file).
        assert_eq!(loaded.overrides().len(), 1, "solo el contexto Default cambió");
        assert_eq!(loaded.overrides()["Default"].len(), 2);

        // A missing or unreadable file breaks nothing.
        let missing = Shortcuts::load(&dir.path().join("no-existe.json"));
        assert!(missing
            .chords(Context::Default, Command::SubtitleSave)
            .contains(&KeyChord::ctrl(egui::Key::S)));
        std::fs::write(dir.path().join("malo.json"), "{no json").unwrap();
        let broken = Shortcuts::load(&dir.path().join("malo.json"));
        assert!(broken
            .chords(Context::Default, Command::SubtitleSave)
            .contains(&KeyChord::ctrl(egui::Key::S)));
    }

    #[test]
    fn labels_are_unique_per_command_and_readable() {
        let shortcuts = Shortcuts::with_defaults();
        assert_eq!(shortcuts.label(Command::SubtitleSave), "Ctrl+S");
        assert_eq!(shortcuts.label(Command::LinePasteOver), "Ctrl+Shift+V");
        assert_eq!(shortcuts.label(Command::VideoFrameNextKeyframe), "Shift+→");
        assert_eq!(shortcuts.label(Command::AudioPlaySelection), "Shift+Espacio");
        assert_eq!(shortcuts.label(Command::VideoPlay), "Espacio");
        // Every command has a non-empty label and id.
        for command in Command::ALL {
            assert!(!command.id().is_empty());
            assert!(!command.label().is_empty());
        }
    }

    #[test]
    fn no_default_chord_takes_the_command_palette_shortcut() {
        // The palette (Ctrl+Shift+P) is consumed before the registry, so a command bound to it would never run.
        let shortcuts = Shortcuts::with_defaults();
        for context in Context::ALL {
            for command in Command::ALL {
                assert!(
                    !shortcuts.chords(context, command).contains(&KeyChord::ctrl_shift(egui::Key::P)),
                    "{command:?} in {context:?} is bound to the palette's chord"
                );
            }
        }
    }

    #[test]
    fn quick_access_chords_are_on_the_default_context_without_conflicts() {
        let shortcuts = Shortcuts::with_defaults();
        let default = Context::Default;
        let expected = [
            (Command::OcrCurrentFrame, KeyChord::ctrl_shift(egui::Key::R)),
            (Command::OcrScreenPicker, KeyChord::ctrl_shift(egui::Key::G)),
            (Command::VideoSaveFrame, KeyChord::ctrl_shift(egui::Key::E)),
            (Command::VideoCopyFrame, KeyChord::ctrl_shift(egui::Key::C)),
            (Command::LineToggleComment, KeyChord::ctrl_shift(egui::Key::K)),
            (Command::PlayheadNextLine, KeyChord::ctrl(egui::Key::ArrowDown)),
            (Command::PlayheadPrevLine, KeyChord::ctrl(egui::Key::ArrowUp)),
            (Command::WarningNext, KeyChord::alt(egui::Key::PageDown)),
            (Command::WarningPrev, KeyChord::alt(egui::Key::PageUp)),
            (Command::CopyPlayheadTime, KeyChord::ctrl_shift(egui::Key::U)),
            (Command::WorkspaceSubtitling, KeyChord::new(egui::Key::F5)),
            (Command::WorkspaceTiming, KeyChord::new(egui::Key::F6)),
            (Command::WorkspaceReview, KeyChord::new(egui::Key::F7)),
            (Command::WorkspaceEdit, KeyChord::new(egui::Key::F8)),
            (Command::ToolStyleManager, KeyChord::ctrl_shift(egui::Key::M)),
            (Command::TimelineZoomSelection, KeyChord::ctrl_shift(egui::Key::Z)),
            (Command::SubtitleFindPrev, KeyChord::shift(egui::Key::F3)),
        ];
        for (command, chord) in expected {
            assert!(
                shortcuts.chords(default, command).contains(&chord),
                "{} debería tener {}",
                command.id(),
                chord.label()
            );
        }
        assert!(shortcuts.effective_conflicts().is_empty(), "{:?}", shortcuts.effective_conflicts());
        let mut ids: Vec<_> = Command::ALL.iter().map(|command| command.id()).collect();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "Command::ALL repite un id");
        assert_eq!(shortcuts.label(Command::SubtitleSave), "Ctrl+S");
        assert_eq!(shortcuts.label(Command::VideoPlay), "Espacio");
        assert_eq!(shortcuts.label(Command::VideoFrameNextKeyframe), "Shift+→");
    }

    #[test]
    fn reset_restores_defaults() {
        let mut shortcuts = Shortcuts::with_defaults();
        shortcuts.clear(Context::Default, Command::SubtitleSave);
        assert!(shortcuts.chords(Context::Default, Command::SubtitleSave).is_empty());
        shortcuts.reset_to_defaults();
        assert!(shortcuts
            .chords(Context::Default, Command::SubtitleSave)
            .contains(&KeyChord::ctrl(egui::Key::S)));
        assert!(shortcuts.overrides().is_empty());
    }
}
