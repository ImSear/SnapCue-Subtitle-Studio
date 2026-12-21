//! Versioned shared data. Services never depend on a UI or a native decoder.
pub mod i18n;
pub mod wake;

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicBool, Ordering}}};

#[derive(Debug)]
pub enum Error {
    Message(String),
    Cancelled,
    Io(std::io::Error),
    Json(serde_json::Error),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Message(message) => f.write_str(message),
            Error::Cancelled => f.write_str(&crate::t!("Operación cancelada")),
            Error::Io(error) => write!(f, "{error}"),
            Error::Json(error) => write!(f, "{error}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Json(error) => Some(error),
            _ => None,
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self { Error::Io(value) }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self { Error::Json(value) }
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn error(value: impl ToString) -> Error { Error::Message(value.to_string()) }

/// Microseconds. Frame numbers must never be substituted for timestamps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Time(pub i64);
impl Time {
    pub fn from_ms(value: i64) -> Self { Self(value.saturating_mul(1000)) }
    pub fn ms(self) -> i64 { self.0 / 1000 }
    pub fn seconds(self) -> f64 { self.0 as f64 / 1_000_000.0 }
    pub fn ass(self) -> String {
        let cs = self.0.max(0) / 10_000;
        format!("{}:{:02}:{:02}.{:02}", cs / 360000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
    }
    pub fn parse(value: &str) -> Result<Self> {
        let v = value.trim().replace(',', ".");
        let parts: Vec<_> = v.split(':').collect();
        if parts.len() != 3 { return Err(error(crate::t!("Tiempo esperado: h:mm:ss.cc"))); }
        let h: i64 = parts[0].parse().map_err(error)?;
        let m: i64 = parts[1].parse().map_err(error)?;
        let s: f64 = parts[2].parse().map_err(error)?;
        if h < 0 || !(0..60).contains(&m) || !s.is_finite() || !(0.0..60.0).contains(&s) { return Err(error(crate::t!("Tiempo fuera de rango"))); }
        h.checked_mul(3_600_000_000)
            .and_then(|us| us.checked_add(m * 60_000_000))
            .and_then(|us| us.checked_add((s * 1_000_000.0).round() as i64))
            .map(Self)
            .ok_or_else(|| error(crate::t!("Tiempo fuera de rango")))
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rational { pub numerator: i64, pub denominator: i64 }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleLine {
    pub id: u64, pub layer: i32, pub start: Time, pub end: Time,
    pub style: String, pub actor: String, pub margin_l: String, pub margin_r: String,
    pub margin_v: String, pub effect: String, pub text: String, pub comment: bool,
    #[serde(default)] pub extra: BTreeMap<String, String>,
}
impl Default for SubtitleLine {
    fn default() -> Self { Self { id: 1, layer: 0, start: Time::default(), end: Time::from_ms(5000), style: "Default".into(), actor: String::new(), margin_l: "0".into(), margin_r: "0".into(), margin_v: "0".into(), effect: String::new(), text: String::new(), comment: false, extra: BTreeMap::new() } }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssSection { pub name: String, pub lines: Vec<String> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capture {
    pub id: String, pub episode: String, pub style: String,
    pub start: Option<Time>, pub end: Option<Time>, pub original: PathBuf,
    pub crop: Option<PathBuf>, pub text: String, pub translation: String,
    #[serde(default)] pub raw: serde_json::Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub schema_version: u32, pub revision: u64, pub title: String,
    pub lines: Vec<SubtitleLine>, pub sections: Vec<AssSection>,
    pub event_format: Vec<String>, pub media_path: Option<PathBuf>,
    #[serde(default)] pub captures: Vec<Capture>,
    #[serde(default)] pub extra: BTreeMap<String, serde_json::Value>,
}
impl Default for Document {
    fn default() -> Self { Self { schema_version: 1, revision: 0, title: crate::t!("Sin título"), lines: vec![],
        sections: vec![AssSection { name: "Script Info".into(), lines: vec!["ScriptType: v4.00+".into(), "PlayResX: 1920".into(), "PlayResY: 1080".into(), "YCbCr Matrix: TV.709".into()] }, AssSection { name: "V4+ Styles".into(), lines: vec!["Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding".into(), "Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1".into()] }],
        event_format: "Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text".split(',').map(|x| x.trim().to_owned()).collect(), media_path: None, captures: vec![], extra: BTreeMap::new() } }
}

#[derive(Debug, Clone, Default)]
pub struct Cancellation(pub Arc<AtomicBool>);
impl Cancellation { pub fn cancel(&self) { self.0.store(true, Ordering::Relaxed); } pub fn check(&self) -> Result<()> { if self.0.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) } } }
#[derive(Debug, Clone)]
pub struct JobContext { pub id: u64, pub revision: u64, pub cancellation: Cancellation }
#[derive(Debug, Clone)]
pub enum JobEvent<T> { Progress { id: u64, fraction: f32, message: String }, Complete { id: u64, revision: u64, result: T }, Failed { id: u64, message: String } }
#[derive(Debug, Clone)]
pub struct VideoFrame { pub number: usize, pub pts: Time, pub width: u32, pub height: u32, pub stride: usize, pub rgba: Arc<[u8]> }
/// HDR curve detected in the video.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HdrKind {
    /// SDR (or non-HDR transfer).
    #[default]
    None,
    /// ST 2084 (PQ), typical of HDR10 and Dolby Vision with a PQ base layer.
    Pq,
    /// ARIB STD-B67 (HLG), typical of iPhone and HDR broadcast.
    Hlg,
}

/// Transferencia PQ (H.273 `TransferCharacteristics` 16).
pub const TRANSFER_PQ: u8 = 16;
/// Transferencia HLG (H.273 `TransferCharacteristics` 18).
pub const TRANSFER_HLG: u8 = 18;
/// Matriz y primarios BT.2020 (H.273 `MatrixCoefficients` 9, `ColourPrimaries` 9).
pub const BT2020: u8 = 9;
/// H.273 "unspecified" value for matrix, primaries and transfer.
pub const UNSPECIFIED: u8 = 2;

/// Video color as declared by the file.
///
/// `matrix`, `primaries` and `transfer` are ITU-T H.273 codes (the same ones
/// used by FFmpeg); `UNSPECIFIED` (2) means the file does not declare it.
/// `bit_depth` comes from the decoder pixel format (8 if unrecognized).
/// `peak_nits` is the peak declared by the metadata (MaxCLL or the maximum
/// mastering display luminance), or `None` if absent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorInfo {
    pub matrix: u8,
    pub primaries: u8,
    pub transfer: u8,
    pub full_range: bool,
    pub bit_depth: u8,
    pub hdr: HdrKind,
    pub peak_nits: Option<f32>,
}

impl Default for ColorInfo {
    fn default() -> Self {
        Self { matrix: UNSPECIFIED, primaries: UNSPECIFIED, transfer: UNSPECIFIED, full_range: false, bit_depth: 8, hdr: HdrKind::None, peak_nits: None }
    }
}

#[derive(Debug, Clone)]
pub struct MediaInfo { pub path: PathBuf, pub width: u32, pub height: u32, pub frames: usize, pub timecodes: Vec<Time>, pub keyframes: Vec<usize>, pub audio_tracks: Vec<TrackInfo>, pub duration: Time, pub color: ColorInfo }
#[derive(Debug, Clone)]
pub struct TrackInfo { pub index: i32, pub label: String }
/// External store of PCM samples (for example, a mapped file).
///
/// Buffers that do not fit in the RAM budget are backed by disk;
/// consumers still see a `&[f32]` through the `Deref` of
/// [`AudioSamples`] and do not need to know where the samples live.
pub trait SampleStore: std::fmt::Debug + Send + Sync {
    fn samples(&self) -> &[f32];
}

/// PCM samples of an [`AudioBuffer`]: in RAM or delegated to a [`SampleStore`].
#[derive(Debug, Clone)]
pub enum AudioSamples {
    /// All samples in memory (usual case).
    Ram(Arc<[f32]>),
    /// Disk-backed samples (e.g. a mapped file): resident
    /// memory is decided by the virtual file system.
    Stored(Arc<dyn SampleStore>),
}

impl Default for AudioSamples {
    fn default() -> Self {
        Self::Ram(Arc::from(Vec::new()))
    }
}

impl AudioSamples {
    /// View of the channel-interleaved samples (no copy in either case).
    pub fn as_slice(&self) -> &[f32] {
        match self {
            Self::Ram(samples) => samples,
            Self::Stored(store) => store.samples(),
        }
    }

    /// Number of interleaved samples.
    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// No samples.
    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
}

impl std::ops::Deref for AudioSamples {
    type Target = [f32];

    fn deref(&self) -> &[f32] {
        self.as_slice()
    }
}

impl From<Vec<f32>> for AudioSamples {
    fn from(samples: Vec<f32>) -> Self {
        Self::Ram(samples.into())
    }
}

impl From<Box<[f32]>> for AudioSamples {
    fn from(samples: Box<[f32]>) -> Self {
        Self::Ram(samples.into())
    }
}

impl From<Arc<[f32]>> for AudioSamples {
    fn from(samples: Arc<[f32]>) -> Self {
        Self::Ram(samples)
    }
}

impl From<&[f32]> for AudioSamples {
    fn from(samples: &[f32]) -> Self {
        Self::Ram(samples.into())
    }
}

#[derive(Debug, Clone)]
pub struct AudioBuffer { pub sample_rate: u32, pub channels: u16, pub samples: AudioSamples }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrItem { pub text: String, pub confidence: f32, pub polygon: Vec<[f32; 2]>, pub translation: Option<String> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResult { pub items: Vec<OcrItem>, pub width: u32, pub height: u32 }

pub trait MediaService: Send {
    fn open(&mut self, path: &Path, cache: &Path, cancel: &Cancellation) -> Result<MediaInfo>;
    fn frame(&mut self, number: usize) -> Result<VideoFrame>;
    /// A cached editor picture. The decoder may prepare its continuous
    /// playback path here, before the presentation clock starts.
    fn preview_frame(&mut self, number: usize) -> Result<VideoFrame> {
        self.frame(number)
    }
    /// A frame for continuous playback. An optional buffer from a previous presentation
    /// can be reused if it is exclusively owned. Analysis uses `frame`.
    fn playback_frame(&mut self, number: usize, _buffer: Option<Arc<[u8]>>) -> Result<VideoFrame> {
        self.frame(number)
    }
    fn audio(&mut self, track: i32, rate: u32, cancel: &Cancellation) -> Result<AudioBuffer>;
    /// Enables or disables HDR-to-SDR video tone mapping; `peak_nits` is the
    /// source peak when the metadata does not declare it. By default, services
    /// that do not support it ignore it.
    fn set_tone_mapping(&mut self, _enabled: bool, _peak_nits: f32) {}
    /// Scaled preview: frames are delivered reduced to `max_width` wide
    /// (with the original aspect ratio) when it is less than the video width. 0 = full
    /// size. Only [`VideoFrame`] dimensions change; [`MediaInfo`] does not.
    /// By default, services that do not scale ignore it.
    fn set_preview_max_width(&mut self, _max_width: u32) {}
    /// Frees the video decoder (its reference frames and worker threads weigh hundreds of MB in 4K) while somebody else
    /// decodes the picture. The next [`Self::frame`] opens it again on demand. By default services have nothing to free.
    fn release_video_decoder(&mut self) {}
}

/// Scaled preview size for a maximum width: if `max_width` is less than
/// `width`, the width becomes `max_width` (even, at least 2) and the height follows the
/// aspect ratio (rounded and even, at least 2). With `max_width` 0 or greater than or equal to `width`, returns
/// the original size untouched.
pub fn preview_size(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    if max_width == 0 || width == 0 || max_width >= width {
        return (width, height);
    }
    let scaled_width = (max_width & !1).max(2);
    if scaled_width >= width {
        return (width, height);
    }
    let rounded = (height as u64 * scaled_width as u64 + width as u64 / 2) / width as u64;
    let scaled_height = ((rounded as u32) & !1).max(2);
    (scaled_width, scaled_height)
}
/// Subtitle layer over a transparent frame: only the box occupied by the active lines, with
/// PREMULTIPLIED alpha. This is what gets composited over the video when drawn on the GPU.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayImage {
    /// Top-left corner of the box within the `frame_width × frame_height` frame.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA, `width * height * 4` bytes.
    pub rgba: Arc<[u8]>,
    pub frame_width: u32,
    pub frame_height: u32,
}

/// Result of requesting the subtitle layer for an instant.
#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    /// Same as the last requested layer at the same size: no need to upload it again.
    Unchanged,
    /// No active lines.
    Empty,
    Image(OverlayImage),
}

pub trait SubtitleRenderer: Send {
    fn render(&mut self, frame: &VideoFrame, ass: &str, time: Time) -> Result<VideoFrame>;
    /// Render into a disposable frame when the decoder has relinquished its ownership.
    fn render_owned(&mut self, frame: VideoFrame, ass: &str, time: Time) -> Result<VideoFrame> {
        self.render(&frame, ass, time)
    }
    /// Subtitle layer for a `width × height` frame (no image underneath). By default it draws nothing.
    fn render_overlay(&mut self, _width: u32, _height: u32, _ass: &str, _time: Time) -> Result<Overlay> {
        Ok(Overlay::Empty)
    }
    /// Subtitle storage size: the native video size, even if the
    /// rendered frame is reduced by the preview. With `ScaledBorderAndShadow: no`
    /// borders and shadows depend on it. By default the frame size is used.
    fn set_storage_size(&mut self, _width: u32, _height: u32) {}
}
pub trait ProjectStore { fn load(&self, path: &Path) -> Result<Document>; fn save(&self, path: &Path, document: &Document) -> Result<()>; }
pub trait CacheStore { fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>>; fn put(&mut self, key: &str, data: &[u8]) -> Result<()>; }
pub trait PlatformService { fn capture_desktop(&self) -> Result<VideoFrame>; fn store_secret(&self, name: &str, value: &str) -> Result<()>; fn read_secret(&self, name: &str) -> Result<Option<String>>; }
pub trait AutomationHost: Send {
    /// Loads `source` and runs the **first** entry it declares (shortcut for
    /// tests/CLI). To choose an entry: `load` + `run_entry`.
    fn run(&mut self, source: &str, document: &Document, selected: &[usize], cancel: &Cancellation) -> Result<Document>;
    /// Loads `source` and returns its declarations (macros/filters) without
    /// running them; they remain ready for `run_entry`. Indexing/selecting
    /// the script can be cancelled with `cancel`.
    fn load(&mut self, source: &str, cancel: &Cancellation) -> Result<Vec<AutomationEntry>>;
    /// Loads a **MoonScript** script (`.moon`): it is compiled to Lua with the
    /// embedded compiler and runs the same as `load`.
    fn load_moonscript(&mut self, source: &str, cancel: &Cancellation) -> Result<Vec<AutomationEntry>>;
    /// Runs entry `name` from the last `load`. `selected` are
    /// 0-based indices into `document.lines` (the script receives them 1-based). The
    /// returned `Document` keeps the rest; `revision` is bumped if there were changes;
    /// new lines get unique `id`s.
    fn run_entry(&mut self, name: &str, document: &Document, selected: &[usize], cancel: &Cancellation) -> Result<Document>;
    /// Installs the form provider (`aegisub.dialog.display`/`input`).
    /// Without a provider, scripts that open a form fail with a
    /// clear error (they do not block).
    fn set_dialog_provider(&mut self, provider: Box<dyn AutomationDialogProvider>);
}

/// A control of an Automation 4 form (`aegisub.dialog`).
///
/// `class` is one of the documented classes: `label`, `edit`, `intedit`,
/// `floatedit`, `textbox`, `dropdown`, `checkbox`, `color`, `coloralpha` or
/// `alpha`. Values are carried as text and the host converts them to
/// the Lua type for each class.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationControl {
    pub class: String,
    /// Control name (result key); empty for `label`.
    pub name: String,
    /// Visible text (`label` and `checkbox` classes).
    pub label: String,
    /// Tooltip.
    pub hint: String,
    /// Initial content of `edit`/`textbox`.
    pub text: String,
    /// Initial value of the other classes (text: number, boolean, color).
    pub value: String,
    /// Dropdown options.
    pub items: Vec<String>,
    /// Limits of numeric fields (`min` and `max` go together or neither).
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Arrow step of numeric fields.
    pub step: Option<f64>,
    /// Position in the form grid.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Form requested by a script (`aegisub.dialog.display`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationDialog {
    /// Controls in tab order.
    pub controls: Vec<AutomationControl>,
    /// Buttons; empty = standard OK/Cancel.
    pub buttons: Vec<String>,
    /// Visible button names (parallel to `buttons`).
    pub button_names: Vec<String>,
}

/// User response to a form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationDialogResult {
    /// Pressed button: standard `OK`/`Cancel`, a custom button, or `None` if it
    /// was closed without pressing any.
    pub button: Option<String>,
    /// Values by control name (text; the host types them by class).
    pub values: Vec<(String, String)>,
}

