//! Persistent application preferences (`%APPDATA%/SnapCue/settings.json`).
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
        self.subtitles_width = self.subtitles_width.clamp(150.0, 2400.0);
        self.edit_width = self.edit_width.clamp(150.0, 2400.0);
        self.waveform_height = self.waveform_height.clamp(48.0, 1600.0);
        self.lane_height = self.lane_height.clamp(40.0, 520.0);
        self.wave_amp = if self.wave_amp.is_finite() { self.wave_amp.clamp(0.25, 8.0) } else { 1.0 };
        self.review_height = self.review_height.clamp(80.0, 1600.0);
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
    pub voice_selection: snapcue_ai::models::voice_modes::VoiceSelection,
    /// Last position and size of the main window.
    pub window: Option<WindowGeometry>,
    /// Last folder used in file dialogs.
    pub last_dir: Option<PathBuf>,
    /// Recently opened files (newest first).
    pub recent: Vec<PathBuf>,
    /// Autosave of the documents with unsaved changes.
    pub autosave_enabled: bool,
    /// Minimum time between two drafts of the same document, in seconds.
    pub autosave_interval_s: u32,
    /// Where the drafts go.
    pub autosave_location: AutosaveLocation,
    /// Folder chosen for the drafts (with [`AutosaveLocation::Folder`]).
    pub autosave_folder: Option<PathBuf>,
    /// When the tabs of the last session are opened again at start.
    pub reopen_session: ReopenSession,
    /// Frees memory and writes every draft when the system is about to run out of memory.
    pub memory_guard: bool,
    /// Free memory (MB) below which the guard acts.
    pub memory_guard_mb: u32,
    /// Videos of other tabs kept open for instant switching (0–2; fewer uses less memory).
    pub parked_videos: u32,
}

/// Folder for the autosave drafts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AutosaveLocation {
    /// `%APPDATA%\SnapCue\autosave` (also keeps drafts of documents without a file).
    #[default]
    AppFolder,
    /// `<file>.autosave` next to each file.
    NextToFile,
    /// A folder the user chose.
    Folder,
}

/// When the previous session's tabs are reopened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReopenSession {
    Never,
    /// Only if the application did not close normally (a crash, lack of memory, a power cut).
    #[default]
    AfterCrash,
    Always,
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
            autosave_enabled: true,
            autosave_interval_s: 30,
            autosave_location: AutosaveLocation::AppFolder,
            autosave_folder: None,
            reopen_session: ReopenSession::AfterCrash,
            memory_guard: true,
            memory_guard_mb: 1024,
            parked_videos: 2,
        }
    }
}

/// `%APPDATA%\SnapCue\autosave`: the drafts folder inside SnapCue's own data.
pub fn app_autosave_dir() -> Option<PathBuf> {
    snapcue_platform::paths::config_dir().ok().map(|dir| dir.join("autosave"))
}

