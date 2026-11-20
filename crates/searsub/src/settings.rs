//! Persistent application preferences (`%APPDATA%/SearSubAI/settings.json`).
//!
//! Stores only user preferences (theme, panels, volume, zoom, voice…);
//! project data lives in the ASS file, and the regenerable cache in
//! `%LOCALAPPDATA%`. Writes are atomic and tolerant: an unreadable file
//! does not break startup (the default values are used).

use crate::{t, tf};
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Interface theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// The application's own dark theme.
    Dark,
    /// Light theme.
    Light,
    /// Follows the system theme (dark if it cannot be determined).
    System,
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self::Dark
    }
}

impl ThemeChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => t!("Oscuro"),
            Self::Light => t!("Claro"),
            Self::System => t!("Seguir el sistema"),
        }
    }

    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::Dark, ThemeChoice::Light, ThemeChoice::System];
}

/// Visibility and sizes of the panels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSettings {
    pub subtitles: bool,
    pub edit: bool,
    pub video: bool,
    pub waveform: bool,
    pub subtitles_width: f32,
    pub edit_width: f32,
    pub waveform_height: f32,
    /// Height of the dialogue track (above the waveform) in the timeline.
    pub lane_height: f32,
    /// Vertical zoom of the waveform (1.0 = normal).
    pub wave_amp: f32,
    /// Height of the subtitle panel (at the bottom) in Review mode.
    pub review_height: f32,
    /// Width of the time columns (start/end) in the table.
    pub grid_time_width: f32,
    /// Width of the style column in the table.
    pub grid_style_width: f32,
}

impl Default for PanelSettings {
    fn default() -> Self {
        Self {
            subtitles: true,
            edit: true,
            video: true,
            waveform: true,
            subtitles_width: 380.0,
            edit_width: 300.0,
            waveform_height: 96.0,
            lane_height: 44.0,
            wave_amp: 1.0,
            review_height: 260.0,
            grid_time_width: 74.0,
            grid_style_width: 84.0,
        }
    }
}

impl PanelSettings {
    /// Clamps the sizes to a reasonable range (in case the file contains garbage).
    pub fn clamp(&mut self) {
        self.subtitles_width = self.subtitles_width.clamp(200.0, 1200.0);
        self.edit_width = self.edit_width.clamp(200.0, 1200.0);
        self.waveform_height = self.waveform_height.clamp(48.0, 900.0);
        self.lane_height = self.lane_height.clamp(40.0, 520.0);
        self.wave_amp = if self.wave_amp.is_finite() { self.wave_amp.clamp(0.25, 8.0) } else { 1.0 };
        self.review_height = self.review_height.clamp(140.0, 900.0);
        self.grid_time_width = self.grid_time_width.clamp(60.0, 130.0);
        self.grid_style_width = self.grid_style_width.clamp(50.0, 220.0);
    }
}

/// Where the main window was: position and size in points (the window decoration included for the position), and
/// whether it was maximized. Restored when the application starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

/// Default for preferences that older files do not contain yet.
fn default_true() -> bool {
    true
}

fn default_sign_handle_only() -> bool {
    true
}

/// Full set of preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// Scale of the whole interface (1.0 = 100 %).
    pub ui_scale: f32,
    /// High contrast (on top of the dark theme).
    pub high_contrast: bool,
    /// Last workspace chosen.
    pub workspace: Workspace,
    /// Chosen OCR engine (`ppocrv5` or `lens`).
    pub ocr_engine: String,
    /// Voice activity detection (VAD) enabled in the voice panel.
    pub voice_vad: bool,
    pub panels: PanelSettings,
    pub volume: f32,
    /// Video zoom (1.0 = fit to the window; >1 = zoomed in).
    pub video_zoom: f32,
    /// The Position tool only moves a sign when the drag starts on its handle (not on the text).
    #[serde(default = "default_sign_handle_only")]
    pub sign_handle_only: bool,
    /// Ask what to do when the script and the video differ in resolution.
    #[serde(default = "default_true")]
    pub ask_resample: bool,
    /// Scripts the user chose to leave as they are, as `path|script size|video size` (the question is not asked again).
    #[serde(default)]
    pub resample_left_alone: Vec<String>,
    /// Frames skipped by «Large step forward» and «Large step back» (Alt+←/→).
    pub large_step_frames: u32,
    /// Selecting a line in the table jumps the video to its start.
    pub seek_on_select: bool,
    /// Subtitle edit area next to the video.
    pub edit_area: bool,
    /// Interface language (Auto follows the operating system).
    pub language: crate::i18n::Language,
    /// Safe-area guides (action 90 %, title 80 %) over the video.
    pub safe_zone: bool,
    /// Maximum width of the video preview in pixels (0 = full size).
    pub preview_width: u32,
    /// Play with GPU decoding and color conversion on the GPU when possible (if it fails, FFMS2 is used).
    pub direct_video: bool,
    /// Converts HDR video (PQ/HLG) to SDR so that it displays its colors.
    pub tone_mapping: bool,
    /// Peak luminance of the HDR source when the file does not declare it.
    pub hdr_peak_nits: f32,
    /// Reading indicators for the lines (characters, CPS, duration, overlap) and their limits.
    pub checks: crate::subtext::Checks,
    /// Last values used for each animation (`fx_params[id][key]`).
    pub fx_params: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f32>>,
    /// Recently used colours (newest first, RGB).
    #[serde(default)]
    pub recent_colors: Vec<[u8; 3]>,
    /// Animated SnapCue intro shown when the application opens.
    pub show_splash: bool,
    /// Last language used for voice (`""` = automatic).
    pub voice_language: String,
    /// File name of the preferred voice model.
    pub voice_model: String,
    /// Voice recognition mode (Supreme, Intermediate or Fast) and its model.
    pub voice_selection: searsub_ai::models::voice_modes::VoiceSelection,
    /// Last position and size of the main window.
    pub window: Option<WindowGeometry>,
    /// Last folder used in file dialogs.
    pub last_dir: Option<PathBuf>,
    /// Recently opened files (newest first).
    pub recent: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            ui_scale: 1.0,
            high_contrast: false,
            workspace: Workspace::default(),
            ocr_engine: String::new(),
            voice_vad: true,
            panels: PanelSettings::default(),
            volume: 1.0,
            video_zoom: 1.0,
            sign_handle_only: true,
            ask_resample: true,
            resample_left_alone: Vec::new(),
            large_step_frames: 10,
            seek_on_select: true,
            edit_area: true,
            safe_zone: false,
            language: crate::i18n::Language::Auto,
            preview_width: crate::core::DEFAULT_PREVIEW_WIDTH,
            direct_video: true,
            tone_mapping: true,
            hdr_peak_nits: 1000.0,
            checks: crate::subtext::Checks::default(),
            fx_params: Default::default(),
            recent_colors: Vec::new(),
            show_splash: true,
            voice_language: String::new(),
            voice_model: String::new(),
            voice_selection: Default::default(),
            window: None,
            last_dir: None,
            recent: Vec::new(),
        }
    }
}