/// Automation 4 form provider (implemented by the UI).
pub trait AutomationDialogProvider: Send {
    /// Shows the form and **blocks** until the user responds; the
    /// script runs on a separate thread.
    fn display(&mut self, dialog: AutomationDialog) -> Result<AutomationDialogResult>;
}


/// Entry type declared by an automation script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationKind { Macro, Filter }
/// Entry (macro or filter) declared by an Automation 4 script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationEntry { pub name: String, pub description: String, pub kind: AutomationKind }

/// Waveform peaks per bucket for drawing (mono mix).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformPeaks {
    /// Frames (samples per channel) covered by each bucket.
    pub samples_per_bucket: usize,
    pub min: Vec<f32>,
    pub max: Vec<f32>,
    pub rms: Vec<f32>,
}
impl WaveformPeaks {
    pub fn buckets(&self) -> usize { self.min.len() }
}

/// Audio analysis of the opened media for the UI (waves and spectrum).
///
/// Peaks are requested in buckets (drawing resolution) and the spectrum is the
/// positive half of the FFT (`fft_size/2 + 1` magnitudes) centered on the
/// indicated frame. The scale (dB, zoom) is the UI's decision.
pub trait AudioService: Send {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformPeaks>;
    fn spectrum(&mut self, center_frame: usize, fft_size: usize) -> Result<Vec<f32>>;
}