impl Settings {
    /// Autosave as the core applies it (`app_dir` is the SnapCue drafts folder).
    pub fn autosave_config(&self, app_dir: Option<PathBuf>) -> crate::core::AutosaveConfig {
        let folder = match self.autosave_location {
            AutosaveLocation::AppFolder => app_dir,
            AutosaveLocation::NextToFile => None,
            AutosaveLocation::Folder => self.autosave_folder.clone().or(app_dir),
        };
        crate::core::AutosaveConfig {
            enabled: self.autosave_enabled,
            interval: std::time::Duration::from_secs(self.autosave_interval_s.max(1) as u64),
            folder,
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
        self.autosave_interval_s = self.autosave_interval_s.clamp(5, 3600);
        self.memory_guard_mb = self.memory_guard_mb.clamp(256, 16_384);
        self.parked_videos = self.parked_videos.min(2);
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

    /// Default path: `%APPDATA%/SnapCue/settings.json`.
    pub fn default_path() -> Option<PathBuf> {
        snapcue_platform::paths::config_dir()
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

    /// Folder of the settings file (`None` when the settings are not written to disk, as in tests).
    pub fn folder(&self) -> Option<PathBuf> {
        self.path.as_ref().and_then(|path| path.parent()).map(Path::to_path_buf)
    }

    /// Time left until a pending deferred save is due (`None` when nothing is pending). The window asks for a frame
    /// then, so a change made just before it went idle is still written.
    pub fn flush_due_in(&self) -> Option<Duration> {
        self.dirty.then(|| self.interval.saturating_sub(self.last_save.elapsed()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane_and_clamped() {
        let mut settings = Settings::default();
        settings.volume = 5.0;
        settings.video_zoom = 100.0;
        settings.panels.subtitles_width = 10.0;
        settings.clamp();
        assert_eq!(settings.volume, 1.0);
        assert_eq!(settings.video_zoom, 8.0);
        settings.ui_scale = 9.0;
        settings.clamp();
        assert_eq!(settings.ui_scale, 2.0);
        settings.ui_scale = 0.1;
        settings.clamp();
        assert_eq!(settings.ui_scale, 0.75);
        assert_eq!(settings.panels.subtitles_width, 150.0);
        assert_eq!(settings.theme, ThemeChoice::Dark);
        assert!(settings.panels.video && settings.panels.waveform);
        settings.panels.grid_time_width = 1.0;
        settings.panels.grid_style_width = 9999.0;
        settings.clamp();
        assert_eq!(settings.panels.grid_time_width, 60.0);
        assert_eq!(settings.panels.grid_style_width, 220.0);
        settings.large_step_frames = 0;
        settings.clamp();
        assert_eq!(settings.large_step_frames, 2);
    }

    #[test]
    fn the_resample_choices_survive_a_restart_and_old_files_still_ask() {
        assert!(Settings::default().ask_resample);
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("ask_resample");
        value.as_object_mut().unwrap().remove("resample_left_alone");
        let loaded: Settings = serde_json::from_value(value).unwrap();
        assert!(loaded.ask_resample && loaded.resample_left_alone.is_empty());
        let mut settings = Settings::default();
        settings.resample_left_alone.push("C:\\a.ass|3840x2160|1920x1080".to_owned());
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.resample_left_alone, settings.resample_left_alone);
    }

    #[test]
    fn sign_handle_only_defaults_to_true_also_for_old_files() {
        assert!(Settings::default().sign_handle_only);
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("sign_handle_only");
        let loaded: Settings = serde_json::from_value(value).unwrap();
        assert!(loaded.sign_handle_only, "an old settings file keeps the safe default");
    }

    #[test]
    fn round_trip_and_atomic_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::default();
        settings.theme = ThemeChoice::Light;
        settings.panels.subtitles = false;
        settings.panels.edit_width = 512.0;
        settings.volume = 0.4;
        settings.voice_language = "es".to_owned();
        settings.save(&path).unwrap();

        let loaded = Settings::load(&path);
        assert_eq!(loaded, settings);
        assert!(!path.with_extension("json.tmp").exists(), "sin temporales");

        // A file saved by a text editor with a byte order mark still loads (it used to fall back to the defaults).
        std::fs::write(&path, format!("\u{feff}{}", serde_json::to_string(&settings).unwrap())).unwrap();
        assert_eq!(Settings::load(&path), settings);

        // Corrupt or missing file → default values, without panicking.
        std::fs::write(&path, "{ roto").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert_eq!(
            Settings::load(&dir.path().join("no-existe.json")),
            Settings::default()
        );
    }

    #[test]
    fn recents_are_unique_and_capped() {
        let mut settings = Settings::default();
        for index in 0..(MAX_RECENT + 4) {
            settings.remember_recent(Path::new(&format!("C:/videos/e{index}.mkv")));
        }
        assert_eq!(settings.recent.len(), MAX_RECENT);
        assert_eq!(
            settings.recent[0],
            PathBuf::from(format!("C:/videos/e{}.mkv", MAX_RECENT + 3))
        );
        // Repeating a path moves it to the top without duplicating it.
        settings.remember_recent(Path::new("C:/videos/e5.mkv"));
        assert_eq!(settings.recent[0], PathBuf::from("C:/videos/e5.mkv"));
        assert_eq!(
            settings
                .recent
                .iter()
                .filter(|path| path.ends_with("e5.mkv"))
                .count(),
            1
        );
    }

    #[test]
    fn store_saves_only_when_dirty_and_forced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut store = SettingsStore::new(Settings::default(), Some(path.clone()));
        assert!(!store.is_dirty());
        assert!(!store.flush(false).unwrap(), "nada que guardar");

        store.settings_mut().theme = ThemeChoice::Light;
        assert!(store.is_dirty());
        // The interval avoids writing on every frame…
        assert!(!store.flush(false).unwrap());
        assert!(store.is_dirty());
        // …and `force` (closing, Save button) does write.
        assert!(store.flush(true).unwrap());
        assert!(!store.is_dirty());
        assert_eq!(Settings::load(&path).theme, ThemeChoice::Light);

        // Without a path (no %APPDATA%) it does not fail: it just stops being pending.
        let mut store = SettingsStore::new(Settings::default(), None);
        store.touch();
        assert!(!store.flush(true).unwrap());
        assert!(!store.is_dirty());
    }
}