/// Maximum number of recent files to keep.
pub const MAX_RECENT: usize = 10;

/// Maximum number of recent colours to keep.
pub const MAX_RECENT_COLORS: usize = 12;

impl Settings {
    /// Normalizes out-of-range values.
    pub fn clamp(&mut self) {
        self.volume = self.volume.clamp(0.0, 1.0);
        self.voice_selection = std::mem::take(&mut self.voice_selection).sanitized();
        self.hdr_peak_nits = self.hdr_peak_nits.clamp(100.0, 10_000.0);
        self.ui_scale = self.ui_scale.clamp(0.75, 2.0);
        self.video_zoom = self.video_zoom.clamp(0.25, 8.0);
        self.large_step_frames = self.large_step_frames.clamp(2, 5000);
        self.panels.clamp();
        if self.recent.len() > MAX_RECENT {
            self.recent.truncate(MAX_RECENT);
        }
        if self.recent_colors.len() > MAX_RECENT_COLORS {
            self.recent_colors.truncate(MAX_RECENT_COLORS);
        }
    }

    /// Adds a path to the recent files (no duplicates, newest first).
    pub fn remember_recent(&mut self, path: &Path) {
        let path = path.to_path_buf();
        self.recent.retain(|existing| existing != &path);
        self.recent.insert(0, path);
        self.recent.truncate(MAX_RECENT);
    }

    /// Default path: `%APPDATA%/SearSubAI/settings.json`.
    pub fn default_path() -> Option<PathBuf> {
        searsub_platform::paths::config_dir()
            .ok()
            .map(|dir| dir.join("settings.json"))
    }

    /// Loads from the file (default values if it does not exist or is corrupt).
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(text.trim_start_matches('\u{feff}')) {
            Ok(mut settings) => {
                settings.clamp();
                settings
            }
            Err(_) => Self::default(),
        }
    }

    /// Saves with an atomic write.
    pub fn save(&self, path: &Path) -> Result<PathBuf, String> {
        let mut clean = self.clone();
        clean.clamp();
        let json = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| tf!("no se pudo crear {dir}: {e}", dir = parent.display(), e = e))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| tf!("no se pudo escribir: {e}", e = e))?;
        std::fs::rename(&tmp, path).map_err(|e| tf!("no se pudo guardar: {e}", e = e))?;
        Ok(path.to_path_buf())
    }

    /// Loads from the default path.
    pub fn load_default() -> Self {
        match Self::default_path() {
            Some(path) => Self::load(&path),
            None => Self::default(),
        }
    }

    /// Saves to the default path.
    pub fn save_default(&self) -> Result<PathBuf, String> {
        let path = Self::default_path().ok_or_else(|| t!("sin %APPDATA%").to_owned())?;
        self.save(&path)
    }
}

/// Wrapper with deferred save state (does not write on every frame).
#[derive(Debug)]
pub struct SettingsStore {
    settings: Settings,
    path: Option<PathBuf>,
    dirty: bool,
    last_save: Instant,
    /// Minimum interval between automatic saves.
    pub interval: Duration,
}

impl SettingsStore {
    pub fn new(settings: Settings, path: Option<PathBuf>) -> Self {
        Self {
            settings,
            path,
            dirty: false,
            last_save: Instant::now(),
            interval: Duration::from_secs(10),
        }
    }

    /// Loads the user preferences.
    pub fn load() -> Self {
        Self::new(Settings::load_default(), Settings::default_path())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Stops writing to disk (evidence captures with temporary options).
    pub fn detach(&mut self) {
        self.path = None;
    }

    /// Mutable access; marks the settings as pending save.
    pub fn settings_mut(&mut self) -> &mut Settings {
        self.dirty = true;
        &mut self.settings
    }

    /// Marks changes as pending without touching the values.
    pub fn touch(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Saves if there are changes and the interval has passed (or if `force`).
    pub fn flush(&mut self, force: bool) -> Result<bool, String> {
        if !self.dirty {
            return Ok(false);
        }
        if !force && self.last_save.elapsed() < self.interval {
            return Ok(false);
        }
        let Some(path) = self.path.clone() else {
            self.dirty = false;
            return Ok(false);
        };
        self.settings.save(&path)?;
        self.dirty = false;
        self.last_save = Instant::now();
        Ok(true)
    }
}