pub struct MockMedia { info: Option<MediaInfo>, preview_max_width: u32 }
impl Default for MockMedia { fn default() -> Self { Self { info: None, preview_max_width: 0 } } }
impl MediaService for MockMedia {
    fn open(&mut self, path: &Path, _: &Path, cancel: &Cancellation) -> Result<MediaInfo> { cancel.check()?; let info = MediaInfo { path: path.into(), width: 640, height: 360, frames: 240, timecodes: (0..240).map(|n| Time(n * 1_000_000 / 24)).collect(), keyframes: vec![0, 120], audio_tracks: vec![], duration: Time(10_000_000), color: ColorInfo::default() }; self.info = Some(info.clone()); Ok(info) }
    fn frame(&mut self, number: usize) -> Result<VideoFrame> { let info = self.info.as_ref().ok_or_else(|| error(crate::t!("No hay vídeo abierto")))?; if number >= info.frames { return Err(error(crate::t!("Fotograma fuera de rango"))); } let (width, height) = preview_size(info.width, info.height, self.preview_max_width); Ok(VideoFrame { number, pts: info.timecodes[number], width, height, stride: width as usize * 4, rgba: vec![32; width as usize * height as usize * 4].into() }) }
    fn audio(&mut self, _: i32, _: u32, _: &Cancellation) -> Result<AudioBuffer> { Err(error(crate::t!("El medio simulado no tiene audio"))) }
    fn set_preview_max_width(&mut self, max_width: u32) { self.preview_max_width = max_width; }
}

#[cfg(test)] mod tests { use super::*;
    #[test] fn timestamp_roundtrip() { for value in ["0:00:00.00", "1:23:45.67", "12:59:59.99"] { assert_eq!(Time::parse(value).unwrap().ass(), value); } assert!(Time::parse("0:00:NaN").is_err()); assert!(Time::parse("-1:00:00").is_err()); }
    #[test] fn preview_size_keeps_ratio_and_even_sides() { assert_eq!(preview_size(3840, 2160, 1920), (1920, 1080)); assert_eq!(preview_size(1920, 1080, 1001), (1000, 562)); assert_eq!(preview_size(1920, 1080, 961), (960, 540)); assert_eq!(preview_size(1080, 1921, 540), (540, 960)); assert_eq!(preview_size(9, 5, 4), (4, 2)); assert_eq!(preview_size(640, 360, 1), (2, 2)); assert_eq!(preview_size(1920, 1080, 0), (1920, 1080)); assert_eq!(preview_size(1920, 1080, 1920), (1920, 1080)); assert_eq!(preview_size(1920, 1080, 4000), (1920, 1080)); }
    #[test] fn mock_preview_changes_frame_size_only() { let cancel = Cancellation::default(); let mut service = MockMedia::default(); service.open(Path::new("sample"), Path::new("cache"), &cancel).unwrap(); service.set_preview_max_width(160); let frame = service.frame(3).unwrap(); assert_eq!((frame.width, frame.height, frame.stride), (160, 90, 640)); assert_eq!(frame.rgba.len(), 160 * 90 * 4); service.set_preview_max_width(0); assert_eq!(service.frame(3).unwrap().width, 640); }
    #[test] fn cancellation_and_frame_contract() { let cancel = Cancellation::default(); let mut service = MockMedia::default(); service.open(Path::new("sample"), Path::new("cache"), &cancel).unwrap(); let frame = service.frame(17).unwrap(); assert_eq!(frame.rgba.len(), frame.stride * frame.height as usize); assert_eq!(frame.pts, Time(17_000_000 / 24)); cancel.cancel(); assert!(service.open(Path::new("sample"), Path::new("cache"), &cancel).is_err()); }
}
