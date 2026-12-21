//! Application core without egui: opening video (FFMS2/libass), playback
//! clock with audio, transactional editing and saving subtitles.
//!
//! The window (`crate::gui`) is a thin layer over these operations; there are no
//! GUI types here, so the full path can be
//! tested with real media and real documents (`tests/walkthrough.rs`).

use crate::{t, tf};
use snapcue_app::{
    slice_audio, AppAudioAnalysis, AutoSavePolicy, AutoSaver, FileProjectStore, PlaybackEngine,
    ProjectFile, VideoWorker, ANALYSIS_SAMPLE_RATE,
};
pub use snapcue_app::FontProvider;
use snapcue_contracts::{
    error, AudioBuffer, AudioService, Cancellation, Document, Error, MediaInfo, MediaService,
    ProjectStore, Result, SubtitleLine, Time, VideoFrame, WaveformPeaks,
};
use snapcue_editor::{
    apply_project_metadata, fit_plain_script, import_styles, parse_ass, parse_srt, play_res, read_project_meta,
    relative_path, resample_document, styles_of, write_ass, write_sbv, write_srt, write_txt, write_vtt, parse_sbv,
    parse_vtt, ColorMatrix,
    ConflictPolicy, EditorSession, GridSelection, ProjectMeta, ResampleOptions, StyleDef,
};
use snapcue_platform::AudioPlayer;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

mod output;
pub mod temporal;
pub mod review;
pub mod memory;

/// Minimum separation between the cut and each edge of the line (20 ms).
const SPLIT_EDGE_GAP_US: i64 = 20_000;

/// Project identity, unique within the process. Each creation (new, open,
/// extract embedded, recover autosave) takes the next value.
fn next_project_uid() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Timecode summary of the opened video («Timecodes» panel).
#[derive(Debug, Clone, PartialEq)]
pub struct TimecodesSummary {
    /// Frames with a timestamp.
    pub frames: usize,
    /// The intervals between frames are not constant (VFR).
    pub vfr: bool,
    /// PTS of the first frame.
    pub first: Option<Time>,
    /// PTS of the last frame.
    pub last: Option<Time>,
    /// Average rate (frames per second) of the PTS.
    pub fps: Option<f64>,
    /// A timecode override is active.
    pub override_active: bool,
}

/// Playback clock state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    Playing,
    Paused,
}

/// Format of the opened project (decides how «Save» writes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubFormat {
    Ass,
    Srt,
    /// WebVTT.
    Vtt,
    /// YouTube SubViewer.
    Sbv,
    /// Plain text: written only (no times), never the project's own file.
    Txt,
}

impl SubFormat {
    /// Format based on the file extension (ASS by default).
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("srt") => SubFormat::Srt,
            Some("vtt") => SubFormat::Vtt,
            Some("sbv") => SubFormat::Sbv,
            Some("txt") => SubFormat::Txt,
            _ => SubFormat::Ass,
        }
    }

    /// Formats that only carry times and text (no resolution or styles of their own).
    pub fn is_plain(self) -> bool {
        !matches!(self, SubFormat::Ass)
    }
}

/// Autosave settings: on/off, minimum time between drafts and the folder for them.
#[derive(Debug, Clone, PartialEq)]
pub struct AutosaveConfig {
    pub enabled: bool,
    pub interval: std::time::Duration,
    /// Folder for every draft, also for documents that have no file yet. `None` writes `<file>.autosave` next to each
    /// file (and documents without a file get no draft).
    pub folder: Option<PathBuf>,
}

impl Default for AutosaveConfig {
    fn default() -> Self {
        Self { enabled: true, interval: std::time::Duration::from_secs(30), folder: None }
    }
}

/// An open tab as it is remembered to reopen the session: its file and its newest unsaved draft.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionTab {
    pub path: Option<PathBuf>,
    /// Autosave draft with changes that were not saved to `path` (or the whole document, without `path`).
    pub draft: Option<PathBuf>,
    pub active: bool,
}

/// Draft of a document without a file: `untitled-<process start>-<uid>.ass` inside the drafts folder, so documents of
/// different sessions never share a name.
fn untitled_draft_base(folder: &Path, uid: u64) -> PathBuf {
    static STAMP: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let stamp = STAMP.get_or_init(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
    });
    folder.join(format!("untitled-{stamp}-{uid}.ass"))
}

/// Removes every draft of `project` once it is saved: in the drafts folder, next to its file, and the draft it had
/// while it had no file.
fn discard_drafts(project: &ProjectState, config: &AutosaveConfig) {
    if let Some(path) = &project.path {
        let file = ProjectFile::with_autosave_dir(path, config.folder.clone());
        let _ = file.discard_autosave();
        let _ = std::fs::remove_file(file.legacy_autosave_path());
    }
    if let Some(folder) = &config.folder {
        let _ = ProjectFile::new(untitled_draft_base(folder, project.uid)).discard_autosave();
    }
}

/// Newest draft of `project` that is newer than its file (or any draft if it has no file): in the configured folder
/// or next to the file, where earlier versions wrote it.
fn newest_draft(project: &ProjectState, config: &AutosaveConfig) -> Option<PathBuf> {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let mut candidates = Vec::new();
    if let Some(path) = &project.path {
        let file = ProjectFile::with_autosave_dir(path, config.folder.clone());
        candidates.push(file.autosave_path());
        candidates.push(file.legacy_autosave_path());
    } else if let Some(folder) = &config.folder {
        candidates.push(ProjectFile::new(untitled_draft_base(folder, project.uid)).autosave_path());
    }
    let saved = project.path.as_deref().and_then(modified);
    candidates
        .into_iter()
        .filter_map(|draft| modified(&draft).map(|time| (time, draft)))
        .filter(|(time, _)| saved.is_none_or(|saved| *time > saved))
        .max_by_key(|(time, _)| *time)
        .map(|(_, draft)| draft)
}

/// Where the drafts of `project` go with `config` (`None`: it has no file and there is no drafts folder).
fn draft_file(project: &ProjectState, config: &AutosaveConfig) -> Option<ProjectFile> {
    match (&project.path, &config.folder) {
        (Some(path), folder) => Some(ProjectFile::with_autosave_dir(path, folder.clone())),
        (None, Some(folder)) => Some(ProjectFile::new(untitled_draft_base(folder, project.uid))),
        (None, None) => None,
    }
}

/// Audit entry for a font declared in `[V4+ Styles]`.
#[derive(Debug, Clone, PartialEq)]
pub struct FontAuditEntry {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    /// File resolved on Windows (`None` if the family is not installed).
    pub installed_file: Option<PathBuf>,
    pub variant_substituted: bool,
}

/// Result of auditing the fonts used by the document against Windows.
#[derive(Debug, Clone, PartialEq)]
pub struct FontAuditReport {
    pub entries: Vec<FontAuditEntry>,
    pub missing_count: usize,
    pub installed_total: usize,
}

/// Opened video + playback with an audio clock (or monotonic without audio).
///
/// Result of the heavy opening work (background thread): everything that can
/// move between threads. The `AudioPlayer` (cpal stream, not `Send`) is created
/// later on the UI thread.
struct PreparedVideo {
    engine: PlaybackEngine,
    active_audio_track: Option<i32>,
    playback_audio: Option<AudioBuffer>,
    analysis: Option<AppAudioAnalysis>,
}

/// Indexes the video and decodes the audio (at the device rate for
/// playback and at 48 kHz for analysis) without touching types that must live on
/// the UI thread. `progress` receives the current stage.
fn prepare_video(
    path: &Path,
    cache_dir: &Path,
    cancel: &Cancellation,
    progress: &dyn Fn(&str),
    with_audio: bool,
) -> Result<PreparedVideo> {
    let clock = Instant::now();
    let trace = |stage: &str| {
        if std::env::var_os("SNAPCUE_TRACE").is_some() {
            eprintln!("[open video] {:>7.0} ms  {stage}", clock.elapsed().as_secs_f64() * 1000.0);
        }
    };
    progress(t!("Indexando vídeo (FFMS2)…"));
    let mut engine = PlaybackEngine::open_default(path, cache_dir, cancel)?;
    trace("index ready");
    let track = engine.info().audio_tracks.first().map(|t| t.index);
    if !with_audio {
        // The video is already shown; audio and waveforms arrive later (`begin_audio_load`).
        return Ok(PreparedVideo {
            engine,
            active_audio_track: None,
            playback_audio: None,
            analysis: None,
        });
    }
    let mut playback_audio = None;
    let mut analysis = None;
    if let Some(index) = track {
        progress(t!("Decodificando audio…"));
        if let Some(rate) = snapcue_platform::audio::default_output_sample_rate() {
            match engine.audio(index, rate, cancel) {
                Ok(buffer) => {
                    // Same rate as the analysis: the one decode serves both.
                    if rate == ANALYSIS_SAMPLE_RATE {
                        analysis = Some(AppAudioAnalysis::new(buffer.clone()));
                    }
                    playback_audio = Some(buffer);
                }
                Err(e) if matches!(e, Error::Cancelled) => return Err(e),
                Err(e) => eprintln!("snapcue: audio cannot be played ({e})"),
            }
        } else {
            eprintln!("snapcue: no audio output; playing without sound");
        }
        trace("playback audio decoded");
        progress(t!("Analizando ondas…"));
        if analysis.is_none() {
            analysis = AppAudioAnalysis::from_engine(&mut engine, index, cancel).ok();
        }
    }
    trace("waveform analysis ready");
    Ok(PreparedVideo {
        engine,
        active_audio_track: track,
        playback_audio,
        analysis,
    })
}

/// How many videos of other tabs stay open besides the one on screen. Each one keeps its index, its audio (mapped to a
/// file when long) and its subtitle renderer, but not the decoder or the audio device.
const MAX_PARKED_VIDEOS: usize = 2;

/// A video that belongs to a tab that is not on screen.
struct ParkedVideo {
    video: VideoState,
    embedded: Vec<crate::mkv::SubTrack>,
}

/// Audio of a track decoded in the background.
struct AudioLoading {
    track: i32,
    cancel: Cancellation,
    rx: mpsc::Receiver<std::result::Result<LoadedAudio, String>>,
}

struct LoadedAudio {
    track: i32,
    playback: Option<AudioBuffer>,
    analysis: AudioBuffer,
    output: Option<snapcue_platform::audio::PreparedOutput>,
}

/// Decodes track `track` twice in parallel (at the device rate for
/// playback and at 48 kHz for the waveforms). Each decode opens its own service over
/// the already cached FFMS2 index, so they do not compete for the same state.
fn load_audio_buffers(
    path: &Path,
    cache_dir: &Path,
    track: i32,
    cancel: &Cancellation,
) -> Result<LoadedAudio> {
    let decode = |rate: u32| -> Result<AudioBuffer> {
        let mut media = snapcue_media::FfmsMediaService::new()?;
        media.open_audio_index(path, cache_dir, cancel)?;
        media.audio(track, rate, cancel)
    };
    let out_rate = snapcue_platform::audio::default_output_sample_rate();
    // Most devices run at the analysis rate: one decode serves both uses (the samples are shared, not copied).
    if out_rate == Some(ANALYSIS_SAMPLE_RATE) {
        let analysis = decode(ANALYSIS_SAMPLE_RATE)?;
        return Ok(LoadedAudio {
            track,
            playback: Some(analysis.clone()),
            analysis,
            output: None,
        });
    }
    let (playback, analysis) = std::thread::scope(|scope| {
        let playback = out_rate.map(|rate| scope.spawn(move || decode(rate)));
        let analysis = scope.spawn(|| decode(ANALYSIS_SAMPLE_RATE));
        let analysis = analysis
            .join()
            .unwrap_or_else(|_| Err(error(t!("audio: el hilo de análisis terminó de forma inesperada"))));
        let playback = playback.map(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err(error(t!("audio: el hilo de reproducción terminó de forma inesperada"))))
        });
        (playback, analysis)
    });
    let playback = match playback {
        Some(Ok(buffer)) => Some(buffer),
        Some(Err(e)) if matches!(e, Error::Cancelled) => return Err(e),
        Some(Err(e)) => {
            eprintln!("snapcue: audio cannot be played ({e})");
            None
        }
        None => {
            eprintln!("snapcue: no audio output; playing without sound");
            None
        }
    };
    Ok(LoadedAudio {
        track,
        playback,
        analysis: analysis?,
        output: None,
    })
}

/// The engine lives in a [`VideoWorker`] (its own thread): decoding and painting
/// subtitles never blocks the UI thread. Audio is decoded
/// once on open: at the device rate for playback and at
/// 48 kHz for waveform/spectrum analysis.
pub struct VideoState {
    info: MediaInfo,
    worker: VideoWorker,
    player: Option<AudioPlayer>,
    output_change: Option<output::Reconnect>,
    output_probe: Option<(Instant, Time)>,
    active_audio_track: Option<i32>,
    playback_audio: Option<AudioBuffer>,
    analysis: Option<AppAudioAnalysis>,
    state: PlayState,
    /// Position at which the current span started (audio clock base).
    base: Time,
    /// Monotonic clock when there is no audio output.
    started: Option<Instant>,
    /// Frozen position when not `Playing`.
    paused_at: Time,
    /// Last requested frame (coalescing by frame number).
    last_requested: Option<usize>,
    /// Paused without jumps since the pause: resuming continues the audio where it was.
    resume_in_place: bool,
    subtitle_renderer: bool,
    /// Original PTS from the file (to restore them after an override).
    original_timecodes: Option<Vec<Time>>,
    /// Direct player (libavcodec, with GPU when possible): video arrives as YUV and is converted on the GPU.
    hw: Option<crate::hwplay::HwPlayer>,
    /// The direct decoder is opening on another thread (`Ok(None)`: the video does not suit it).
    hw_opening: Option<mpsc::Receiver<std::result::Result<Option<crate::hwplay::HwPlayer>, String>>>,
    /// Size of the subtitle layer (that of the preview) while `hw` is active.
    overlay_size: (u32, u32),
    /// Frames of a large step: paused, the direct player prepares the frames one and two large steps away.
    large_step: usize,
    /// Last explicit editing move. A timeline seek has no fixed stride.
    step_delta: i64,
}

/// Preview size of a `width × height` video with a maximum width (0 = full): pairs and with the
/// original aspect ratio, as FFMS2 delivers it.
pub fn preview_dims(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    let w = if max_width == 0 || max_width >= width { width } else { max_width } & !1;
    let h = ((w as u64 * height as u64 + width as u64 / 2) / width.max(1) as u64) as u32 & !1;
    (w.max(2), h.max(2))
}

/// Index of the frame a subtitle layer rendered at `time` is drawn on: the last frame that starts no later than `time`
/// (with the player's slack). `None` without timecodes.
pub fn layer_frame(timecodes: &[Time], time: Time) -> Option<usize> {
    if timecodes.is_empty() {
        return None;
    }
    let after = timecodes.partition_point(|pts| pts.0 <= time.0 + crate::hwplay::TOLERANCE_US);
    Some(after.saturating_sub(1))
}

/// Index of the frame the picture with PTS `pts` (as the direct player reports it) is: the frame whose own timecode is
/// the nearest. The timecodes of the index (FFMS2) and the PTS of the decoder (libavcodec) can differ by a few
/// milliseconds for the same frame (Matroska rounding), so a picture is identified by its nearest frame, never by an
/// exact match. `None` without timecodes.
pub fn picture_frame(timecodes: &[Time], pts: Time) -> Option<usize> {
    if timecodes.is_empty() {
        return None;
    }
    let after = timecodes.partition_point(|time| time.0 < pts.0);
    let before = after.checked_sub(1);
    Some(match (before, timecodes.get(after)) {
        (Some(b), Some(a)) if (pts.0 - timecodes[b].0) <= (a.0 - pts.0) => b,
        (Some(b), None) => b,
        (_, Some(_)) => after,
        (None, None) => return None,
    })
}

impl VideoState {
    /// Opens the media synchronously (tests and command-line
    /// runs). The window uses [`AppCore::begin_open_video`], which does this
    /// work on a separate thread.
    pub fn open(path: &Path, cache_dir: &Path, cancel: &Cancellation) -> Result<Self> {
        let prepared = prepare_video(path, cache_dir, cancel, &|_| {}, true)?;
        let player = if prepared.playback_audio.is_some() {
            AudioPlayer::open_default().ok()
        } else {
            None
        };
        Self::from_prepared(prepared, player)
    }

    /// Assembles the final state. A local cpal stream stays on its creating thread.
    fn from_prepared(prepared: PreparedVideo, player: Option<AudioPlayer>) -> Result<Self> {
        let info = prepared.engine.info().clone();
        let subtitle_renderer = prepared.engine.has_subtitle_renderer();
        let worker = VideoWorker::spawn(prepared.engine)?;
        Ok(Self {
            info,
            worker,
            player,
            output_change: None,
            output_probe: None,
            active_audio_track: prepared.active_audio_track,
            playback_audio: prepared.playback_audio,
            analysis: prepared.analysis,
            state: PlayState::Stopped,
            base: Time(0),
            started: None,
            paused_at: Time(0),
            last_requested: None,
            large_step: 10,
            step_delta: 0,
            resume_in_place: false,
            subtitle_renderer,
            original_timecodes: None,
            hw: None,
            hw_opening: None,
            overlay_size: (0, 0),
        })
    }

    pub fn info(&self) -> &MediaInfo {
        &self.info
    }

    /// Incorporates the audio decoded in the background (or that of another track) without losing the
    /// position: if it was playing, it continues from the same point with sound.
    fn attach_audio(&mut self, loaded: LoadedAudio, volume: f32) {
        let was_playing = self.is_playing();
        let position = self.position();
        if was_playing {
            self.pause();
        }
        self.invalidate_audio_resume();
        self.playback_audio = loaded.playback;
        self.analysis = Some(AppAudioAnalysis::new(loaded.analysis));
        self.active_audio_track = Some(loaded.track);
        if self.player.is_none() && self.playback_audio.is_some() {
            self.player = loaded.output.map(AudioPlayer::from_worker)
                .or_else(|| AudioPlayer::open_default().ok());
        }
        self.set_volume(volume);
        if was_playing {
            let _ = self.play_from(position);
        }
    }

    pub fn active_audio_track(&self) -> Option<i32> {
        self.active_audio_track
    }

    /// The decoded audio is loaded (even if the output device is closed, as in a parked video).
    fn has_audio_buffer(&self) -> bool {
        self.playback_audio.is_some()
    }

    /// Keep the position, index and audio samples. Release both decoders, their queues and the audio stream.
    fn park(&mut self) {
        if self.is_playing() {
            self.pause();
        }
        self.invalidate_audio_resume();
        self.player = None;
        self.hw_opening = None;
        if let Some(hw) = self.hw.take() {
            // Closing the decoder waits for its thread: not on the interface's time.
            let _ = std::thread::Builder::new().name("snapcue-hw-close".to_owned()).spawn(move || drop(hw));
        }
        self.worker.park();
        if let Some(analysis) = self.analysis.as_mut() { analysis.clear_waveforms(); }
        self.overlay_size = (0, 0);
        self.resume_in_place = false;
        self.last_requested = None;
    }

    /// Gets a parked video ready again (playback restarts from the paused position, with the current volume).
    fn wake(&mut self, volume: f32) {
        if self.player.is_none() && self.playback_audio.is_some() {
            self.player = AudioPlayer::open_default().ok();
        }
        self.set_volume(volume);
        self.resume_in_place = false;
    }

    pub fn duration(&self) -> Time {
        self.info.duration
    }

    pub fn has_audio(&self) -> bool {
        self.player.is_some()
    }

    /// `true` if libass is loaded and frames come out with subtitles.
    pub fn has_subtitle_renderer(&self) -> bool {
        self.subtitle_renderer
    }

    pub fn audio_device(&self) -> Option<&str> {
        self.player.as_ref().map(|p| p.device_name())
    }

    pub fn is_playing(&self) -> bool {
        self.state == PlayState::Playing
    }

    /// `true` when the clock reached the end of the media.
    pub fn is_finished(&self) -> bool {
        self.state == PlayState::Playing && self.position().0 >= self.duration().0
    }

    /// Current position: audio clock if there is output, monotonic if not.
    pub fn position(&self) -> Time {
        let raw = match self.state {
            PlayState::Playing => {
                if let (Some(player), Some(_)) = (&self.player, &self.playback_audio) {
                    Time(self.base.0 + player.position().0)
                } else if let Some(started) = self.started {
                    Time(self.base.0 + started.elapsed().as_micros() as i64)
                } else {
                    self.base
                }
            }
            PlayState::Stopped | PlayState::Paused => self.paused_at,
        };
        Time(raw.0.clamp(0, self.duration().0))
    }

    /// Starts playback from `time` (clamped to the media).
    pub fn play_from(&mut self, time: Time) -> Result<()> {
        let time = Time(time.0.clamp(0, self.duration().0));
        self.check_output(!self.is_playing());
        self.start_at(time)
    }

    fn start_at(&mut self, time: Time) -> Result<()> {
        if let (Some(player), Some(buffer)) = (self.player.as_mut(), self.playback_audio.as_ref()) {
            player.play(&slice_audio(buffer, time)?)?;
        }
        self.base = time;
        // A pending device change must not consume the beginning of the line.
        self.started = self.output_change.is_none().then(Instant::now);
        self.resume_in_place = false;
        self.paused_at = time;
        self.state = PlayState::Playing;
        self.force_frame();
        Ok(())
    }

    /// Resumes from the current position (or starts if it was stopped).
    pub fn resume(&mut self) -> Result<()> {
        match self.state {
            PlayState::Playing => Ok(()),
            PlayState::Paused => {
                self.check_output(true);
                if self.resume_in_place && let Some(player) = self.player.as_mut() {
                    player.resume();
                    if player.is_playing() && !player.is_finished() {
                        self.state = PlayState::Playing;
                        return Ok(());
                    }
                }
                self.start_at(self.paused_at)
            }
            PlayState::Stopped => self.play_from(Time(0)),
        }
    }

    /// Pause: the clock freezes until `resume`.
    pub fn pause(&mut self) {
        if self.state == PlayState::Playing {
            // The clock stays at the PTS of the frame being shown: label, image and «set start/end» match.
            let now = self.position();
            self.paused_at = self.frame_time(self.frame_number_at(now)).unwrap_or(now);
            if let Some(player) = self.player.as_mut() {
                player.pause();
            }
            self.resume_in_place = self.player.is_some() && self.playback_audio.is_some();
            self.state = PlayState::Paused;
            self.force_frame();
        }
    }

    /// Stops and returns to the start.
    pub fn stop(&mut self) {
        if let Some(player) = self.player.as_mut() {
            player.stop();
        }
        self.state = PlayState::Stopped;
        self.base = Time(0);
        self.paused_at = Time(0);
        self.resume_in_place = false;
        self.started = None;
        self.force_frame();
    }

    /// Moves the position; if it was playing, restarts audio from there.
    pub fn seek(&mut self, time: Time) -> Result<()> {
        if self.state == PlayState::Playing {
            self.play_from(time)
        } else {
            self.paused_at = Time(time.0.clamp(0, self.duration().0));
            self.resume_in_place = false;
            self.state = PlayState::Paused;
            self.force_frame();
            Ok(())
        }
    }

    /// Steps frames forward/back by real timecodes and leaves it paused.
    pub fn step(&mut self, delta: i64) {
        if self.state == PlayState::Playing {
            self.pause();
        }
        let current = self.frame_number_at(self.position()) as i64;
        let target = current.saturating_add(delta).clamp(0, self.info.frames.saturating_sub(1) as i64) as usize;
        if let Some(time) = self.frame_time(target) {
            self.paused_at = time;
            self.resume_in_place = false;
            self.state = PlayState::Paused;
            self.force_frame();
            self.step_delta = delta;
        }
    }

    /// Number of the last frame with PTS ≤ `time` (0 if it precedes the start).
    pub fn frame_number_at(&self, time: Time) -> usize {
        match self.info.timecodes.binary_search(&time) {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) => index - 1,
        }
    }

    /// Time (real PTS) of frame `number`, if it exists.
    pub fn frame_time(&self, number: usize) -> Option<Time> {
        self.info.timecodes.get(number).copied()
    }

    /// Decoder PTS live on the source timeline even when editing at a different frame rate.
    fn source_time(&self, number: usize) -> Option<Time> {
        self.original_timecodes.as_deref().unwrap_or(&self.info.timecodes).get(number).copied()
    }

    /// Subtitle layers follow the editor's timeline.
    pub fn layer_frame_at(&self, time: Time) -> Option<usize> {
        layer_frame(&self.info.timecodes, time)
    }

    /// Frame of a picture the direct player delivered with PTS `pts`. `None` without timecodes.
    pub fn picture_frame_at(&self, pts: Time) -> Option<usize> {
        picture_frame(self.original_timecodes.as_deref().unwrap_or(&self.info.timecodes), pts)
    }

    /// Line start that makes it appear exactly on frame `number`: the largest centisecond that does not pass
    /// its PTS (files store centiseconds and the renderer receives the PTS in truncated milliseconds).
    pub fn start_time_for_frame(&self, number: usize) -> Time {
        let pts = self.frame_time(number).unwrap_or_default();
        let candidate = floor_centiseconds(pts);
        match number.checked_sub(1).and_then(|previous| self.frame_time(previous)) {
            // With frames shorter than one centisecond there is no way to avoid falling on the previous one.
            Some(previous) if ms_of(candidate) <= ms_of(previous) => pts,
            _ => candidate,
        }
    }

    /// Line end (exclusive) that leaves it visible on frame `number` and removes it on the next one.
    pub fn end_time_for_frame(&self, number: usize) -> Time {
        let pts = self.frame_time(number).unwrap_or_default();
        let next = match self.frame_time(number + 1) {
            Some(next) => next,
            None => {
                // Last frame: until the end of the video (or a typical frame if there is no longer duration).
                let typical = number.checked_sub(1).and_then(|p| self.frame_time(p)).map_or(33_333, |p| (pts.0 - p.0).max(1_000));
                Time(self.info.duration.0.max(pts.0 + typical))
            }
        };
        let candidate = floor_centiseconds(next);
        if ms_of(candidate) > ms_of(pts) { candidate } else { next }
    }

    /// First frame that shows a line starting at `start`.
    pub fn first_frame_from(&self, start: Time) -> usize {
        let index = self.info.timecodes.partition_point(|pts| ms_of(*pts) < ms_of(start));
        index.min(self.info.frames.saturating_sub(1))
    }

    /// Last frame that shows a line ending at `end` (exclusive end).
    pub fn last_frame_before(&self, end: Time) -> usize {
        let index = self.info.timecodes.partition_point(|pts| ms_of(*pts) < ms_of(end));
        index.saturating_sub(1).min(self.info.frames.saturating_sub(1))
    }

    /// Replaces the current timecodes (user v1/v2 file) with an
    /// «override». It must bring exactly the video frames.
    pub fn apply_timecodes(&mut self, timecodes: Vec<Time>) -> Result<()> {
        if timecodes.len() != self.info.frames {
            return Err(error(tf!(
                "timecodes: el archivo trae {count} fotogramas y el vídeo tiene {frames}",
                count = timecodes.len(),
                frames = self.info.frames
            )));
        }
        self.worker.set_timecodes(&timecodes)?;
        let previous = std::mem::replace(&mut self.info.timecodes, timecodes);
        self.original_timecodes.get_or_insert(previous);
        self.last_requested = None;
        Ok(())
    }

    /// Restores the original timecodes from the file.
    pub fn clear_timecodes(&mut self) {
        if let Some(original) = self.original_timecodes.take() {
            let _ = self.worker.set_timecodes(&original);
            self.info.timecodes = original;
        }
        self.last_requested = None;
    }

    /// Is a timecode override active?
    pub fn has_timecodes_override(&self) -> bool {
        self.original_timecodes.is_some()
    }

    /// Timecode summary for the panel (CFR/VFR, range and average fps).
    pub fn timecodes_summary(&self) -> TimecodesSummary {
        let times = &self.info.timecodes;
        let first = times.first().copied();
        let last = times.last().copied();
        let mut vfr = false;
        let mut fps = None;
        if times.len() >= 2 {
            let mut min = i64::MAX;
            let mut max = i64::MIN;
            for pair in times.windows(2) {
                let delta = pair[1].0 - pair[0].0;
                min = min.min(delta);
                max = max.max(delta);
            }
            // Jitter under 1 ms is considered CFR (PTS rounding).
            vfr = max - min > 1_000;
            let span = last.map(|last| last.0 - first.map(|first| first.0).unwrap_or(0));
            if let Some(span) = span.filter(|span| *span > 0) {
                fps = Some((times.len() - 1) as f64 * 1_000_000.0 / span as f64);
            }
        }
        TimecodesSummary {
            frames: times.len(),
            vfr,
            first,
            last,
            fps,
            override_active: self.has_timecodes_override(),
        }
    }

    /// Writes the current timecodes: v2 with the real PTS or v1 CFR with `fps`.
    pub fn write_timecodes(&self, path: &Path, fps: Option<f64>) -> Result<()> {
        match fps {
            Some(fps) => snapcue_media::write_timecodes_v1_cfr(path, fps),
            None => snapcue_media::write_timecodes_v2(path, &self.info.timecodes),
        }
    }

    /// Number of the next keyframe with PTS strictly after `time`.
    pub fn next_keyframe(&self, time: Time) -> Option<usize> {
        self.info
            .keyframes
            .iter()
            .copied()
            .find(|number| self.frame_time(*number).is_some_and(|pts| pts > time))
    }

    /// Number of the keyframe with PTS strictly before `time`.
    pub fn previous_keyframe(&self, time: Time) -> Option<usize> {
        self.info
            .keyframes
            .iter()
            .copied()
            .rev()
            .find(|number| self.frame_time(*number).is_some_and(|pts| pts < time))
    }

    /// Enables the direct player if the video supports it (SDR, no rotation, 4:2:0) and FFmpeg is available.
    /// `prefer_gpu`: decode with the GPU (D3D11VA) and, if it cannot, in software. `true` if it stayed active.
    pub fn enable_direct(&mut self, prefer_gpu: bool, preview_width: u32) -> bool {
        if self.hw.is_some() || self.hw_opening.is_some() {
            return true;
        }
        if self.info.color.hdr != snapcue_contracts::HdrKind::None || self.info.width == 0 {
            return false;
        }
        let Ok(player) = crate::hwplay::HwPlayer::open(&self.info.path, prefer_gpu) else {
            return false;
        };
        if !crate::hwplay::HwPlayer::supports(player.info()) {
            return false;
        }
        self.overlay_size = preview_dims(self.info.width, self.info.height, preview_width);
        if self.worker.set_overlay_mode(Some(self.overlay_size)).is_err() {
            return false;
        }
        self.hw = Some(player);
        self.force_frame();
        true
    }

    /// Like [`Self::enable_direct`], but the decoder opens on another thread so the interface does not wait for it
    /// (opening a GPU decoder takes a few hundred milliseconds). Until it is ready the subtitle layer is served and the
    /// picture stays empty; [`Self::poll_direct`] installs it, or goes back to FFMS2 if it cannot be used.
    pub fn enable_direct_async(&mut self, prefer_gpu: bool, preview_width: u32) {
        if self.hw.is_some() || self.hw_opening.is_some() {
            return;
        }
        if self.info.color.hdr != snapcue_contracts::HdrKind::None || self.info.width == 0 {
            return;
        }
        self.overlay_size = preview_dims(self.info.width, self.info.height, preview_width);
        if self.worker.set_overlay_mode(Some(self.overlay_size)).is_err() {
            return;
        }
        let path = self.info.path.clone();
        // Where the video is: the decoder starts there instead of at frame 0.
        let number = self.frame_number_at(self.position());
        let start_us = self.source_time(number).map_or(self.position().0, |time| time.0);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("snapcue-hw-open".to_owned()).spawn(move || {
            let clock = Instant::now();
            let opened = crate::hwplay::HwPlayer::open_at(&path, prefer_gpu, start_us);
            if std::env::var_os("SNAPCUE_TRACE").is_some() {
                eprintln!("[direct decoder] opened in {:.0} ms", clock.elapsed().as_secs_f64() * 1000.0);
            }
            let result = match opened {
                Ok(player) if crate::hwplay::HwPlayer::supports(player.info()) => Ok(Some(player)),
                Ok(_) => Ok(None),
                Err(e) => Err(e),
            };
            let _ = tx.send(result);
            snapcue_contracts::wake::wake();
        });
        if spawned.is_err() {
            let _ = self.worker.set_overlay_mode(None);
            return;
        }
        self.hw_opening = Some(rx);
        self.force_frame();
    }

    /// Returns to the FFMS2 path (RGBA frames with subtitles blended in).
    pub fn disable_direct(&mut self) {
        let pending = self.hw_opening.take().is_some();
        if let Some(hw) = self.hw.take() {
            // A slow decoder must not block switching to the CPU worker.
            let _ = std::thread::Builder::new().name("snapcue-hw-close".to_owned()).spawn(move || drop(hw));
        } else if !pending {
            return;
        }
        let _ = self.worker.set_overlay_mode(None);
        self.force_frame();
    }

    /// The direct player serves the picture, or is about to (its decoder is opening).
    pub fn direct_active(&self) -> bool {
        self.hw.is_some() || self.hw_opening.is_some()
    }

    /// The direct player's frames stay on the GPU (zero copy, see `gpu_share`).
    pub fn direct_zero_copy(&self) -> bool {
        self.hw.as_ref().is_some_and(|hw| hw.zero_copy())
    }

    /// Name and mode of the direct decoder for the UI («h264 · GPU»).
    pub fn direct_label(&self) -> Option<String> {
        let info = self.hw.as_ref()?.info();
        Some(format!("{} · {}", info.codec, if info.hardware { "GPU" } else { "CPU" }))
    }

    /// Adjusts the subtitle layer size to that of the preview (if the direct player is active).
    pub fn set_overlay_preview_width(&mut self, preview_width: u32) {
        if self.direct_active() {
            self.overlay_size = preview_dims(self.info.width, self.info.height, preview_width);
            let _ = self.worker.set_overlay_mode(Some(self.overlay_size));
            self.force_frame();
        }
    }

    /// Size of the subtitle layer (that of the preview).
    pub fn overlay_size(&self) -> (u32, u32) {
        self.overlay_size
    }

    /// New YUV frame from the direct player (different from the last collected one, `last_pts`).
    pub fn take_yuv(&self, last_pts: Option<i64>) -> Option<(i64, std::sync::Arc<crate::gpu_video::YuvFrame>)> {
        self.hw.as_ref()?.take_frame(last_pts)
    }

    /// Last subtitle layer served by the video thread (layer mode).
    pub fn take_overlay(&self) -> Option<(Time, snapcue_contracts::Overlay)> {
        self.worker.take_overlay()
    }

    /// If the direct decoder failed, turns it off (goes back to FFMS2) and returns the reason.
    pub fn poll_direct(&mut self) -> Option<String> {
        if let Some(opening) = self.hw_opening.as_ref() {
            match opening.try_recv() {
                Ok(Ok(Some(player))) => {
                    self.hw_opening = None;
                    self.hw = Some(player);
                    self.force_frame();
                }
                Ok(Ok(None)) | Err(mpsc::TryRecvError::Disconnected) => {
                    // Not suitable for the direct player (or the thread ended without an answer): FFMS2 serves the picture.
                    self.disable_direct();
                }
                Ok(Err(message)) => {
                    self.disable_direct();
                    return Some(message);
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let player = self.hw.as_mut()?;
        let message = player.take_error().or_else(|| {
            player.falling_behind().then(|| t!("El decodificador se ha quedado atrás. El vídeo continúa por CPU.").to_owned())
        })?;
        self.disable_direct();
        Some(message)
    }

    /// Frames a large step moves (the setting of the same name); the direct player prepares their frames while paused.
    pub fn set_large_step(&mut self, frames: usize) {
        if self.large_step != frames.max(1) {
            self.large_step = frames.max(1);
            if self.hw.is_some() && !self.is_playing() {
                self.force_frame();
            }
        }
    }

    /// Prefer real timecodes even when neighbouring frame durations differ.
    /// A reverse decode pass can serve several future key presses.
    fn step_hints(&self, number: usize) -> crate::hwplay::StepHints {
        crate::hwplay::StepHints::indexed(number, self.step_delta, self.large_step, |n| self.source_time(n).map(|t| t.0))
    }

    /// Requests the frame for `time` if its number changed since the last request.
    pub fn request_frame_at(&mut self, time: Time) -> Result<()> {
        let number = self.frame_number_at(time);
        if let Some(hw) = self.hw.as_ref() {
            // The video is served by the direct player; the video thread only computes the subtitles for that frame.
            let pts = self.source_time(number).unwrap_or(time);
            if self.state == PlayState::Playing {
                hw.set_playing(true);
                hw.set_target(pts.0);
            } else if self.last_requested != Some(number) {
                let keyframe = if self.step_delta < 0 {
                    let count = self.info.keyframes.partition_point(|&key| key <= number);
                    count.checked_sub(1).and_then(|i| self.source_time(self.info.keyframes[i])).map(|pts| pts.0)
                } else {
                    None
                };
                hw.set_paused(pts.0, self.step_delta, keyframe, self.step_hints(number));
            }
            if self.last_requested != Some(number) {
                self.worker.request_frame(self.frame_time(number).unwrap_or(time))?;
                self.last_requested = Some(number);
            }
            return Ok(());
        }
        if self.last_requested != Some(number) {
            if self.state == PlayState::Playing {
                self.worker.request_playback(time)?;
            } else {
                self.worker.request_frame(time)?;
            }
            self.last_requested = Some(number);
        }
        Ok(())
    }

    /// Requests the frame at the current position.
    pub fn request_current_frame(&mut self) -> Result<()> {
        self.request_frame_at(self.position())
    }

    /// Paused, the frame at the current position. Playing, the next one: the window shows each picture when the clock
    /// reaches it and, in the same redraw, asks for the following one, so the decoder and the subtitle renderer have a
    /// whole frame to deliver it. (Asking for the current frame took a second redraw per frame to show it.)
    pub fn request_playback_frame(&mut self) -> Result<()> {
        if self.state != PlayState::Playing || self.info.timecodes.is_empty() {
            return self.request_current_frame();
        }
        let number = self.frame_number_at(self.position());
        let ahead = (number + 1).min(self.info.timecodes.len() - 1);
        match self.frame_time(ahead) {
            Some(time) => self.request_frame_at(time),
            None => self.request_current_frame(),
        }
    }

    /// While playing, how long until the clock reaches the next frame (`None` paused or without timecodes).
    pub fn until_next_frame(&self) -> Option<std::time::Duration> {
        if self.state != PlayState::Playing {
            return None;
        }
        let position = self.position();
        let next = self.frame_time(self.frame_number_at(position) + 1)?;
        Some(std::time::Duration::from_micros((next.0 - position.0).max(0) as u64))
    }

    /// Forces the next request to be sent even if the number does not change.
    pub fn force_frame(&mut self) {
        self.last_requested = None;
        self.step_delta = 0;
    }

    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.worker.take_frame()
    }

    pub fn take_error(&self) -> Option<String> {
        self.worker.take_error()
    }

    /// Replaces the current ASS text on the decoding thread.
    pub fn set_subtitles(&self, ass: impl Into<String>) -> Result<()> {
        let ass = ass.into();
        if std::env::var_os("SNAPCUE_TRACE_ASS").is_some() {
            let dialogues: Vec<&str> = ass.lines().filter(|l| l.starts_with("Dialogue:")).collect();
            eprintln!("[ass] sending {} dialogue lines to the video", dialogues.len());
        }
        self.worker.set_subtitles(ass)
    }

    /// Changes the libass font provider on the render thread and forces
    /// repainting of the current frame.
    pub fn set_font_provider(
        &mut self,
        provider: FontProvider,
        fonts_dir: Option<PathBuf>,
    ) -> Result<()> {
        self.worker.set_font_provider(provider, fonts_dir)?;
        self.subtitle_renderer = true;
        self.force_frame();
        Ok(())
    }

    /// Maximum preview width of the video (0 = full size) and repaint of the current frame.
    pub fn set_preview_width(&mut self, max_width: u32) -> Result<()> {
        self.worker.set_preview_max_width(max_width)?;
        self.force_frame();
        Ok(())
    }

    /// Enables or disables HDR → SDR tone mapping and repaints the current frame.
    pub fn set_tone_mapping(&mut self, enabled: bool, peak_nits: f32) -> Result<()> {
        self.worker.set_tone_mapping(enabled, peak_nits)?;
        self.force_frame();
        Ok(())
    }

    /// Changes the active audio track reusing the cached FFMS2 index.
    pub fn switch_audio_track(
        &mut self,
        track_index: i32,
        cache_dir: &Path,
        cancel: &Cancellation,
    ) -> Result<()> {
        if !self.info.audio_tracks.iter().any(|t| t.index == track_index) {
            return Err(error(tf!(
                "audio: la pista {track_index} no existe en el archivo",
                track_index = track_index
            )));
        }
        let was_playing = self.is_playing();
        let current_pos = self.position();
        if was_playing {
            self.pause();
        }
        let mut media = snapcue_media::FfmsMediaService::new()?;
        media.open_audio_index(&self.info.path, cache_dir, cancel)?;
        let out_rate = self
            .player
            .as_ref()
            .map(|p| p.sample_rate())
            .or_else(snapcue_platform::audio::default_output_sample_rate);
        let analysis_buf = media.audio(track_index, ANALYSIS_SAMPLE_RATE, cancel)?;
        let playback = match out_rate {
            Some(ANALYSIS_SAMPLE_RATE) => Some(analysis_buf.clone()),
            Some(rate) => Some(media.audio(track_index, rate, cancel)?),
            None => None,
        };
        self.invalidate_audio_resume();
        self.playback_audio = playback;
        self.analysis = Some(AppAudioAnalysis::new(analysis_buf));
        self.active_audio_track = Some(track_index);
        if self.player.is_none() && self.playback_audio.is_some() {
            self.player = AudioPlayer::open_default().ok();
        }
        if was_playing {
            self.play_from(current_pos)?;
        }
        Ok(())
    }

    /// Reopens the default output device preserving the playback
    /// position (recovery after a change or headphones disconnection).
    pub fn reopen_audio_device(
        &mut self,
        volume: f32,
        cache_dir: &Path,
        cancel: &Cancellation,
    ) -> Result<String> {
        let mut player = AudioPlayer::open_default()?;
        player.set_volume(volume);
        let device_name = player.device_name().to_owned();
        let buffer = self.output_source().map(|source| source.at_rate(player.sample_rate(), cache_dir, cancel)).transpose()?;
        self.install_output(player, buffer)?;
        Ok(device_name)
    }

    pub fn set_volume(&mut self, volume: f32) {
        if let Some(player) = self.player.as_mut() {
            player.set_volume(volume);
        }
    }

    /// Waveform peaks to draw (`None` without an analysed audio track).
    pub fn waveform(&mut self, buckets: usize) -> Option<WaveformPeaks> {
        self.analysis.as_mut()?.waveform(buckets).ok()
    }

    /// Spectrum column (FFT) centred on `time`.
    pub fn spectrum(&mut self, time: Time, fft_size: usize) -> Option<Vec<f32>> {
        let analysis = self.analysis.as_mut()?;
        let rate = analysis.buffer().sample_rate as i64;
        let center = (time.0.max(0) * rate / 1_000_000) as usize;
        analysis.spectrum(center, fft_size).ok()
    }
}

/// Tone of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Tab that is not active: its document and the selection it had.
struct ParkedTab {
    project: ProjectState,
    selection: GridSelection,
}

/// Summary of a tab for the tab bar (see [`AppCore::tab_infos`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    /// Visual position of the tab (0 is the first).
    pub index: usize,
    /// File name (with its extension) or «Untitled» if the document has no path.
    pub title: String,
    /// Has unsaved changes.
    pub modified: bool,
    /// Is the active tab.
    pub active: bool,
    /// Document file, if it already has one.
    pub path: Option<PathBuf>,
}

/// Result of [`AppCore::close_tab`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTab {
    /// The tab was closed. If it was the active one, its neighbour becomes active (the one on the right, or the one on the left if it was the last).
    Closed,
    /// The tab has unsaved changes and it was not confirmed: nothing was closed.
    NeedsConfirmation,
    /// It was the only tab: there is no longer an open document.
    LastTabClosed,
    /// No tab exists with that index: nothing was closed.
    NoSuchTab,
}

/// A saved line starts on its first visible frame. A tab switch restores the exact playhead instead.
#[derive(Clone, Copy)]
enum ResumePoint {
    LineStart(Time),
    Position(Time),
}

/// Open document + autosave.
pub struct ProjectState {
    pub editor: EditorSession,
    pub path: Option<PathBuf>,
    pub format: SubFormat,
    pub autosaver: AutoSaver,
    /// Document identity in this process. The revision alone repeats
    /// between documents; the pair `(uid, revision)` does not.
    pub uid: u64,
    /// Last `(uid, revision)` sent to the renderer.
    last_synced: Option<(u64, u64)>,
    /// Video of this document: when activating its tab or opening the file, that video is opened (if it is not the one already there).
    pub video: Option<PathBuf>,
    resume: Option<ResumePoint>,
    /// Last `(uid, revision)` that autosave already wrote or considered saved.
    last_autosave_key: Option<(u64, u64)>,
}

impl ProjectState {
    fn bind_video(&mut self, path: &Path) {
        if self.video.as_deref().is_some_and(|old| !same_file(old, path)) {
            self.resume = None;
        }
        self.video = Some(path.to_path_buf());
    }
}

/// Keep native resolution unless the user chooses a smaller preview.
pub const DEFAULT_PREVIEW_WIDTH: u32 = 0;

/// Summary of the opened video for «Project properties».
#[derive(Debug, Clone)]
pub struct VideoSummary {
    pub path: PathBuf,
    pub size: (u32, u32),
    pub fps: f64,
    pub duration: Time,
    pub audio_tracks: usize,
    pub hdr: Option<&'static str>,
}

/// Data for «Project properties»: everything is derived from the script and the video, nothing is stored separately.
#[derive(Debug, Clone)]
pub struct ProjectInfo {
    pub title: String,
    pub path: Option<PathBuf>,
    pub script_size: Option<(u32, u32)>,
    pub color_matrix: Option<&'static str>,
    pub lines: usize,
    pub styles: usize,
    pub script_end: Time,
    pub fonts_used: Vec<String>,
    pub fonts_missing: Vec<String>,
    pub video: Option<VideoSummary>,
}

/// Largest multiple of one centisecond (10 ms) that does not exceed `time`: subtitle files store centiseconds.
fn floor_centiseconds(time: Time) -> Time {
    Time(time.0.max(0) / 10_000 * 10_000)
}

/// Milliseconds with which the subtitle renderer decides whether a line is visible (it truncates microseconds).
fn ms_of(time: Time) -> i64 {
    time.0.div_euclid(1000)
}

/// Result of cutting the subtitle under the playhead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitOutcome {
    /// `at_midpoint` is true when there was no video and the cut fell on the
    /// midpoint of the active line.
    Split {
        first_id: u64,
        second_id: u64,
        at: Time,
        at_midpoint: bool,
    },
    /// The playhead does not fall inside any line (or there is no active line if there is no video).
    NothingUnderPlayhead,
    /// The line does not leave a 20 ms gap on each side of the cut.
    TooShort,
    /// The playhead is less than 20 ms from an edge.
    PlayheadAtEdge,
}

/// Time decision, before touching the document.
#[derive(Debug)]
enum SplitPlan {
    Cut { id: u64, at: Time, at_midpoint: bool },
    NothingUnderPlayhead,
    TooShort,
    PlayheadAtEdge,
}

fn line_contains(line: &SubtitleLine, pos: Time) -> bool {
    line.start.0 < pos.0 && pos.0 < line.end.0
}

fn plan_split(lines: &[SubtitleLine], active: Option<u64>, playhead: Option<Time>) -> SplitPlan {
    let Some(playhead) = playhead else {
        let Some(id) = active else {
            return SplitPlan::NothingUnderPlayhead;
        };
        let Some(line) = lines.iter().find(|line| line.id == id) else {
            return SplitPlan::NothingUnderPlayhead;
        };
        if line.end.0 - line.start.0 < SPLIT_EDGE_GAP_US * 2 {
            return SplitPlan::TooShort;
        }
        return SplitPlan::Cut {
            id,
            at: Time((line.start.0 + line.end.0) / 2),
            at_midpoint: true,
        };
    };

    let chosen = active
        .and_then(|id| lines.iter().find(|line| line.id == id && line_contains(line, playhead)))
        .or_else(|| {
            let mut matching: Vec<(usize, &SubtitleLine)> = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line_contains(line, playhead))
                .collect();
            matching.sort_by_key(|(index, line)| (line.start, *index));
            matching.into_iter().next().map(|(_, line)| line)
        });
    let Some(line) = chosen else {
        return SplitPlan::NothingUnderPlayhead;
    };
    if line.end.0 - line.start.0 < SPLIT_EDGE_GAP_US * 2 {
        return SplitPlan::TooShort;
    }
    if playhead.0 - line.start.0 < SPLIT_EDGE_GAP_US || line.end.0 - playhead.0 < SPLIT_EDGE_GAP_US {
        return SplitPlan::PlayheadAtEdge;
    }
    SplitPlan::Cut {
        id: line.id,
        at: playhead,
        at_midpoint: false,
    }
}

/// A cut is a line that is shortened and a new line that starts where
/// that one ends, covering the original interval between the two.
fn detect_split(unsplit: &Document, split: &Document) -> Option<(u64, u64)> {
    if split.lines.len() != unsplit.lines.len() + 1 {
        return None;
    }
    let old_ids: BTreeSet<u64> = unsplit.lines.iter().map(|line| line.id).collect();
    let new_lines: Vec<&SubtitleLine> = split
        .lines
        .iter()
        .filter(|line| !old_ids.contains(&line.id))
        .collect();
    if new_lines.len() != 1 {
        return None;
    }
    let second = new_lines[0];
    let pos = split.lines.iter().position(|line| line.id == second.id)?;
    if pos == 0 {
        return None;
    }
    let first = &split.lines[pos - 1];
    if first.end != second.start {
        return None;
    }
    let original = unsplit.lines.iter().find(|line| line.id == first.id)?;
    if original.start != first.start || original.end != second.end || original.end == first.end {
        return None;
    }
    Some((first.id, second.id))
}

fn closest_line(lines: &[SubtitleLine], anchor: Option<Time>) -> Option<u64> {
    let Some(anchor) = anchor else {
        return lines.first().map(|line| line.id);
    };
    lines
        .iter()
        .min_by_key(|line| line.start.0.abs_diff(anchor.0))
        .map(|line| line.id)
}

/// What to do with an embedded subtitle track when extracting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedMode {
    /// Replaces the open script. With unsaved changes it asks for confirmation.
    Replace,
    /// Appends its lines to the open script as a single undo step.
    Append,
}

/// Result of [`AppCore::begin_extract_embedded_mode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddedStart {
    /// Extraction is in progress; the result is collected with `poll_open_video`.
    Started,
    /// `Replace` with unsaved changes: the UI asks for confirmation and calls again with `confirmed = true`.
    NeedsConfirmation,
    /// Cannot start (no video, missing or image-only track, extraction in progress). The text explains why.
    Rejected(String),
}

/// What changed when appending a track with [`EmbeddedMode::Append`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AppendReport {
    /// Lines added.
    pub lines: usize,
    /// New styles added (renamed ones count here too).
    pub styles_added: usize,
    /// Different styles with the name of an existing one, renamed when added.
    pub styles_renamed: usize,
    /// The track came with a different resolution and was resampled to that of the script.
    pub resampled: bool,
}

/// Extraction of an embedded subtitle track, on a separate thread.
struct EmbeddedJob {
    number: u64,
    label: String,
    mode: EmbeddedMode,
    /// `true` if the UI already confirmed replacing the unsaved changes.
    confirmed: bool,
    rx: mpsc::Receiver<std::result::Result<crate::mkv::ExtractedSubs, String>>,
}

/// Two styles are the same if the name matches case-insensitively and the rest of the fields do too.
fn same_style(a: &StyleDef, b: &StyleDef) -> bool {
    a.name.eq_ignore_ascii_case(&b.name) && StyleDef { name: b.name.clone(), ..a.clone() } == *b
}

/// Rewrites the `\r<name>` resets of a dialogue when the style was renamed.
fn remap_resets(text: &str, names: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\\r") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let end = after.find(['\\', '}']).unwrap_or(after.len());
        let name = after[..end].trim();
        match names.iter().find(|(from, _)| from.eq_ignore_ascii_case(name)) {
            Some((_, to)) => out.push_str(&format!("\\r{to}")),
            None => out.push_str(&rest[at..at + 2 + end]),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Adds the `incoming` track to `doc` as a single change: resamples its `PlayRes` to that of the script,
/// imports its styles (identical ones are skipped and different ones are renamed), reassigns the `id`s
/// from the maximum and leaves the lines sorted by start. An SRT brings no styles and uses the one of the
/// script («Default» or the first one).
fn merge_embedded(doc: &mut Document, mut incoming: Document, is_srt: bool) -> AppendReport {
    let mut report = AppendReport::default();
    if !is_srt {
        if let (Some(target), Some(source)) = (play_res(doc), play_res(&incoming)) {
            if source != target {
                resample_document(&mut incoming, &ResampleOptions::new(source, target));
                report.resampled = true;
            }
        }
    }
    let existing = styles_of(doc);
    // Track names that change when entering the script: (in the track, in the script).
    let mut names: Vec<(String, String)> = Vec::new();
    if is_srt {
        let fallback = existing
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case("Default"))
            .or(existing.first())
            .map_or_else(|| "Default".to_owned(), |s| s.name.clone());
        for line in &mut incoming.lines {
            line.style = fallback.clone();
        }
    } else {
        let mut to_import = Vec::new();
        for style in styles_of(&incoming) {
            match existing.iter().find(|s| s.name.eq_ignore_ascii_case(&style.name)) {
                Some(twin) if same_style(twin, &style) => names.push((style.name.clone(), twin.name.clone())),
                _ => to_import.push(style),
            }
        }
        let imported = import_styles(doc, &to_import, ConflictPolicy::Rename);
        report.styles_added = imported.added.len();
        report.styles_renamed = imported.renamed.len();
        names.extend(imported.renamed);
    }
    for line in &mut incoming.lines {
        if !names.is_empty() {
            line.text = remap_resets(&line.text, &names);
        }
        if let Some((_, to)) = names.iter().find(|(from, _)| from.eq_ignore_ascii_case(&line.style)) {
            line.style = to.clone();
        }
    }
    // New ids follow the script maximum; start order preserves that of equal lines.
    let mut next = doc.lines.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    incoming.lines.sort_by_key(|l| l.start.0);
    report.lines = incoming.lines.len();
    for mut line in incoming.lines {
        line.id = next;
        next += 1;
        doc.lines.push(line);
    }
    doc.lines.sort_by_key(|l| l.start.0);
    report
}

/// Video opening in progress on the `snapcue-open-video` thread.
struct VideoOpening {
    path: PathBuf,
    progress: String,
    cancel: Cancellation,
    rx: mpsc::Receiver<OpenMessage>,
}

/// Messages from the opening thread.
enum OpenMessage {
    Progress(String),
    Done(Box<PreparedVideo>),
    Failed(String),
}

/// Complete application state (independent of egui).
pub struct AppCore {
    pub video: Option<VideoState>,
    pub project: Option<ProjectState>,
    pub selection: GridSelection,
    pub status: String,
    /// Explicit tone of the last message (only valid while `status` does not change).
    status_kind: Option<(String, StatusKind)>,
    pub error: Option<String>,
    pub volume: f32,
    pub font_provider: FontProvider,
    pub fonts_dir: Option<PathBuf>,
    /// HDR → SDR tone mapping (active, source peak in nits).
    pub tone_mapping: (bool, f32),
    /// Maximum preview width in pixels (0 = full).
    pub preview_width: u32,
    /// Direct player (GPU decoding and colour conversion on the GPU) when the video supports it.
    pub direct_video: bool,
    /// Internal line clipboard (cut/copy/paste).
    pub clipboard: Vec<SubtitleLine>,
    opening: Option<VideoOpening>,
    /// The video being opened is the one a document asks for (switching tabs, opening a script): no embedded-subtitles offer.
    quiet_open: bool,
    /// Audio currently being decoded in the background.
    audio_loading: Option<AudioLoading>,
    /// `(uid, revision)` of the document the live preview comes from.
    preview: Option<(u64, u64)>,
    /// Subtitle tracks embedded in the opened video (Matroska).
    embedded: Vec<crate::mkv::SubTrack>,
    embedded_job: Option<EmbeddedJob>,
    video_generation: u64,
    /// Videos of other tabs that stay open so that switching back is instant (least recently used first).
    parked_videos: Vec<ParkedVideo>,
    /// Parked tabs, in visual order, not counting the active one (which lives in `project` and `selection`).
    tabs: Vec<ParkedTab>,
    /// Visual position of the active tab (0 if there is none).
    active_tab: usize,
    cancel: Cancellation,
    /// Autosave: on/off, interval and drafts folder.
    pub autosave: AutosaveConfig,
    /// How many videos of other tabs stay open for instant switching (0 keeps only the one on screen).
    max_parked_videos: usize,
}

impl Default for AppCore {
    fn default() -> Self {
        Self::new()
    }
}

impl AppCore {
    pub fn new() -> Self {
        Self {
            video: None,
            project: None,
            selection: GridSelection::default(),
            status: t!("Listo. Abre un vídeo (o pasa la ruta como argumento) y edita subtítulos.")
                .to_owned(),
            status_kind: None,
            error: None,
            volume: 1.0,
            font_provider: FontProvider::Auto,
            tone_mapping: (true, 1000.0),
            preview_width: DEFAULT_PREVIEW_WIDTH,
            direct_video: false,
            fonts_dir: None,
            clipboard: Vec::new(),
            opening: None,
            quiet_open: false,
            audio_loading: None,
            preview: None,
            embedded: Vec::new(),
            embedded_job: None,
            video_generation: 0,
            parked_videos: Vec::new(),
            tabs: Vec::new(),
            active_tab: 0,
            cancel: Cancellation::default(),
            autosave: AutosaveConfig::default(),
            max_parked_videos: MAX_PARKED_VIDEOS,
        }
    }

    fn cache_dir() -> PathBuf {
        match snapcue_platform::paths::cache_dir() {
            Ok(path) => path,
            Err(_) => std::env::temp_dir().join("snapcue-cache"),
        }
    }

    /// Opens a video synchronously (tests and command-line
    /// runs). The window uses [`Self::begin_open_video`], which does not block.
    pub fn open_video(&mut self, path: &Path) -> Result<()> {
        self.cancel = Cancellation::default();
        let prepared = prepare_video(path, &Self::cache_dir(), &self.cancel, &|_| {}, true)?;
        self.finish_open_video(path, prepared)
    }

    /// Starts opening a video on a worker thread (indexing,
    /// audio decoding and analysis off the UI thread). The
    /// result is collected with [`Self::poll_open_video`]; meanwhile
    /// [`Self::is_opening`] and [`Self::opening_progress`] feed the status
    /// bar and [`Self::cancel_open_video`] cancels it.
    pub fn begin_open_video(&mut self, path: &Path) {
        self.embedded_job = None;
        self.quiet_open = false;
        self.cancel_open_video();
        self.cancel_audio_load();
        let path = path.to_path_buf();
        // The active document becomes the one for this video (switching back to its tab reopens it).
        if let Some(project) = self.project.as_mut() {
            project.bind_video(&path);
        }
        self.prune_parked_videos();
        let cancel = Cancellation::default();
        let thread_path = path.clone();
        let thread_cancel = cancel.clone();
        let cache = Self::cache_dir();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("snapcue-open-video".to_owned())
            .spawn(move || {
                let progress_tx = tx.clone();
                let progress = move |stage: &str| {
                    let _ = progress_tx.send(OpenMessage::Progress(stage.to_owned()));
                };
                let message = match prepare_video(&thread_path, &cache, &thread_cancel, &progress, false) {
                    Ok(prepared) => OpenMessage::Done(Box::new(prepared)),
                    Err(e) => OpenMessage::Failed(e.to_string()),
                };
                let _ = tx.send(message);
                snapcue_contracts::wake::wake();
            });
        match spawned {
            Ok(_) => {
                self.error = None;
                self.status = tf!("Abriendo vídeo: {path}…", path = path.display());
                self.opening = Some(VideoOpening {
                    path,
                    progress: t!("Preparando…").to_owned(),
                    cancel,
                    rx,
                });
            }
            Err(e) => {
                self.error = Some(tf!("No se pudo iniciar la apertura:\n{e}", e = e));
            }
        }
    }

    /// Collects the progress of the opening in progress; call once per frame.
    /// Returns `true` while it is still open (to repaint and show the
    /// progress).
    pub fn poll_open_video(&mut self) -> bool {
        let audio_busy = self.poll_audio_load();
        if let Some(video) = self.video.as_mut()
            && let Err(e) = video.poll_output(self.volume)
        {
            self.say(StatusKind::Warning, tf!("reproducción: {e}", e = e));
        }
        let embedded_busy = self.poll_embedded();
        self.poll_video_stage() || audio_busy || embedded_busy
    }

    /// Collects the audio decoded in the background; `true` while it is still loading.
    fn poll_audio_load(&mut self) -> bool {
        let Some(loading) = self.audio_loading.as_ref() else {
            return false;
        };
        match loading.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.audio_loading = None;
                false
            }
            Ok(result) => {
                self.audio_loading = None;
                match result {
                    Ok(loaded) => {
                        let volume = self.volume;
                        if let Some(video) = self.video.as_mut() {
                            let label = video
                                .info()
                                .audio_tracks
                                .iter()
                                .find(|t| t.index == loaded.track)
                                .map(|t| t.label.clone())
                                .unwrap_or_else(|| tf!("pista {track}", track = loaded.track));
                            let track = loaded.track;
                            video.attach_audio(loaded, volume);
                            self.status = tf!("Audio listo: #{track} ({label})", track = track, label = label);
                        }
                    }
                    Err(message) => {
                        self.say(StatusKind::Warning, tf!("No se pudo cargar el audio: {message}", message = message));
                    }
                }
                false
            }
        }
    }

    /// Starts decoding track `track` of the opened video in the background
    /// (playback and waveforms); replaces a previous load.
    pub fn begin_audio_load(&mut self, track: i32) {
        self.cancel_audio_load();
        let Some(path) = self.video.as_ref().map(|v| v.info().path.clone()) else {
            return;
        };
        let prepare_output = cfg!(windows) && self.video.as_ref().is_some_and(|v| v.player.is_none());
        let cancel = Cancellation::default();
        let thread_cancel = cancel.clone();
        let cache = Self::cache_dir();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("snapcue-audio".to_owned())
            .spawn(move || {
                let mut result = load_audio_buffers(&path, &cache, track, &thread_cancel);
                if thread_cancel.check().is_err() || matches!(result, Err(Error::Cancelled)) {
                    return;
                }
                // WASAPI startup and teardown can each take hundreds of ms. Keep
                // the stream on this worker and release all decode data first.
                let mut keep_alive = None;
                if prepare_output && let Ok(loaded) = &mut result && loaded.playback.is_some()
                    && let Ok((output, wait)) = AudioPlayer::prepare_on_worker()
                {
                    loaded.output = Some(output);
                    keep_alive = Some(wait);
                }
                if tx.send(result.map_err(|e| e.to_string())).is_ok() {
                    snapcue_contracts::wake::wake();
                    if let Some(wait) = keep_alive {
                        wait();
                    }
                }
            });
        if spawned.is_ok() {
            self.audio_loading = Some(AudioLoading { track, cancel, rx });
        }
    }

    /// Cancels the audio load in progress.
    pub fn cancel_audio_load(&mut self) {
        if let Some(loading) = self.audio_loading.take() {
            loading.cancel.cancel();
        }
    }

    /// `true` while the video audio is being decoded in the background.
    pub fn is_loading_audio(&self) -> bool {
        self.audio_loading.is_some()
    }

    /// Audio track being loaded (if any).
    pub fn loading_audio_track(&self) -> Option<i32> {
        self.audio_loading.as_ref().map(|l| l.track)
    }

    fn poll_video_stage(&mut self) -> bool {
        let message = match self.opening.as_mut() {
            None => return false,
            Some(opening) => match opening.rx.try_recv() {
                Ok(OpenMessage::Progress(stage)) => {
                    opening.progress = stage;
                    return true;
                }
                Ok(message) => message,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    OpenMessage::Failed(t!("el hilo de apertura terminó sin resultado").to_owned())
                }
            },
        };
        let opening = self.opening.take().expect("apertura en curso");
        match message {
            OpenMessage::Done(prepared) => {
                let first_track = prepared.engine.info().audio_tracks.first().map(|t| t.index);
                if let Err(e) = self.finish_open_video(&opening.path, *prepared) {
                    self.error = Some(tf!("No se pudo abrir el vídeo:\n{e}", e = e));
                    self.say(StatusKind::Error, tf!("No se pudo abrir: {path}", path = opening.path.display()));
                } else if let Some(track) = first_track {
                    self.begin_audio_load(track);
                }
            }
            OpenMessage::Failed(message) => {
                self.error = Some(tf!("No se pudo abrir el vídeo:\n{message}", message = message));
                self.say(StatusKind::Error, tf!("No se pudo abrir: {path}", path = opening.path.display()));
            }
            OpenMessage::Progress(_) => unreachable!("el progreso se devuelve arriba"),
        }
        false
    }

    /// `true` while a video opening is in progress.
    pub fn is_opening(&self) -> bool {
        self.opening.is_some()
    }

    /// `true` when the video in the player is the one the open document asks for and none is being opened. While a tab
    /// is being switched the document is already the new one but the player still shows the previous tab's video: any
    /// comparison between the two (resolutions) would be about a pair that does not belong together.
    pub fn video_is_the_documents(&self) -> bool {
        if self.opening.is_some() {
            return false;
        }
        let wanted = self.project.as_ref().and_then(|project| project.video.as_deref());
        match (wanted, self.video.as_ref()) {
            (Some(want), Some(video)) => same_file(&video.info().path, want),
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    /// Path of the open document, if it has been saved.
    pub fn document_path(&self) -> Option<PathBuf> {
        self.project.as_ref().and_then(|project| project.path.clone())
    }

    /// Current stage of the opening in progress (for the status bar).
    pub fn opening_progress(&self) -> Option<&str> {
        self.opening
            .as_ref()
            .map(|opening| opening.progress.as_str())
    }

    /// Indexing percentage of the video in progress (FFMS2 reports it by bytes read).
    pub fn opening_percent(&self) -> Option<u8> {
        self.opening.as_ref()?;
        snapcue_media::indexing_percent()
    }

    /// Cancels the opening in progress (the thread ends at the next
    /// cancellation check; its result is discarded).
    pub fn cancel_open_video(&mut self) {
        if let Some(opening) = self.opening.take() {
            opening.cancel.cancel();
            self.say(StatusKind::Warning, tf!("Apertura cancelada: {path}", path = opening.path.display()));
        }
    }

    /// `true` (once) when the video that just opened is the one a document asked for, not one the user chose: the
    /// window does not offer its embedded subtitles then.
    pub fn take_quiet_open(&mut self) -> bool {
        std::mem::take(&mut self.quiet_open)
    }

    /// Changes with each successfully opened video (the window uses it to
    /// invalidate OCR results from the previous video/document).
    pub fn video_generation(&self) -> u64 {
        self.video_generation
    }

    /// Assembles the already prepared video on the calling thread: here the
    /// cpal stream is created, which cannot move between threads.
    fn finish_open_video(&mut self, path: &Path, prepared: PreparedVideo) -> Result<()> {
        let player = if prepared.playback_audio.is_some() {
            match AudioPlayer::open_default() {
                Ok(player) => Some(player),
                Err(e) => {
                    eprintln!("snapcue: no audio output ({e}); playing without sound");
                    None
                }
            }
        } else {
            None
        };
        let video = VideoState::from_prepared(prepared, player)?;
        if let Some(project) = self.project.as_mut() {
            project.bind_video(path);
        }
        let embedded = crate::mkv::list_embedded(path).unwrap_or_default();
        self.embedded_job = None;
        let info = video.info();
        self.status = tf!(
            "Vídeo: {name} ({width}×{height}, {frames} fotogramas, {audio}; subtítulos {subs})",
            name = path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            width = info.width,
            height = info.height,
            frames = info.frames,
            audio = if video.has_audio() {
                t!("con audio")
            } else {
                t!("sin audio")
            },
            subs = if video.has_subtitle_renderer() {
                t!("activos")
            } else {
                t!("NO disponibles")
            }
        );
        self.install_video(video, embedded, true);
        Ok(())
    }

    /// Puts `video` on screen (a freshly opened one or one taken back from the parked ones) with the current settings.
    /// With `async_direct` the direct decoder opens in the background (a tab switch must not wait for it).
    fn install_video(&mut self, video: VideoState, embedded: Vec<crate::mkv::SubTrack>, async_direct: bool) {
        let trace = std::env::var_os("SNAPCUE_TRACE").is_some();
        let clock = Instant::now();
        let mark = |what: &str| {
            if trace {
                eprintln!("[install video] {:>6.1} ms  {what}", clock.elapsed().as_secs_f64() * 1000.0);
            }
        };
        self.park_current_video();
        mark("previous video parked");
        self.embedded = embedded;
        self.video = Some(video);
        if self.font_provider != FontProvider::Auto || self.fonts_dir.is_some() {
            if let Some(video) = self.video.as_mut() {
                let _ = video.set_font_provider(self.font_provider, self.fonts_dir.clone());
            }
        }
        if self.preview_width != 0 {
            if let Some(video) = self.video.as_mut() {
                let _ = video.set_preview_width(self.preview_width);
            }
        }
        if self.direct_video {
            let (prefer_gpu, width) = (true, self.preview_width);
            if let Some(video) = self.video.as_mut() {
                if async_direct {
                    video.enable_direct_async(prefer_gpu, width);
                } else {
                    video.enable_direct(prefer_gpu, width);
                }
            }
        } else if let Some(video) = self.video.as_mut() {
            video.disable_direct();
        }
        mark("preview width and direct decoder");
        if self.tone_mapping != (true, 1000.0) {
            if let Some(video) = self.video.as_mut() {
                let _ = video.set_tone_mapping(self.tone_mapping.0, self.tone_mapping.1);
            }
        }
        if let Some(video) = self.video.as_mut() {
            video.force_frame();
        }
        // A new video (or one that finished opening after the subtitles) does not
        // yet have the ASS: resending is forced even if the revision has not changed.
        if let Some(project) = self.project.as_mut() {
            project.last_synced = None;
        }
        self.fit_srt_to_video();
        self.sync_subtitles();
        mark("subtitles sent");
        self.resume_document_video();
        self.video_generation = self.video_generation.wrapping_add(1);
        mark("done");
    }

    fn resume_document_video(&mut self) {
        if self.video.is_none() || !self.video_is_the_documents() {
            return;
        }
        let time = match self.project.as_mut().and_then(|p| p.resume.take()) {
            Some(ResumePoint::LineStart(start)) => self.line_start_seek_time(start),
            Some(ResumePoint::Position(position)) => position,
            None => return,
        };
        if let Some(video) = self.video.as_mut() {
            let _ = video.seek(time);
        }
    }

    /// An SRT has no resolution of its own, so it takes the video's: the text keeps its proportions whatever the shape of
    /// the picture (a 2.39:1 video would otherwise get letters 26 % flatter) and nothing has to be asked. Not an edit:
    /// no undo step and the document stays unmodified. Once the user has edited the SRT it is left alone.
    fn fit_srt_to_video(&mut self) {
        if !self.video_is_the_documents() {
            return;
        }
        let Some(size) = self.video.as_ref().map(|video| (video.info().width, video.info().height)) else {
            return;
        };
        let Some(project) = self.project.as_mut() else {
            return;
        };
        if project.format.is_plain() {
            project.editor.amend_without_history(|doc| fit_plain_script(doc, size));
        }
    }

    /// How many videos of other tabs are kept open (diagnostics and tests).
    pub fn parked_video_count(&self) -> usize {
        self.parked_videos.len()
    }

    /// `true` if the video at `path` is kept open for another tab (the window keeps its last picture for it).
    pub fn is_video_parked(&self, path: &Path) -> bool {
        self.parked_videos.iter().any(|parked| same_file(&parked.video.info().path, path))
    }

    /// `true` if the active document or any parked tab asks for this video.
    fn video_wanted_by_a_tab(&self, path: &Path) -> bool {
        self.projects_in_order()
            .iter()
            .any(|(project, _)| project.video.as_deref().is_some_and(|want| same_file(want, path)))
    }

    /// The video on screen is replaced: if another tab still uses it, it stays open (stopped, without its decoder and
    /// audio device) so that going back to that tab is instant; otherwise it is closed.
    fn park_current_video(&mut self) {
        let Some(mut video) = self.video.take() else {
            return;
        };
        self.cancel_audio_load();
        let embedded = std::mem::take(&mut self.embedded);
        let path = video.info().path.clone();
        if self.max_parked_videos == 0 || !self.video_wanted_by_a_tab(&path) {
            return;
        }
        video.park();
        self.parked_videos.retain(|parked| !same_file(&parked.video.info().path, &path));
        self.parked_videos.push(ParkedVideo { video, embedded });
        while self.parked_videos.len() > self.max_parked_videos {
            self.parked_videos.remove(0);
        }
    }

    /// How many videos of other tabs stay open (memory against instant tab switching). Closes the extra ones now.
    pub fn set_max_parked_videos(&mut self, count: usize) {
        self.max_parked_videos = count.min(MAX_PARKED_VIDEOS);
        while self.parked_videos.len() > self.max_parked_videos {
            self.parked_videos.remove(0);
        }
    }

    /// Frees what can be rebuilt when memory runs low: the videos kept open for other tabs (they reopen when their tab
    /// is chosen). Returns how many videos were closed.
    pub fn free_memory(&mut self) -> usize {
        snapcue_media::FfmsMediaService::clear_timeline_cache();
        let closed = self.parked_videos.len();
        self.parked_videos.clear();
        closed
    }

    /// Closes the parked videos that no tab asks for any more (a tab was closed or moved to another video).
    fn prune_parked_videos(&mut self) {
        let wanted: Vec<bool> = self
            .parked_videos
            .iter()
            .map(|parked| self.video_wanted_by_a_tab(&parked.video.info().path))
            .collect();
        let mut keep = wanted.into_iter();
        self.parked_videos.retain(|_| keep.next().unwrap_or(false));
    }

    /// Puts the parked video of `want` back on screen. Returns `false` if none is kept for it.
    fn restore_parked_video(&mut self, want: &Path) -> bool {
        let Some(index) = self.parked_videos.iter().position(|parked| same_file(&parked.video.info().path, want)) else {
            return false;
        };
        let ParkedVideo { mut video, embedded } = self.parked_videos.remove(index);
        // Whatever was being opened or decoded for the tab we leave is no longer wanted.
        if let Some(opening) = self.opening.take() {
            opening.cancel.cancel();
        }
        self.cancel_audio_load();
        self.quiet_open = true;
        self.embedded_job = None;
        let first_track = video.info().audio_tracks.first().map(|t| t.index);
        let needs_audio = !video.has_audio_buffer() && first_track.is_some();
        // A warm tab at the same rate can reuse the open output. Pause first
        // to preserve the old tab's audio clock, then discard its samples.
        if let Some(samples) = &video.playback_audio
            && let Some(current) = self.video.as_mut()
            && current.player.as_ref().is_some_and(|p| p.sample_rate() == samples.sample_rate)
        {
            if current.is_playing() {
                current.pause();
            }
            video.player = current.player.take();
            if let Some(player) = &mut video.player {
                player.clear_buffer();
            }
        }
        self.install_video(video, embedded, true);
        if let Some(video) = self.video.as_mut() {
            video.wake(self.volume);
        }
        if needs_audio {
            // The audio of that video was still loading when it was parked.
            if let Some(track) = first_track {
                self.begin_audio_load(track);
            }
        }
        true
    }

    /// Subtitle tracks embedded in the opened video (empty if it is not Matroska or there are none).
    pub fn embedded_subs(&self) -> &[crate::mkv::SubTrack] {
        &self.embedded
    }

    /// `true` while an embedded track is being extracted.
    pub fn is_extracting_embedded(&self) -> bool {
        self.embedded_job.is_some()
    }

    /// There are no open subtitles with content (nothing to lose when opening an embedded track).
    pub fn subtitles_are_empty(&self) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| p.editor.document().lines.is_empty() && !p.editor.is_modified())
    }

    /// Version without mode: replaces the script without asking, but does nothing if it has unsaved
    /// changes (the UI uses [`Self::begin_extract_embedded_mode`]).
    pub fn begin_extract_embedded(&mut self, number: u64) {
        let _ = self.begin_extract_embedded_mode(number, EmbeddedMode::Replace, false);
    }

    /// Extracts embedded track `number` from the opened video in the background and uses it according to `mode`.
    /// With `Replace` and unsaved changes it does not start: returns [`EmbeddedStart::NeedsConfirmation`]
    /// until the UI calls again with `confirmed = true`. The result is collected with
    /// [`Self::poll_open_video`].
    pub fn begin_extract_embedded_mode(
        &mut self,
        number: u64,
        mode: EmbeddedMode,
        confirmed: bool,
    ) -> EmbeddedStart {
        if self.embedded_job.is_some() {
            return EmbeddedStart::Rejected(t!("Ya hay una extracción de subtítulos en curso").to_owned());
        }
        let Some(video) = self.video.as_ref().map(|v| v.info().path.clone()) else {
            return EmbeddedStart::Rejected(t!("No hay ningún vídeo abierto").to_owned());
        };
        let Some(track) = self.embedded.iter().find(|t| t.number == number) else {
            return EmbeddedStart::Rejected(t!("El vídeo no tiene esa pista de subtítulos").to_owned());
        };
        if !track.editable() {
            return EmbeddedStart::Rejected(
                t!("Esta pista es de imagen y no se puede editar como texto").to_owned(),
            );
        }
        let label = track.label();
        if mode == EmbeddedMode::Replace && !confirmed && self.is_modified() {
            return EmbeddedStart::NeedsConfirmation;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("snapcue-subs".to_owned())
            .spawn(move || {
                let _ = tx.send(
                    crate::mkv::extract_embedded(&video, number).map_err(|e| e.to_string()),
                );
                snapcue_contracts::wake::wake();
            });
        match spawned {
            Ok(_) => {
                self.status = match mode {
                    EmbeddedMode::Replace => tf!("Extrayendo los subtítulos incrustados ({label})…", label = label),
                    EmbeddedMode::Append => {
                        tf!("Extrayendo los subtítulos incrustados para agregarlos ({label})…", label = label)
                    }
                };
                self.embedded_job = Some(EmbeddedJob { number, label, mode, confirmed, rx });
                EmbeddedStart::Started
            }
            Err(e) => EmbeddedStart::Rejected(tf!("No se pudo iniciar la extracción: {e}", e = e)),
        }
    }

    fn poll_embedded(&mut self) -> bool {
        let Some(job) = self.embedded_job.as_ref() else {
            return false;
        };
        let result = match job.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(mpsc::TryRecvError::Disconnected) => Err(t!("el hilo de extracción terminó sin resultado").to_owned()),
            Ok(result) => result,
        };
        let job = self.embedded_job.take().expect("extracción en curso");
        match result {
            Ok(_) if job.mode == EmbeddedMode::Replace && !job.confirmed && self.is_modified() => {
                // It was edited while extracting: it is not replaced without asking.
                self.say(
                    StatusKind::Warning,
                    t!("No se sustituyeron los subtítulos: hay cambios sin guardar. Vuelve a elegir la pista."),
                );
            }
            Ok(extracted) => {
                let (what, outcome) = match job.mode {
                    EmbeddedMode::Replace => (t!("abrir"), self.open_extracted_subtitles(&job, extracted)),
                    EmbeddedMode::Append => (t!("agregar"), self.append_extracted_subtitles(&job, extracted)),
                };
                if let Err(e) = outcome {
                    self.say(StatusKind::Error, tf!("No se pudieron {what} los subtítulos incrustados: {e}", what = what, e = e));
                }
            }
            Err(message) => self.say(
                StatusKind::Error,
                tf!("No se pudieron extraer los subtítulos incrustados: {message}", message = message),
            ),
        }
        false
    }

    /// Converts the extracted track into the current project (no path: saved with «Save as»).
    ///
    /// The document has no subtitle path yet, but its tab owns the source video immediately.
    fn open_extracted_subtitles(&mut self, job: &EmbeddedJob, extracted: crate::mkv::ExtractedSubs) -> Result<()> {
        let format = if extracted.codec == crate::mkv::SubCodec::Ass {
            SubFormat::Ass
        } else {
            SubFormat::Srt
        };
        let mut doc = match format {
            SubFormat::Ass => parse_ass(&extracted.text)?,
            _ => parse_srt(&extracted.text)?,
        };
        doc.title = self
            .video
            .as_ref()
            .and_then(|v| v.info().path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| t!("Subtítulos incrustados").to_owned());
        let mut editor = EditorSession::new(doc);
        // Not saved: the user must decide where to save it (there is no file it comes from).
        let mut autosaver = AutoSaver::new(AutoSavePolicy::default());
        autosaver.mark_saved(editor.document());
        editor.mark_saved();
        self.set_project(editor, None, format, autosaver);
        if let (Some(project), Some(video)) = (self.project.as_mut(), self.video.as_ref()) {
            project.bind_video(&video.info().path);
        }
        self.selection.clear();
        self.fit_srt_to_video();
        self.sync_subtitles();
        if let Some(first) = self.document().and_then(|d| d.lines.first()).map(|l| l.id) {
            self.selection.select(first, false);
        }
        self.say(
            StatusKind::Success,
            tf!(
                "Subtítulos incrustados abiertos: {label} ({lines} líneas). Usa «Guardar como» para guardarlos.",
                label = job.label,
                lines = extracted.lines
            ),
        );
        Ok(())
    }

    /// Appends the extracted track to the open script as a single undo step. With no open script,
    /// the track opens as a new project.
    fn append_extracted_subtitles(&mut self, job: &EmbeddedJob, extracted: crate::mkv::ExtractedSubs) -> Result<()> {
        if self.project.is_none() {
            return self.open_extracted_subtitles(job, extracted);
        }
        let is_srt = extracted.codec != crate::mkv::SubCodec::Ass;
        let incoming = if is_srt {
            parse_srt(&extracted.text)?
        } else {
            parse_ass(&extracted.text)?
        };
        let mut report = AppendReport::default();
        self.transform_document(&tf!("Agregar subtítulos incrustados ({label})", label = job.label), |doc| {
            report = merge_embedded(doc, incoming, is_srt);
        });
        if let (Some(project), Some(video)) = (self.project.as_mut(), self.video.as_ref()) {
            project.bind_video(&video.info().path);
        }
        self.sync_subtitles();
        let mut text = tf!("Agregados {lines} subtítulos incrustados ({label})", lines = report.lines, label = job.label);
        if report.styles_added > 0 {
            text.push_str(&tf!("; {count} estilo(s) nuevo(s)", count = report.styles_added));
        }
        if report.styles_renamed > 0 {
            text.push_str(&tf!("; {count} renombrado(s) por conflicto", count = report.styles_renamed));
        }
        if report.resampled {
            text.push_str(t!("; remuestreados a la resolución del guion"));
        }
        let kind = if report.lines > 0 {
            text.push_str(t!(". Ctrl+Z los quita."));
            StatusKind::Success
        } else {
            text = tf!("La pista «{label}» no tiene líneas: no se agregó nada", label = job.label);
            StatusKind::Warning
        };
        self.say(kind, text);
        Ok(())
    }

    /// Opens an ASS/SSA or SRT by extension (imports SRT into the document).
    pub fn open_subtitles(&mut self, path: &Path) -> Result<()> {
        let (doc, format) = read_subtitles_file(path)?;
        let (editor, autosaver) = saved_session(doc);
        self.set_project(editor, Some(path.to_path_buf()), format, autosaver);
        self.selection.clear();
        self.status = tf!("Subtítulos abiertos: {path}", path = path.display());
        self.apply_ass_hint(path);
        self.fit_srt_to_video();
        self.sync_subtitles();
        Ok(())
    }

    /// Restores, for the active document just opened from `path`, the active line and the video
    /// that the `.ass` itself stores. If there is no open video, it opens it or warns that it is missing.
    fn apply_ass_hint(&mut self, path: &Path) {
        // The .ass itself stores the video and the active line: they are restored.
        let hint = self
            .project
            .as_ref()
            .map(|p| project_hint(p.editor.document(), path));
        if let Some(hint) = hint {
            if let Some(index) = hint.active_line {
                let id = self
                    .document()
                    .and_then(|d| d.lines.get(index))
                    .map(|l| l.id);
                if let Some(id) = id {
                    self.selection.select(id, false);
                    // The video is placed on that line (now, or when it finishes opening).
                    if let Some(project) = self.project.as_mut() {
                        project.resume = Some(ResumePoint::LineStart(project.editor.document().lines[index].start));
                    }
                }
            }
            match hint.video {
                Some(video) => {
                    if let Some(project) = self.project.as_mut() {
                        project.video = Some(video);
                    }
                }
                None => {
                    if let Some(missing) = hint.missing_video {
                        self.say(
                            StatusKind::Warning,
                            tf!("El vídeo del subtítulo no está en su sitio: {path}", path = missing.display()),
                        );
                    }
                }
            }
        }
        self.sync_video_with_document();
        self.resume_document_video();
    }

    /// Leaves the video of the active document open: if the document stores one different from the one open (or opening)
    /// it opens it; if it stores none, it adopts the current one, unless that video belongs to another tab: then this
    /// document shows no video (the other tab's video stays parked for it) and is not compared with that resolution.
    pub fn sync_video_with_document(&mut self) {
        let current = self.video.as_ref().map(|v| v.info().path.clone());
        let opening = self.opening.as_ref().map(|o| o.path.clone());
        let has_own_video = self.project.as_ref().is_some_and(|project| project.video.is_some());
        if !has_own_video && self.project.is_some() {
            let current_elsewhere = current.as_deref().is_some_and(|path| self.video_wanted_by_a_tab(path));
            let opening_elsewhere = opening.as_deref().is_some_and(|path| self.video_wanted_by_a_tab(path));
            if current_elsewhere || opening_elsewhere {
                if opening_elsewhere {
                    if let Some(opening) = self.opening.take() {
                        opening.cancel.cancel();
                    }
                }
                if current_elsewhere {
                    self.park_current_video();
                    self.quiet_open = true;
                    // The window keeps the last picture of the video it leaves, as when switching between two videos.
                    self.video_generation = self.video_generation.wrapping_add(1);
                }
                return;
            }
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.video.clone() {
            Some(want) => {
                let open_now = opening.is_none() && current.as_deref().is_some_and(|c| same_file(c, &want));
                let opening_it = opening.as_deref().is_some_and(|o| same_file(o, &want));
                if !open_now && !opening_it {
                    if self.restore_parked_video(&want) {
                        return;
                    }
                    if want.is_file() {
                        self.say(StatusKind::Info, tf!("Abriendo el vídeo del subtítulo: {path}", path = want.display()));
                        self.begin_open_video(&want);
                        self.quiet_open = true;
                    } else {
                        self.say(StatusKind::Warning, tf!("El vídeo del subtítulo no está en su sitio: {path}", path = want.display()));
                    }
                }
            }
            None => project.video = opening.or(current),
        }
    }

    /// Empty new document (no path until «Save as»).
    pub fn new_document(&mut self) {
        self.new_document_with(|_| {});
    }

    /// New document to which `prepare` gives its initial shape (e.g. the default styles of the
    /// library); it does not count as an edit.
    pub fn new_document_with(&mut self, prepare: impl FnOnce(&mut Document)) {
        let (editor, autosaver) = self.blank_session(prepare);
        self.set_project(editor, None, SubFormat::Ass, autosaver);
        self.selection.clear();
        self.sync_subtitles();
        self.status = t!("Proyecto nuevo.").to_owned();
    }

    /// Session of a new document with no pending changes. The header follows the opened video
    /// (with video, `PlayRes` is its already rotated resolution).
    fn blank_session(&self, prepare: impl FnOnce(&mut Document)) -> (EditorSession, AutoSaver) {
        let mut document = Document::default();
        prepare(&mut document);
        let video_size = self.video.as_ref().map(|video| (video.info().width, video.info().height));
        apply_project_metadata(&mut document, &ProjectMeta::for_new_document(video_size));
        saved_session(document)
    }

    /// Sets the status message with its tone (the UI does not guess it from the text).
    pub fn say(&mut self, kind: StatusKind, message: impl Into<String>) {
        self.status = message.into();
        self.status_kind = Some((self.status.clone(), kind));
    }

    /// Explicit tone of the current message, if it was set with [`Self::say`] and is still valid.
    pub fn status_kind(&self) -> Option<StatusKind> {
        self.status_kind
            .as_ref()
            .filter(|(text, _)| *text == self.status)
            .map(|(_, kind)| *kind)
    }

    /// Installs a newly created document and assigns it a new `uid`.
    fn set_project(
        &mut self,
        editor: EditorSession,
        path: Option<PathBuf>,
        format: SubFormat,
        autosaver: AutoSaver,
    ) {
        self.preview = None;
        self.embedded_job = None;
        self.project = Some(make_project(editor, path, format, autosaver));
    }

    /// Key of the open document: `(uid, revision)`. `(0, 0)` if there is no project.
    /// Caches must not use the revision alone: it repeats between documents.
    pub fn doc_key(&self) -> (u64, u64) {
        self.project
            .as_ref()
            .map(|project| (project.uid, project.editor.document().revision))
            .unwrap_or((0, 0))
    }

    pub fn has_project(&self) -> bool {
        self.project.is_some()
    }

    pub fn is_modified(&self) -> bool {
        self.project
            .as_ref()
            .is_some_and(|p| p.editor.is_modified())
    }

    pub fn document(&self) -> Option<&Document> {
        self.project.as_ref().map(|p| p.editor.document())
    }

    /// Metadata of the open project. Part of what the document already brings (also the app
    /// state from the last load) and replaces what this core knows: video, resolution,
    /// matrix, active line, fonts, animations and dates. The rest (workspace,
    /// zoom, review settings…) is set by the UI.
    pub fn project_meta(&self) -> ProjectMeta {
        let Some(project) = self.project.as_ref() else {
            return ProjectMeta::default();
        };
        let doc = project.editor.document();
        let mut meta = read_project_meta(doc);
        meta.app_version = Some(env!("CARGO_PKG_VERSION").to_owned());
        meta.title = Some(doc.title.clone());
        if let Some(id) = self.selection.active {
            meta.active_line = doc.lines.iter().position(|line| line.id == id).or(meta.active_line);
        }

        if let Some(video) = self.video.as_ref() {
            let info = video.info();
            // The path is stored relative to the .ass when the project already has a file.
            let video_path = project.video.as_deref().unwrap_or(&info.path);
            meta.video_file = Some(match project.path.as_deref().and_then(Path::parent) {
                Some(dir) => relative_path(dir, video_path).to_string_lossy().into_owned(),
                None => video_path.to_string_lossy().into_owned(),
            });
            // The media does not declare the colour matrix: it is assumed from the resolution.
            meta.ycbcr_matrix = Some(ColorMatrix::for_frame_height(info.height));
            meta.video_position_ms = Some(self.video_position_ms());
            meta.audio_track = video.active_audio_track().or(meta.audio_track);
        }
        meta
    }

    /// Project data computed on the fly (not stored in the file): name, script resolution,
    /// lines, duration, fonts and video.
    pub fn project_info(&self) -> Option<ProjectInfo> {
        let project = self.project.as_ref()?;
        let doc = project.editor.document();
        let meta = read_project_meta(doc);
        let mut fonts_used: Vec<String> = Vec::new();
        for request in snapcue_platform::fonts::style_fonts(doc) {
            if !fonts_used.contains(&request.family) {
                fonts_used.push(request.family);
            }
        }
        let mut fonts_missing: Vec<String> = Vec::new();
        if let Ok(requests) = snapcue_platform::fonts::missing_fonts(doc) {
            for request in requests {
                if !fonts_missing.contains(&request.family) {
                    fonts_missing.push(request.family);
                }
            }
        }
        let video = self.video.as_ref().map(|video| {
            let info = video.info();
            let seconds = info.duration.0 as f64 / 1_000_000.0;
            VideoSummary {
                path: info.path.clone(),
                size: (info.width, info.height),
                fps: if seconds > 0.0 { info.frames as f64 / seconds } else { 0.0 },
                duration: info.duration,
                audio_tracks: info.audio_tracks.len(),
                hdr: self.hdr_badge(),
            }
        });
        Some(ProjectInfo {
            title: doc.title.clone(),
            path: project.path.clone(),
            script_size: meta.play_res,
            color_matrix: meta.ycbcr_matrix.map(|matrix| matrix.label()),
            lines: doc.lines.len(),
            styles: styles_of(doc).len(),
            script_end: doc.lines.iter().map(|line| line.end).max().unwrap_or_default(),
            fonts_used,
            fonts_missing,
            video,
        })
    }

    /// ASS text to share: only the project header, `PlayRes` and `YCbCr Matrix`,
    /// without paths or app state. Does not change the open document.
    pub fn export_ass(&self) -> Option<String> {
        let project = self.project.as_ref()?;
        let mut document = project.editor.document().clone();
        let meta = ProjectMeta {
            for_export: true,
            ..self.project_meta()
        };
        apply_project_metadata(&mut document, &meta);
        Some(write_ass(&document, true))
    }

    /// Resends the ASS to the video if the document revision changed.
    pub fn sync_subtitles(&mut self) {
        // While another tab's video is still on screen, never send it this document's script.
        if self.opening.is_some() {
            return;
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let key = (project.uid, project.editor.document().revision);
        if self.preview == Some(key) {
            // There is a live preview of an unapplied edit: it is not overwritten.
            return;
        }
        self.preview = None;
        if project.last_synced == Some(key) {
            return;
        }
        project.last_synced = Some(key);
        if let Some(video) = self.video.as_mut() {
            let ass = write_ass(project.editor.document(), false);
            match video.set_subtitles(ass) {
                Ok(()) => video.force_frame(),
                Err(e) => self.status = tf!("vídeo: {e}", e = e),
            }
        }
    }

    /// Shows on the video how `line` would look (the line with the edit not yet applied) without
    /// touching the document or the undo history. Discarded with [`Self::clear_preview`] or
    /// as soon as the document really changes.
    pub fn preview_line(&mut self, line: &SubtitleLine) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let mut document = project.editor.document().clone();
        let Some(target) = document.lines.iter_mut().find(|l| l.id == line.id) else {
            return;
        };
        *target = line.clone();
        let key = (project.uid, document.revision);
        let ass = write_ass(&document, false);
        self.preview = Some(key);
        if let Some(video) = self.video.as_mut() {
            if video.set_subtitles(ass).is_ok() {
                video.force_frame();
            }
        }
    }

    /// Shows `style_line` (`Name,Font,...`, without the `Style:` prefix) on the video
    /// without touching the document or the undo stack. When `retarget_active` is set,
    /// the active line (or the first line) uses that style in the preview only, so a
    /// style that no line names yet is still visible. A paused video redraws the current
    /// frame. Drop it with [`Self::clear_preview`].
    pub fn preview_style(&mut self, style_line: &str, retarget_active: bool) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let name = style_line.split(',').next().unwrap_or("").trim();
        if name.is_empty() {
            return;
        }
        let mut document = project.editor.document().clone();
        if snapcue_editor::upsert_style(&mut document.sections, style_line.to_owned()).is_err() {
            return;
        }
        if retarget_active {
            let id = self
                .selection
                .active
                .or_else(|| document.lines.first().map(|line| line.id));
            if let Some(id) = id {
                if let Some(line) = document.lines.iter_mut().find(|line| line.id == id) {
                    line.style = name.to_owned();
                }
            }
        }
        let key = (project.uid, document.revision);
        let ass = write_ass(&document, false);
        self.preview = Some(key);
        if let Some(video) = self.video.as_mut() {
            if video.set_subtitles(ass).is_ok() {
                video.force_frame();
            }
        }
    }

    /// Removes the live preview and shows the real document again.
    pub fn clear_preview(&mut self) {
        if self.preview.take().is_some() {
            if let Some(project) = self.project.as_mut() {
                project.last_synced = None;
            }
        }
    }

    /// Forces the next [`Self::sync_subtitles`] to resend the document to the video (tests, after touching the video directly).
    pub fn resend_subtitles(&mut self) {
        if let Some(project) = self.project.as_mut() {
            project.last_synced = None;
        }
        self.preview = None;
    }

    /// `true` when the video already has the current text of the open document (nothing pending to send and no
    /// unapplied preview in its place).
    pub fn video_has_current_subtitles(&self) -> bool {
        self.preview.is_none() && self.project.as_ref().is_none_or(|project| project.last_synced == Some(self.doc_key()))
    }

    /// `true` while the video shows an unapplied preview.
    pub fn is_previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Applies a change to the whole document as **a single undo step** (styles, resampling,
    /// effects that add lines…). `false` if nothing changed or there is no document.
    pub fn transform_document(&mut self, description: &str, f: impl FnOnce(&mut Document)) -> bool {
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        self.preview = None;
        project.last_synced = None;
        project.editor.transform(description, f)
    }

    /// Shows several lines with their edit not applied on the video (visual tools over
    /// several selected lines). Like [`Self::preview_line`] but with more than one.
    pub fn preview_lines(&mut self, lines: &[SubtitleLine]) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let mut document = project.editor.document().clone();
        for line in lines {
            if let Some(target) = document.lines.iter_mut().find(|l| l.id == line.id) {
                *target = line.clone();
            }
        }
        let key = (project.uid, document.revision);
        let ass = write_ass(&document, false);
        self.preview = Some(key);
        if let Some(video) = self.video.as_mut() {
            if video.set_subtitles(ass).is_ok() {
                video.force_frame();
            }
        }
    }

    /// Preview of replacing line `id` with `replacement` (effects that generate several lines).
    pub fn preview_replace(&mut self, id: u64, replacement: &[SubtitleLine]) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let mut document = project.editor.document().clone();
        let Some(index) = document.lines.iter().position(|l| l.id == id) else {
            return;
        };
        document.lines.splice(index..=index, replacement.iter().cloned());
        let key = (project.uid, document.revision);
        let ass = write_ass(&document, false);
        self.preview = Some(key);
        if let Some(video) = self.video.as_mut() {
            if video.set_subtitles(ass).is_ok() {
                video.force_frame();
            }
        }
    }

    pub fn update_text(&mut self, id: u64, text: String) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.editor.update_text(id, text) {
            Ok(()) => self.status = t!("Texto actualizado").to_owned(),
            Err(e) => self.status = tf!("texto: {e}", e = e),
        }
    }

    /// Text typed in the edit box: saved in the document with every change (one undo step per stretch of typing).
    pub fn update_text_typing(&mut self, id: u64, text: String) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        if let Err(e) = project.editor.update_text_typing(id, text) {
            self.status = tf!("texto: {e}", e = e);
        }
    }

    /// Closes the current stretch of typing (the box lost focus): the next typing is a new undo step.
    pub fn end_text_typing(&mut self) {
        if let Some(project) = self.project.as_mut() {
            project.editor.end_typing();
        }
    }

    /// Changes the margins (left, right, vertical) of a line.
    pub fn update_margins(&mut self, id: u64, left: &str, right: &str, vertical: &str) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.editor.update_margins(id, left, right, vertical) {
            Ok(()) => self.status = t!("Márgenes actualizados").to_owned(),
            Err(e) => self.status = tf!("márgenes: {e}", e = e),
        }
    }

    /// Changes the text of several lines as a single undo step.
    pub fn update_texts(&mut self, edits: &[(u64, String)]) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.editor.update_texts(edits) {
            Ok(()) => self.status = tf!("Texto actualizado en {count} línea(s)", count = edits.len()),
            Err(e) => self.status = tf!("texto: {e}", e = e),
        }
    }

    pub fn update_times(&mut self, id: u64, start: Time, end: Time) {
        if start.0 < 0 || end.0 < start.0 {
            self.status = t!("Tiempos: el fin debe ser igual o posterior al inicio").to_owned();
            return;
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.editor.update_times(id, start, end) {
            Ok(()) => self.status = t!("Tiempos actualizados").to_owned(),
            Err(e) => self.status = tf!("tiempos: {e}", e = e),
        }
    }

    pub fn update_meta(
        &mut self,
        id: u64,
        style: Option<String>,
        actor: Option<String>,
        effect: Option<String>,
        layer: Option<i32>,
        comment: Option<bool>,
    ) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project
            .editor
            .update_meta(id, style, actor, effect, layer, comment)
        {
            Ok(()) => self.status = t!("Metadatos actualizados").to_owned(),
            Err(e) => self.status = tf!("metadatos: {e}", e = e),
        }
    }

    /// Style, actor, effect, layer or comment on several lines, as one undo step.
    pub fn update_meta_many(
        &mut self,
        ids: &[u64],
        style: Option<String>,
        actor: Option<String>,
        effect: Option<String>,
        layer: Option<i32>,
        comment: Option<bool>,
    ) -> usize {
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        match project
            .editor
            .update_meta_many(ids, style, actor, effect, layer, comment)
        {
            Ok(count) => {
                if count > 0 {
                    self.status = t!("Metadatos actualizados").to_owned();
                }
                count
            }
            Err(e) => {
                self.status = tf!("metadatos: {e}", e = e);
                0
            }
        }
    }

    /// Inserts a 2 s line from the current position and selects it. With a video open and the script in time order,
    /// the line goes where its start time belongs (after the last line that starts at or before it), so it appears
    /// next to the picture it was made for; otherwise right after the active line.
    pub fn insert_line(&mut self) -> Option<u64> {
        let has_video = self.video.is_some();
        let start = self.video.as_ref().map(|v| v.position()).unwrap_or_default();
        let end = Time(start.0 + 2_000_000);
        // The new line inherits the style (and layer, actor, margins, effect) of the
        // active line and is placed right after it; with no selection, after the last line. A fixed
        // «Default» ignored the real style of the script (huge or different text).
        let active = self.selection.active;
        let styles = self.styles();
        let project = self.project.as_mut()?;
        let document = project.editor.document();
        let anchor_index = active
            .and_then(|id| document.lines.iter().position(|l| l.id == id))
            .or_else(|| document.lines.len().checked_sub(1));
        let mut line = SubtitleLine {
            start,
            end,
            ..Default::default()
        };
        match anchor_index.and_then(|i| document.lines.get(i)) {
            Some(template) => {
                line.style = template.style.clone();
                line.layer = template.layer;
                line.actor = template.actor.clone();
                line.margin_l = template.margin_l.clone();
                line.margin_r = template.margin_r.clone();
                line.margin_v = template.margin_v.clone();
                line.effect = template.effect.clone();
            }
            None => {
                // Document without lines: the «Default» style if it exists; otherwise, the first one in the script.
                if !styles.iter().any(|s| s == "Default") {
                    if let Some(first) = styles.first() {
                        line.style = first.clone();
                    }
                }
            }
        }
        let lines = &document.lines;
        let in_time_order = lines.windows(2).all(|pair| pair[0].start <= pair[1].start);
        let index = if has_video && in_time_order && !lines.is_empty() {
            Some(lines.partition_point(|existing| existing.start <= start))
        } else {
            anchor_index.map(|i| i + 1)
        };
        let id = project.editor.insert_line(line, index);
        self.selection.select(id, false);
        self.say(StatusKind::Success, tf!("Línea {id} insertada", id = id));
        Some(id)
    }

    /// Inserts several lines in **a single** undo operation and leaves them
    /// selected (voice transcription and other batches).
    pub fn insert_lines(&mut self, lines: Vec<SubtitleLine>) -> Vec<u64> {
        if lines.is_empty() {
            return Vec::new();
        }
        let Some(project) = self.project.as_mut() else {
            return Vec::new();
        };
        let ids = project.editor.insert_lines(lines);
        self.selection.clear();
        for id in &ids {
            self.selection.select(*id, true);
        }
        self.say(StatusKind::Success, tf!("Insertadas {count} líneas", count = ids.len()));
        ids
    }

    /// Full audio of the opened video in 16 kHz mono (voice transcription).
    fn analysis_audio(&self) -> Result<&AudioBuffer> {
        self.video.as_ref().and_then(|v| v.analysis.as_ref())
            .map(|a| a.buffer()).ok_or_else(|| error(t!("voz: el vídeo no tiene audio analizado")))
    }

    pub fn speech_duration_ms(&self) -> Result<i64> {
        let b = self.analysis_audio()?;
        let frames = b.samples.len() / usize::from(b.channels.max(1));
        Ok(((frames as u128 * 16000 + b.sample_rate as u128 / 2) / b.sample_rate.max(1) as u128 / 16) as i64)
    }

    pub fn speech_range(&self, start_ms:i64, end_ms:i64) -> Result<Vec<f32>> {
        let b = self.analysis_audio()?;
        let channels = b.channels as usize;
        let samples = b.samples.as_slice();
        let index = |ms:i64| {
            let frame = (ms.max(0) as u128 * b.sample_rate as u128 + 500) / 1000;
            (frame * channels as u128).min(samples.len() as u128) as usize
        };
        let range = &samples[index(start_ms)..index(end_ms.max(start_ms))];
        if let Some(output) = snapcue_hwdec::speech::mono_16k(range, b.channels, b.sample_rate) {
            return Ok(output);
        }
        snapcue_ai::whisper::to_mono_16k(range, b.channels, b.sample_rate).map_err(error)
    }

    pub fn audio_mono_16k(&self) -> Result<Vec<f32>> {
        let video = self
            .video
            .as_ref()
            .ok_or_else(|| error(t!("voz: no hay vídeo abierto")))?;
        let analysis = video
            .analysis
            .as_ref()
            .ok_or_else(|| error(t!("voz: el vídeo no tiene audio analizado")))?;
        let buffer = analysis.buffer();
        if let Some(output) = snapcue_hwdec::speech::mono_16k(buffer.samples.as_slice(), buffer.channels, buffer.sample_rate) {
            return Ok(output);
        }
        snapcue_ai::whisper::to_mono_16k(buffer.samples.as_slice(), buffer.channels, buffer.sample_rate)
            .map_err(|e| error(tf!("voz: {e}", e = e)))
    }

    /// Current video position in milliseconds (for «from the position»).
    pub fn video_position_ms(&self) -> i64 {
        self.video
            .as_ref()
            .map(|video| video.position().ms())
            .unwrap_or(0)
    }

    /// Deletes the selected lines.
    ///
    /// The line that takes the place of the deleted block is selected afterwards
    /// (the previous one when the block was at the end). Undo still restores the
    /// deleted lines.
    pub fn remove_selected(&mut self) -> usize {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        if ids.is_empty() {
            return 0;
        }
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        let lines = project.editor.document().lines.as_slice();
        let first = lines.iter().position(|line| ids.contains(&line.id));
        let last = lines.iter().rposition(|line| ids.contains(&line.id));
        let next = last
            .and_then(|index| lines.get(index + 1))
            .or_else(|| first.and_then(|index| index.checked_sub(1)).and_then(|index| lines.get(index)))
            .map(|line| line.id);
        let removed = project.editor.remove_lines(&ids);
        self.selection.clear();
        if let Some(id) = next {
            self.selection.select(id, false);
        }
        self.status = tf!("Eliminadas {removed} líneas", removed = removed);
        removed
    }

    /// Duplicates the selected lines in a single undo step.
    pub fn duplicate_selected(&mut self) -> usize {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        if ids.is_empty() {
            return 0;
        }
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        let new_ids = project.editor.duplicate_lines(&ids);
        if !new_ids.is_empty() {
            self.selection.clear();
            for id in &new_ids {
                self.selection.select(*id, true);
            }
            self.status = tf!("Duplicadas {count} línea(s)", count = new_ids.len());
        }
        new_ids.len()
    }

    /// Cuts the line containing the playhead.
    ///
    /// With video, uses the active line if the playhead falls inside; otherwise, the
    /// first with `start < position < end` sorted by start. Less than
    /// 20 ms from an edge it does not cut. Without video, cuts the active line at the
    /// midpoint (`at_midpoint`). `text_cursor` is the character index
    /// in the text without the initial `{…}` tags; `None` splits by time
    /// or by the ASS line break. Selects the second line. A single
    /// undo step.
    pub fn split_at_playhead(&mut self, text_cursor: Option<usize>) -> SplitOutcome {
        let Some(lines) = self.document().map(|document| document.lines.clone()) else {
            self.say(StatusKind::Warning, t!("No hay un documento abierto"));
            return SplitOutcome::NothingUnderPlayhead;
        };
        let playhead = self.video.as_ref().map(|video| video.position());
        let (id, at, at_midpoint) = match plan_split(&lines, self.selection.active, playhead) {
            SplitPlan::NothingUnderPlayhead => {
                let message = if playhead.is_none() {
                    t!("No hay una línea activa para dividir")
                } else {
                    t!("No hay ningún subtítulo bajo el cabezal")
                };
                self.say(StatusKind::Warning, message);
                return SplitOutcome::NothingUnderPlayhead;
            }
            SplitPlan::TooShort => {
                self.say(StatusKind::Warning, t!("La línea es demasiado corta para dividirla"));
                return SplitOutcome::TooShort;
            }
            SplitPlan::PlayheadAtEdge => {
                self.say(
                    StatusKind::Warning,
                    t!("El cabezal está demasiado cerca del borde"),
                );
                return SplitOutcome::PlayheadAtEdge;
            }
            SplitPlan::Cut { id, at, at_midpoint } => (id, at, at_midpoint),
        };
        let split = self
            .project
            .as_mut()
            .and_then(|project| project.editor.split_line_at(id, at, text_cursor));
        let Some((first_id, second_id)) = split else {
            self.say(StatusKind::Warning, t!("No se pudo dividir la línea"));
            return SplitOutcome::TooShort;
        };
        self.selection.select(second_id, false);
        self.status = tf!("Línea {first_id} dividida en {first_id} y {second_id}", first_id = first_id, second_id = second_id);
        SplitOutcome::Split {
            first_id,
            second_id,
            at,
            at_midpoint,
        }
    }

    /// Splits the line under the playhead (or the active one, at the midpoint, if there is no video).
    pub fn split_active_line(&mut self) -> Option<(u64, u64)> {
        match self.split_at_playhead(None) {
            SplitOutcome::Split { first_id, second_id, .. } => Some((first_id, second_id)),
            _ => None,
        }
    }

    /// Joins 2 or more selected lines with `separator` in a single step.
    pub fn join_selected(&mut self, separator: &str) -> Option<u64> {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        if ids.len() < 2 {
            return None;
        }
        let project = self.project.as_mut()?;
        let kept = project.editor.join_lines(&ids, separator)?;
        self.selection.select(kept, false);
        self.status = tf!("Unidas {count} líneas en la línea {kept}", count = ids.len(), kept = kept);
        Some(kept)
    }

    /// Sorts the document lines by start time.
    pub fn sort_lines_by_start(&mut self) -> bool {
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        project.editor.sort_by_start();
        self.status = t!("Líneas ordenadas por tiempo de inicio").to_owned();
        true
    }

    /// Sorts the document lines by a column (undoable).
    pub fn sort_lines_by(&mut self, key: snapcue_editor::LineSort, descending: bool) -> bool {
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        project.editor.sort_lines_by(key, descending);
        self.status = tf!(
            "Líneas ordenadas por {key} ({order})",
            key = key.label(),
            order = if descending { t!("descendente") } else { t!("ascendente") }
        );
        true
    }

    /// Reorders the document lines according to `ids` (the visible order of the table).
    pub fn apply_visible_order(&mut self, ids: &[u64]) -> bool {
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        project.editor.reorder_lines(ids);
        self.status = t!("Orden de la vista aplicado al documento").to_owned();
        true
    }

    /// Moves the selected lines up/down in the table.
    pub fn move_selected_lines(&mut self, delta: i32) -> usize {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        let moved = project.editor.move_lines(&ids, delta);
        if moved > 0 {
            self.status = tf!(
                "Movidas {moved} línea(s) {direction}",
                moved = moved,
                direction = if delta < 0 { t!("arriba") } else { t!("abajo") }
            );
        }
        moved
    }

    /// Start and end times that leave a line visible exactly on the frame the video shows.
    fn frame_edges(&self) -> (Time, Time) {
        match self.video.as_ref() {
            Some(video) => {
                let number = video.frame_number_at(video.position());
                (video.start_time_for_frame(number), video.end_time_for_frame(number))
            }
            None => (Time(0), Time(0)),
        }
    }

    /// Time to which the video must go to see the first frame of a line starting at `start`.
    pub fn line_start_seek_time(&self, start: Time) -> Time {
        match self.video.as_ref() {
            Some(video) => video.frame_time(video.first_frame_from(start)).unwrap_or(start),
            None => start,
        }
    }

    /// Time of the last frame that shows a line ending at `end`.
    pub fn line_end_seek_time(&self, end: Time) -> Time {
        match self.video.as_ref() {
            Some(video) => video.frame_time(video.last_frame_before(end)).unwrap_or(end),
            None => end,
        }
    }

    /// Sets the start of the selected lines (or the active one) so they appear exactly on the frame
    /// the video shows.
    pub fn snap_start_to_video(&mut self) -> usize {
        let (time, frame_end) = self.frame_edges();
        let ids = self.selected_or_active();
        let mut count = 0usize;
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        for id in ids {
            let Some(line) = project
                .editor
                .document()
                .lines
                .iter()
                .find(|line| line.id == id)
            else {
                continue;
            };
            let end = if line.end.0 <= time.0 { frame_end.max(time) } else { line.end };
            if project.editor.update_times(id, time, end).is_ok() {
                count += 1;
            }
        }
        self.status = tf!("Inicio de {count} línea(s) en {time}", count = count, time = time.ass());
        count
    }

    /// Sets the end of the selected lines (or the active one) so they are visible until the frame the
    /// video shows, included (the end is exclusive: it falls where the next frame starts).
    pub fn snap_end_to_video(&mut self) -> usize {
        let (frame_start, time) = self.frame_edges();
        let ids = self.selected_or_active();
        let mut count = 0usize;
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        for id in ids {
            let Some(line) = project
                .editor
                .document()
                .lines
                .iter()
                .find(|line| line.id == id)
            else {
                continue;
            };
            let start = if line.start.0 >= time.0 { frame_start.min(time) } else { line.start };
            if project.editor.update_times(id, start, time).is_ok() {
                count += 1;
            }
        }
        self.status = tf!("Fin de {count} línea(s) en {time}", count = count, time = time.ass());
        count
    }

    /// Leaves the selected lines visible exactly during the frame the video shows.
    pub fn snap_both_to_video(&mut self) -> usize {
        let (time, frame_end) = self.frame_edges();
        let ids = self.selected_or_active();
        let mut count = 0usize;
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        for id in ids {
            if project.editor.update_times(id, time, frame_end).is_ok() {
                count += 1;
            }
        }
        self.status = tf!("Línea(s) ajustadas al fotograma {time}", time = time.ass());
        count
    }

    /// Same as [`Self::split_at_playhead`], but `before` selects the
    /// first half (`Ctrl+D` by default) and `!before` the second
    /// one (`Ctrl+Shift+D`).
    pub fn split_active_at_video(&mut self, before: bool) -> Option<(u64, u64)> {
        match self.split_at_playhead(None) {
            SplitOutcome::Split { first_id, second_id, .. } => {
                if before {
                    self.selection.select(first_id, false);
                }
                Some((first_id, second_id))
            }
            _ => None,
        }
    }

    /// Selects the previous/next line of the table and jumps to its start.
    pub fn select_adjacent_line(&mut self, forward: bool) -> Option<u64> {
        let document = self.document()?.clone();
        if document.lines.is_empty() {
            return None;
        }
        let current = self
            .selection
            .active
            .and_then(|id| document.lines.iter().position(|line| line.id == id));
        let index = match (current, forward) {
            (Some(index), true) => (index + 1).min(document.lines.len() - 1),
            (Some(index), false) => index.saturating_sub(1),
            (None, true) => 0,
            (None, false) => document.lines.len() - 1,
        };
        let line = document.lines[index].clone();
        self.selection.select(line.id, false);
        let target = self.line_start_seek_time(line.start);
        if let Some(video) = self.video.as_mut() {
            let _ = video.seek(target);
        }
        self.status = tf!("Línea {index} ({index}/{total})", index = index + 1, total = document.lines.len());
        Some(line.id)
    }

    /// Makes line `id` the only selected and active one and puts the video on the first frame that shows it.
    pub fn select_line(&mut self, id: u64) {
        let Some(document) = self.document() else {
            return;
        };
        let Some(line) = document.lines.iter().find(|line| line.id == id) else {
            return;
        };
        let (start, total) = (line.start, document.lines.len());
        let index = document.lines.iter().position(|line| line.id == id).unwrap_or(0);
        self.selection.select(id, false);
        let target = self.line_start_seek_time(start);
        if let Some(video) = self.video.as_mut() {
            let _ = video.seek(target);
        }
        self.status = tf!("Línea {index} ({index}/{total})", index = index + 1, total = total);
    }

    /// Selected lines, or the active one if there is no selection.
    fn selected_or_active(&self) -> Vec<u64> {
        if !self.selection.selected.is_empty() {
            return self.selection.selected.iter().copied().collect();
        }
        self.selection.active.into_iter().collect()
    }

    /// Copies the selected lines to the internal clipboard.
    pub fn copy_selected_lines(&mut self) -> usize {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        let Some(document) = self.document() else {
            return 0;
        };
        let lines: Vec<SubtitleLine> = document
            .lines
            .iter()
            .filter(|line| ids.contains(&line.id))
            .cloned()
            .collect();
        if lines.is_empty() {
            return 0;
        }
        self.status = tf!("Copiadas {count} línea(s)", count = lines.len());
        self.clipboard = lines;
        self.clipboard.len()
    }

    /// The internal clipboard as `Dialogue:` text, ready for the system clipboard.
    pub fn clipboard_text(&self) -> String {
        snapcue_editor::ass::lines_to_text(&self.clipboard)
    }

    /// Replaces the internal clipboard with the `Dialogue:` / `Comment:` lines found in `text` (the system clipboard).
    /// Returns how many were read; the clipboard is left untouched when there are none.
    pub fn load_clipboard_text(&mut self, text: &str) -> usize {
        let lines = snapcue_editor::ass::text_to_lines(text);
        let count = lines.len();
        if count > 0 {
            self.clipboard = lines;
        }
        count
    }

    /// Cuts the selected lines (copy + delete) as one undo step.
    /// Undo and redo restore the selection as well as the lines.
    pub fn cut_selected_lines(&mut self) -> usize {
        let before = self.selection.clone();
        let copied = self.copy_selected_lines();
        if copied == 0 {
            return 0;
        }
        let removed = self.remove_selected();
        if removed > 0 {
            self.remember_selection_undo(before);
        }
        self.status = tf!("Cortadas {copied} línea(s)", copied = copied);
        copied
    }

    /// Pastes the clipboard before the first selected line (or before the active
    /// one; at the end if there is neither). With `over`, replaces the content of
    /// the selected lines keeping their times.
    pub fn paste_lines(&mut self, over: bool) -> usize {
        if self.clipboard.is_empty() {
            self.status = t!("Portapapeles vacío").to_owned();
            return 0;
        }
        let before = self.selection.clone();
        let clipboard = self.clipboard.clone();
        if over {
            let ids = self.selected_or_active();
            if ids.is_empty() {
                self.status = t!("Pegar reemplazando: selecciona líneas destino").to_owned();
                return 0;
            }
            let edits: Vec<(u64, snapcue_editor::PastedContent)> = ids
                .iter()
                .enumerate()
                .filter_map(|(index, id)| {
                    let source = clipboard.get(index).or(clipboard.last())?;
                    Some((
                        *id,
                        snapcue_editor::PastedContent {
                            text: source.text.clone(),
                            style: source.style.clone(),
                            actor: source.actor.clone(),
                            effect: source.effect.clone(),
                        },
                    ))
                })
                .collect();
            let (replaced, grew) = {
                let Some(project) = self.project.as_mut() else {
                    return 0;
                };
                let depth = project.editor.undo_len();
                let replaced = project.editor.paste_over_lines(&edits);
                (replaced, project.editor.undo_len() > depth)
            };
            if grew {
                self.remember_selection_undo(before);
            }
            self.status = tf!("Pegadas (reemplazo) {replaced} línea(s)", replaced = replaced);
            return replaced;
        }
        // Insert before the first selected line (or before the active one; at the end if there is neither).
        let document = self.document().cloned().unwrap_or_default();
        let selected_first = self
            .selection
            .selected
            .iter()
            .filter_map(|id| document.lines.iter().position(|line| line.id == *id))
            .min();
        let active = self
            .selection
            .active
            .and_then(|id| document.lines.iter().position(|line| line.id == id));
        let index = selected_first
            .or(active)
            .unwrap_or(document.lines.len());
        let lines: Vec<SubtitleLine> = clipboard
            .into_iter()
            .map(|mut line| {
                line.id = 0;
                line
            })
            .collect();
        let (inserted, grew) = {
            let Some(project) = self.project.as_mut() else {
                return 0;
            };
            let depth = project.editor.undo_len();
            let inserted = project.editor.insert_lines_at(lines, index);
            (inserted, project.editor.undo_len() > depth)
        };
        self.selection.clear();
        for id in &inserted {
            self.selection.select(*id, true);
        }
        // The first pasted line stays active so the grid scrolls to the block.
        self.selection.active = inserted.first().copied();
        if grew {
            self.remember_selection_undo(before);
        }
        self.status = tf!("Pegadas {count} línea(s)", count = inserted.len());
        inserted.len()
    }

    /// Shifts times (`delta`) in all lines or only in the
    /// selected ones (`selected_only`).
    pub fn shift_times(
        &mut self,
        delta: Time,
        selected_only: bool,
        shift_start: bool,
        shift_end: bool,
    ) -> usize {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        let filter = if selected_only { Some(&ids) } else { None };
        let count = project.editor.shift_times(filter, delta, shift_start, shift_end);
        self.status = tf!("Desplazados los tiempos de {count} línea(s)", count = count);
        count
    }

    /// Applies time changes `(id, start, end)` as a single undo step.
    pub fn apply_time_changes(&mut self, changes: &[(u64, Time, Time)]) -> usize {
        let Some(project) = self.project.as_mut() else {
            return 0;
        };
        project.editor.set_times_many(changes)
    }

    /// Searches for matches according to `query` and selects the lines found.
    pub fn find_and_select(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        selected_only: bool,
    ) -> Result<usize> {
        let only_vec: Option<Vec<u64>> = if selected_only {
            Some(self.selection.selected.iter().copied().collect())
        } else {
            None
        };
        self.find_and_select_in(query, only_vec.as_deref())
    }

    /// Same as [`Self::find_and_select`], with an explicit set of line ids (`None` is the whole document).
    pub fn find_and_select_in(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let lines = self
            .document()
            .ok_or_else(|| error(t!("búsqueda: no hay documento abierto")))?
            .lines
            .clone();
        let matches = snapcue_editor::find_all(&lines, query, only)?;
        self.selection.clear();
        for id in &matches {
            self.selection.select(*id, true);
        }
        self.status = tf!("Búsqueda: {count} coincidencia(s)", count = matches.len());
        Ok(matches.len())
    }

    /// Selects the next or previous match, one line at a time, wrapping at the ends.
    /// The step starts at the active line. A line that is not itself a match moves to the
    /// nearest match after it when `forward` is set, and to the nearest match before it otherwise.
    pub fn select_match_step(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        forward: bool,
    ) -> Result<usize> {
        self.select_match_step_in(query, forward, None)
    }

    /// Like [`Self::select_match_step`], limited to `only` when it is `Some` (the selection scope).
    pub fn select_match_step_in(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        forward: bool,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let lines = self
            .document()
            .ok_or_else(|| error(t!("búsqueda: no hay documento abierto")))?
            .lines
            .clone();
        let matches = snapcue_editor::find_all(&lines, query, only)?;
        if matches.is_empty() {
            self.selection.clear();
            self.status = tf!("Búsqueda: {count} coincidencia(s)", count = 0);
            return Ok(0);
        }
        let index = match_step_index(&lines, &matches, self.selection.active, forward);
        self.selection.select(matches[index], false);
        self.status = tf!(
            "Búsqueda: coincidencia {n} de {total}",
            n = index + 1,
            total = matches.len()
        );
        Ok(1)
    }

    /// Replaces text/metadata according to `query` (first or all) in a single
    /// undo step.
    pub fn replace_in_lines(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        replace_with: &str,
        selected_only: bool,
        replace_all: bool,
    ) -> Result<usize> {
        let ids: BTreeSet<u64> = self.selection.selected.clone();
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("reemplazar: no hay documento abierto")))?;
        let filter = if selected_only { Some(&ids) } else { None };
        let count = project
            .editor
            .replace_in_lines(query, replace_with, filter, replace_all)?;
        self.status = tf!("Reemplazado en {count} línea(s)", count = count);
        Ok(count)
    }

    /// Replaces the first match on the active line only. Lines outside `only` are left alone.
    /// One undo step when the line changes.
    pub fn replace_current_match(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        replace_with: &str,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let Some(id) = self.selection.active else {
            self.status = t!("La línea actual no coincide").to_owned();
            return Ok(0);
        };
        if only.is_some_and(|ids| !ids.contains(&id)) {
            self.status = t!("La línea actual no coincide").to_owned();
            return Ok(0);
        }
        let set = BTreeSet::from([id]);
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("reemplazar: no hay documento abierto")))?;
        let count = project
            .editor
            .replace_in_lines(query, replace_with, Some(&set), false)?;
        if count == 0 {
            self.status = t!("La línea actual no coincide").to_owned();
        } else {
            self.status = tf!("Reemplazado en {count} línea(s)", count = count);
        }
        Ok(count)
    }

    /// Replaces every match in `only` (`None` is the whole document) as one undo step.
    pub fn replace_all_in(
        &mut self,
        query: &snapcue_editor::SearchQuery,
        replace_with: &str,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let set: BTreeSet<u64> = only
            .map(|ids| ids.iter().copied().collect())
            .unwrap_or_default();
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("reemplazar: no hay documento abierto")))?;
        let filter = if only.is_some() { Some(&set) } else { None };
        let count = project
            .editor
            .replace_in_lines(query, replace_with, filter, true)?;
        self.status = tf!("Reemplazado en {count} línea(s)", count = count);
        Ok(count)
    }

    /// Inserts or updates a `[V4+ Styles]` style in the document.
    pub fn upsert_style(&mut self, style_line: String) -> Result<()> {
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("estilos: no hay documento abierto")))?;
        project.editor.upsert_style_entry(style_line)?;
        self.say(StatusKind::Success, t!("Estilo ASS guardado en el documento"));
        Ok(())
    }

    /// `PlayResX`×`PlayResY` resolution of the open document.
    pub fn script_resolution(&self) -> Option<(u32, u32)> {
        self.project.as_ref().map(|p| p.editor.script_resolution())
    }

    /// Resamples the document resolution (`PlayResX`×`PlayResY`) in a
    /// single undo step.
    pub fn resample_resolution(&mut self, target_x: u32, target_y: u32) -> Result<()> {
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("remuestreo: no hay documento abierto")))?;
        project.editor.resample_resolution(target_x, target_y)?;
        self.status = tf!("Resolución remuestreada a {target_x}×{target_y}", target_x = target_x, target_y = target_y);
        Ok(())
    }

    /// Applies the document returned by an Automation 4 macro as a single
    /// undo point (the script's `set_undo_point`) and translates the
    /// selection requested by the script (0-based indices) to identifiers.
    /// Returns `false` if there were no changes.
    pub fn apply_automation(
        &mut self,
        document: Document,
        selection: Option<Vec<usize>>,
        name: &str,
    ) -> Result<bool> {
        let Some(project) = self.project.as_mut() else {
            return Err(error(t!("automatización: no hay documento abierto")));
        };
        let changed = project
            .editor
            .replace_document(document, tf!("Automatización: {name}", name = name));
        if !changed {
            return Ok(false);
        }
        if let Some(indices) = selection {
            let ids: Vec<u64> = {
                let lines = project.editor.document().lines.as_slice();
                indices
                    .iter()
                    .filter_map(|index| lines.get(*index).map(|line| line.id))
                    .collect()
            };
            self.selection.clear();
            for id in ids {
                self.selection.select(id, true);
            }
        }
        Ok(true)
    }

    /// Current selection as 0-based document indices (the one received by the
    /// Automation 4 scripts).
    pub fn selected_indices(&self) -> Vec<usize> {
        let Some(project) = self.project.as_ref() else {
            return Vec::new();
        };
        let lines = project.editor.document().lines.as_slice();
        lines
            .iter()
            .enumerate()
            .filter(|(_, line)| self.selection.selected.contains(&line.id))
            .map(|(index, _)| index)
            .collect()
    }

    pub fn undo(&mut self) -> bool {
        self.apply_history(false)
    }

    pub fn redo(&mut self) -> bool {
        self.apply_history(true)
    }

    fn apply_history(&mut self, redo: bool) -> bool {
        let Some(project) = self.project.as_mut() else {
            return false;
        };
        let editor = &mut project.editor;
        let done = if redo { editor.redo() } else { editor.undo() };
        if !done {
            return false;
        }
        self.preview = None;
        project.last_synced = None;
        let bookmark = if redo { editor.redone_selection() } else { editor.undone_selection() };
        if let Some(bookmark) = bookmark {
            self.restore_selection_bookmark(&bookmark);
        } else if let Some(from) = editor.previous_layout(redo) {
            Self::reconcile_selection(&mut self.selection, from, editor.document());
        }
        self.status = if redo { t!("Rehecho") } else { t!("Deshecho") }.to_owned();
        true
    }

    /// Drops ids that the restored document no longer has.
    fn restore_selection_bookmark(&mut self, bookmark: &GridSelection) {
        let live: BTreeSet<u64> = self
            .document()
            .map(|document| document.lines.iter().map(|line| line.id).collect())
            .unwrap_or_default();
        if live.is_empty() {
            self.selection.clear();
            return;
        }
        self.selection.clear();
        for id in &bookmark.selected {
            if live.contains(id) {
                self.selection.selected.insert(*id);
            }
        }
        if let Some(active) = bookmark.active.filter(|id| live.contains(id)) {
            self.selection.active = Some(active);
            self.selection.selected.insert(active);
        }
        if let Some(anchor) = bookmark.anchor.filter(|id| live.contains(id)) {
            self.selection.anchor = Some(anchor);
        } else {
            self.selection.anchor = self.selection.active;
        }
    }

    /// Records the selection around the undo step that was just committed.
    fn remember_selection_undo(&mut self, before: GridSelection) {
        let after = self.selection.clone();
        if let Some(project) = self.project.as_mut() {
            project.editor.tag_last_undo_selection(before, after);
        }
    }

    /// After undo or redo: removes ids that no longer exist, and if the active
    /// line disappeared it chooses the first one of the undone cut or the nearest
    /// by position. A redone cut leaves the second line active again.
    fn reconcile_selection(selection: &mut GridSelection, from: &Document, to: &Document) {
        if to.lines.is_empty() {
            selection.clear();
            return;
        }
        if let Some((_first, second)) = detect_split(from, to) {
            if to.lines.iter().any(|line| line.id == second) {
                selection.select(second, false);
                return;
            }
        }
        if let Some((first, _second)) = detect_split(to, from) {
            if to.lines.iter().any(|line| line.id == first) {
                selection.select(first, false);
                return;
            }
        }
        let live: BTreeSet<u64> = to.lines.iter().map(|line| line.id).collect();
        selection.selected.retain(|id| live.contains(id));
        if selection.active.is_some_and(|id| !live.contains(&id)) {
            let anchor = selection
                .active
                .and_then(|id| from.lines.iter().find(|line| line.id == id))
                .map(|line| line.start);
            match closest_line(&to.lines, anchor) {
                Some(id) => {
                    selection.active = Some(id);
                    selection.selected.insert(id);
                }
                None => selection.active = None,
            }
        }
        if selection.anchor.is_some_and(|id| !live.contains(&id)) {
            selection.anchor = selection.active.filter(|id| live.contains(id));
        }
    }

    /// `Style:` lines of the document (without the prefix), for the style manager.
    pub fn style_lines(&self) -> Vec<String> {
        self.project
            .as_ref()
            .map(|p| snapcue_editor::style_lines(&p.editor.document().sections))
            .unwrap_or_default()
    }

    /// How many document lines use the style `name`.
    pub fn style_usage(&self, name: &str) -> usize {
        self.document()
            .map(|d| {
                d.lines
                    .iter()
                    .filter(|l| l.style.eq_ignore_ascii_case(name))
                    .count()
            })
            .unwrap_or(0)
    }

    /// Deletes a style from the document (undoable).
    pub fn remove_style(&mut self, name: &str) -> Result<()> {
        let project = self
            .project
            .as_mut()
            .ok_or_else(|| error(t!("estilos: no hay documento abierto")))?;
        project.editor.remove_style_entry(name)?;
        self.say(StatusKind::Success, tf!("Estilo «{name}» eliminado", name = name));
        Ok(())
    }

    /// Available style names of the document.
    pub fn styles(&self) -> Vec<String> {
        self.project
            .as_ref()
            .map(|p| snapcue_editor::style_names(&p.editor.document().sections))
            .unwrap_or_default()
    }

    /// Saves to the current path (ASS or SRT according to the project format).
    pub fn save(&mut self) -> Result<Vec<String>> {
        let meta = self.project_meta();
        let Some(project) = self.project.as_mut() else {
            return Err(error(t!("No hay proyecto que guardar")));
        };
        let path = project
            .path
            .clone()
            .ok_or_else(|| error(t!("El proyecto no tiene ruta: usa «Guardar como»")))?;
        let warnings = write_project(project, &path, &meta)?;
        project.editor.mark_saved();
        let doc = project.editor.document().clone();
        project.autosaver.mark_saved(&doc);
        project.last_autosave_key = Some((project.uid, doc.revision));
        discard_drafts(project, &self.autosave);
        self.say(StatusKind::Success, tf!("Guardado: {path}", path = path.display()));
        Ok(warnings)
    }

    /// Save as (the format is decided by the chosen extension).
    ///
    /// The active path and format are only confirmed if the write succeeds;
    /// if it fails, the project keeps its original destination and format
    /// (REVIEW-003 regression: a failed «Save as» must not change the
    /// active path or the pending state).
    pub fn save_as(&mut self, path: &Path) -> Result<Vec<String>> {
        let Some(project) = self.project.as_mut() else {
            return Err(error(t!("No hay proyecto que guardar")));
        };
        if SubFormat::from_path(path) == SubFormat::Txt {
            // Plain text cannot be opened again (no times): it is a copy, the document keeps its own file.
            let (text, warnings) = write_txt(project.editor.document());
            write_atomic_text(path, &text)?;
            self.say(StatusKind::Success, tf!("Texto exportado: {path}", path = path.display()));
            return Ok(warnings);
        }
        let previous_path = project.path.clone();
        let previous_format = project.format;
        project.path = Some(path.to_path_buf());
        project.format = SubFormat::from_path(path);
        let result = self.save();
        if result.is_err() {
            if let Some(project) = self.project.as_mut() {
                project.path = previous_path;
                project.format = previous_format;
            }
        }
        result
    }

    /// Interval autosave of each modified document with a path, also of parked
    /// tabs. Returns `true` if it wrote any draft.
    ///
    /// The «already written» decision uses `(uid, revision)`. The internal
    /// autosaver only remembers the revision, which repeats between documents: if
    /// the uid changed, it writes even if the number matches.
    /// `true` while some open document has edits its draft does not have yet (an autosave will be due).
    pub fn autosave_pending(&self) -> bool {
        if !self.autosave.enabled {
            return false;
        }
        let pending = |project: &ProjectState| {
            project.editor.is_modified()
                && project.last_autosave_key != Some((project.uid, project.editor.document().revision))
        };
        self.tabs.iter().any(|tab| pending(&tab.project)) || self.project.as_ref().is_some_and(pending)
    }

    pub fn tick_autosave(&mut self) -> bool {
        if !self.autosave.enabled {
            return false;
        }
        let config = self.autosave.clone();
        let mut wrote_any = false;
        for tab in &mut self.tabs {
            match tick_project_autosave(&mut tab.project, &config) {
                Ok(wrote) => wrote_any |= wrote,
                Err(e) => {
                    let title = tab_title(&tab.project);
                    self.status = tf!("autosalvado de «{title}»: {e}", title = title, e = e);
                }
            }
        }
        let Some(project) = self.project.as_mut() else {
            return wrote_any;
        };
        match tick_project_autosave(project, &config) {
            Ok(true) => {
                self.status = t!("Autosalvado del borrador").to_owned();
                true
            }
            Ok(false) => wrote_any,
            Err(e) => {
                self.status = tf!("autosalvado: {e}", e = e);
                wrote_any
            }
        }
    }

    /// Path of the most recent autosave draft than the project, if any.
    pub fn pending_autosave(&self) -> Option<PathBuf> {
        let project = self.project.as_ref()?;
        project.path.as_ref()?;
        newest_draft(project, &self.autosave)
    }

    /// Recovers the autosave draft (left pending save).
    pub fn recover_autosave(&mut self) -> Result<()> {
        let draft = self.pending_autosave();
        let Some(project) = self.project.as_mut() else {
            return Err(error(t!("No hay proyecto")));
        };
        if project.path.is_none() {
            return Err(error(t!("El proyecto no tiene ruta")));
        }
        let draft = draft.ok_or_else(|| error(t!("No hay borrador de autosalvado")))?;
        let doc = snapcue_app::read_draft(&draft)?;
        project.editor = EditorSession::new(doc);
        project.uid = next_project_uid();
        project.last_synced = None;
        let revision = project.editor.document().revision;
        project.autosaver.mark_saved(project.editor.document());
        project.last_autosave_key = Some((project.uid, revision));
        self.preview = None;
        self.selection.clear();
        self.sync_subtitles();
        self.status = t!("Borrador recuperado del autosalvado").to_owned();
        Ok(())
    }

    /// Writes now the draft of every document with unsaved changes (when memory runs low, or before remembering the
    /// session), whatever the interval. Returns how many drafts were written.
    pub fn write_all_drafts(&mut self) -> usize {
        if !self.autosave.enabled {
            return 0;
        }
        let config = self.autosave.clone();
        let mut written = 0;
        for project in self.project.iter_mut().chain(self.tabs.iter_mut().map(|tab| &mut tab.project)) {
            if !project.editor.is_modified() {
                continue;
            }
            let key = (project.uid, project.editor.document().revision);
            if project.last_autosave_key == Some(key) {
                continue;
            }
            let Some(file) = draft_file(project, &config) else {
                continue;
            };
            let doc = project.editor.document().clone();
            if file.autosave(&doc).is_ok() {
                project.autosaver.mark_saved(&doc);
                project.last_autosave_key = Some(key);
                written += 1;
            }
        }
        written
    }

    /// The open tabs in visual order, to reopen them in the next session: each one's file and, if it has unsaved
    /// changes, its newest draft on disk (call [`Self::write_all_drafts`] first to include the very last edits).
    pub fn session_tabs(&self) -> Vec<SessionTab> {
        let config = self.autosave.clone();
        self.projects_in_order()
            .into_iter()
            .map(|(project, active)| SessionTab {
                path: project.path.clone(),
                draft: if project.editor.is_modified() && config.enabled { newest_draft(project, &config) } else { None },
                active,
            })
            .filter(|tab| tab.path.is_some() || tab.draft.is_some())
            .collect()
    }

    /// Reopens the tabs of a previous session, each with its unsaved draft if it has one (the document shows as
    /// modified). An empty untitled document that was the only tab is replaced. Returns one message per tab that could
    /// not be reopened.
    pub fn restore_session(&mut self, tabs: &[SessionTab]) -> Vec<String> {
        let replace_blank = self.tab_count() == 1
            && self.project.as_ref().is_some_and(|p| p.path.is_none() && !p.editor.is_modified() && p.editor.document().lines.is_empty());
        let before = self.tab_count();
        let mut problems = Vec::new();
        let mut active = None;
        for tab in tabs {
            let draft = tab.draft.as_ref().filter(|draft| draft.is_file());
            let opened = match (&tab.path, draft) {
                (Some(path), draft) if path.is_file() => {
                    self.open_subtitles_in_new_tab(path).and_then(|_| match draft {
                        Some(draft) => self.load_draft_into_active(draft),
                        None => Ok(()),
                    })
                }
                (path, Some(draft)) => {
                    self.new_tab();
                    let loaded = self.load_draft_into_active(draft);
                    if loaded.is_ok() {
                        if let Some(project) = self.project.as_mut() {
                            project.path = path.clone();
                            if let Some(path) = path {
                                project.format = SubFormat::from_path(path);
                            }
                        }
                        if path.is_none() {
                            // The draft moves to this document's own name; the old file goes once the new one is on disk.
                            let config = self.autosave.clone();
                            let moved = self.project.as_ref().and_then(|project| {
                                let file = draft_file(project, &config)?;
                                file.autosave(project.editor.document()).ok()
                            });
                            if moved.is_some_and(|new| new != *draft) {
                                let _ = std::fs::remove_file(draft);
                            }
                        }
                    }
                    loaded
                }
                (Some(path), None) => Err(error(tf!("ya no existe: {path}", path = path.display()))),
                (None, None) => continue,
            };
            match opened {
                Ok(()) => {
                    if tab.active {
                        active = Some(self.active_tab());
                    }
                }
                Err(e) => problems.push(e.to_string()),
            }
        }
        if replace_blank && self.tab_count() > before {
            self.close_tab(0, true);
            active = active.map(|index| index.saturating_sub(1));
        }
        if let Some(index) = active {
            self.switch_tab(index);
        }
        problems
    }

    /// Removes the drafts of the open documents that never had a file (closing normally means they were discarded).
    pub fn discard_untitled_drafts(&mut self) {
        let config = self.autosave.clone();
        for project in self.project.iter().chain(self.tabs.iter().map(|tab| &tab.project)) {
            if project.path.is_none() {
                discard_drafts(project, &config);
            }
        }
    }

    /// Replaces the active document's content with a draft; it stays modified until it is saved.
    fn load_draft_into_active(&mut self, draft: &Path) -> Result<()> {
        let doc = snapcue_app::read_draft(draft)?;
        let project = self.project.as_mut().ok_or_else(|| error(t!("No hay proyecto")))?;
        project.editor = EditorSession::new(doc);
        project.uid = next_project_uid();
        project.last_synced = None;
        let revision = project.editor.document().revision;
        project.autosaver.mark_saved(project.editor.document());
        project.last_autosave_key = Some((project.uid, revision));
        self.preview = None;
        self.selection.clear();
        self.sync_subtitles();
        Ok(())
    }

    /// Discards the autosave draft.
    pub fn discard_autosave(&mut self) -> Result<()> {
        let Some(project) = self.project.as_ref() else {
            return Ok(());
        };
        if project.path.is_none() {
            return Ok(());
        }
        discard_drafts(project, &self.autosave);
        self.status = t!("Borrador de autosalvado descartado").to_owned();
        Ok(())
    }

    /// Waveform peaks of the opened video.
    pub fn waveform(&mut self, buckets: usize) -> Option<WaveformPeaks> {
        self.video.as_mut()?.waveform(buckets)
    }

    /// Spectrum (FFT) of the opened video at `time`.
    pub fn spectrum(&mut self, time: Time, fft_size: usize) -> Option<Vec<f32>> {
        self.video.as_mut()?.spectrum(time, fft_size)
    }

    /// Timecode summary of the opened video (for the panel).
    pub fn timecodes_summary(&self) -> Option<TimecodesSummary> {
        self.video.as_ref().map(VideoState::timecodes_summary)
    }

    /// Loads a v1/v2 timecode file and applies it to the opened video
    /// (an override of the index's timecodes). Returns the frames applied.
    pub fn load_timecodes(&mut self, path: &Path) -> Result<usize> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| error(tf!("timecodes: no se pudo leer: {e}", e = e)))?;
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| error(t!("timecodes: no hay vídeo abierto")))?;
        let frames = video.info().frames;
        let timecodes = snapcue_media::parse_timecodes_for_frames(&text, frames)?;
        video.apply_timecodes(timecodes)?;
        Ok(frames)
    }

    /// Restores the original timecodes of the opened file.
    pub fn clear_timecodes(&mut self) {
        if let Some(video) = self.video.as_mut() {
            video.clear_timecodes();
        }
    }

    /// Writes the current timecodes: v2 with the real PTS or v1 CFR with `fps`.
    pub fn export_timecodes(&self, path: &Path, fps: Option<f64>) -> Result<()> {
        self.video
            .as_ref()
            .ok_or_else(|| error(t!("timecodes: no hay vídeo abierto")))?
            .write_timecodes(path, fps)
    }

    /// Jumps to the previous or next keyframe (according to `forward`).
    pub fn go_to_keyframe(&mut self, forward: bool) -> Result<()> {
        let target = {
            let video = self
                .video
                .as_mut()
                .ok_or_else(|| error(t!("keyframes: no hay vídeo abierto")))?;
            let position = video.position();
            if forward {
                video.next_keyframe(position)
            } else {
                video.previous_keyframe(position)
            }
        };
        let time = target.and_then(|number| {
            self.video
                .as_ref()
                .and_then(|video| video.frame_time(number))
        });
        match time {
            Some(time) => {
                let video = self
                    .video
                    .as_mut()
                    .ok_or_else(|| error(t!("keyframes: no hay vídeo abierto")))?;
                video.seek(time)
            }
            None => Err(error(t!("keyframes: no hay otro keyframe en esa dirección"))),
        }
    }

    /// Jumps to the nearest line start or end in that direction (subtitle
    /// boundaries): «Next/Previous boundary».
    pub fn go_to_boundary(&mut self, forward: bool) -> Result<()> {
        let video = self
            .video
            .as_ref()
            .ok_or_else(|| error(t!("límites: no hay vídeo abierto")))?;
        let current = video.frame_number_at(video.position());
        let document = self
            .document()
            .ok_or_else(|| error(t!("límites: no hay subtítulos abiertos")))?;
        // Frames are used: the first one that shows each line and the last one that shows it.
        let mut target: Option<usize> = None;
        for line in &document.lines {
            for frame in [video.first_frame_from(line.start), video.last_frame_before(line.end)] {
                let in_direction = if forward { frame > current } else { frame < current };
                let closer = match target {
                    None => true,
                    Some(best) => {
                        if forward {
                            frame < best
                        } else {
                            frame > best
                        }
                    }
                };
                if in_direction && closer {
                    target = Some(frame);
                }
            }
        }
        let frame = target.ok_or_else(|| error(t!("límites: no hay otro límite en esa dirección")))?;
        let time = video.frame_time(frame).unwrap_or_default();
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| error(t!("límites: no hay vídeo abierto")))?;
        video.seek(time)
    }

    /// Audits the fonts declared in `[V4+ Styles]` against the catalogue of
    /// installed Windows fonts.
    pub fn audit_fonts(&self) -> Result<FontAuditReport> {
        let installed = snapcue_platform::fonts::installed_fonts()?;
        let installed_total = installed.len();
        let Some(doc) = self.document() else {
            return Ok(FontAuditReport {
                entries: Vec::new(),
                missing_count: 0,
                installed_total,
            });
        };
        let requests = snapcue_platform::fonts::style_fonts(doc);
        let mut entries = Vec::with_capacity(requests.len());
        let mut missing_count = 0usize;
        for req in requests {
            let found =
                snapcue_platform::fonts::find_font(&installed, &req.family, req.bold, req.italic);
            if found.is_none() {
                missing_count += 1;
            }
            entries.push(FontAuditEntry {
                family: req.family,
                bold: req.bold,
                italic: req.italic,
                installed_file: found.map(|f| f.file.clone()),
                variant_substituted: found.is_some_and(|f| f.bold != req.bold || f.italic != req.italic),
            });
        }
        Ok(FontAuditReport {
            entries,
            missing_count,
            installed_total,
        })
    }

    /// Copies to `out_dir` the files of the fonts used by the open
    /// document (without duplicates). Returns the list of copied paths.
    pub fn collect_fonts_to(&mut self, out_dir: &Path) -> Result<Vec<PathBuf>> {
        let doc = self
            .document()
            .ok_or_else(|| error(t!("fuentes: no hay documento abierto")))?
            .clone();
        let copied = snapcue_platform::fonts::collect_fonts(&doc, out_dir)?;
        let missing = snapcue_platform::fonts::missing_fonts(&doc)
            .map(|m| m.len())
            .unwrap_or(0);
        self.status = if missing == 0 {
            tf!(
                "Fuentes recolectadas: {count} archivo(s) en {dir}",
                count = copied.len(),
                dir = out_dir.display()
            )
        } else {
            tf!(
                "Fuentes recolectadas: {count} archivo(s) en {dir} ({missing} familia(s) faltante(s))",
                count = copied.len(),
                dir = out_dir.display(),
                missing = missing
            )
        };
        Ok(copied)
    }

    /// Sets the maximum preview width (0 = full size). Applied live and to the following videos.
    pub fn set_preview_width(&mut self, max_width: u32) {
        self.preview_width = max_width;
        if let Some(video) = self.video.as_mut() {
            let _ = video.set_preview_width(max_width);
            video.set_overlay_preview_width(max_width);
        }
    }

    /// Enables or disables the direct player (GPU) and applies it to the opened video.
    pub fn set_direct_video(&mut self, enabled: bool) {
        self.direct_video = enabled;
        let width = self.preview_width;
        if let Some(video) = self.video.as_mut() {
            if enabled {
                video.enable_direct_async(true, width);
            } else {
                video.disable_direct();
            }
        }
    }

    /// Enables or disables HDR → SDR tone mapping (and the source peak when the file does not declare it).
    /// Applied live to the opened video and to those opened later.
    pub fn set_tone_mapping(&mut self, enabled: bool, peak_nits: f32) {
        let peak = if peak_nits.is_finite() && peak_nits > 0.0 { peak_nits } else { 1000.0 };
        self.tone_mapping = (enabled, peak);
        if let Some(video) = self.video.as_mut() {
            let _ = video.set_tone_mapping(enabled, peak);
        }
    }

    /// HDR badge label of the opened video: `None` if it is SDR.
    pub fn hdr_badge(&self) -> Option<&'static str> {
        let video = self.video.as_ref()?;
        if video.info().color.hdr == snapcue_contracts::HdrKind::None {
            None
        } else if self.tone_mapping.0 {
            Some("HDR → SDR")
        } else {
            Some("HDR")
        }
    }

    /// Configures the libass font provider (`Auto`, `DirectWrite` or
    /// `Fontconfig`) and an optional additional directory; if there is an open
    /// video it is applied live without reopening the file.
    pub fn set_font_provider(
        &mut self,
        provider: FontProvider,
        fonts_dir: Option<PathBuf>,
    ) -> Result<()> {
        self.font_provider = provider;
        self.fonts_dir = fonts_dir.clone();
        if let Some(video) = self.video.as_mut() {
            video.set_font_provider(provider, fonts_dir)?;
            if let Some(project) = self.project.as_mut() {
                project.last_synced = None;
            }
            self.sync_subtitles();
        }
        let label = match provider {
            FontProvider::Auto => "Auto (DirectWrite)",
            FontProvider::DirectWrite => "DirectWrite",
            FontProvider::Fontconfig => "Fontconfig",
            FontProvider::CoreText => "CoreText",
        };
        self.status = match &self.fonts_dir {
            Some(dir) => tf!("Proveedor libass: {label} (carpeta: {dir})", label = label, dir = dir.display()),
            None => tf!("Proveedor libass: {label}", label = label),
        };
        Ok(())
    }

    /// Changes the active audio track without blocking the UI: decodes it in the background
    /// and incorporates it when done (the previous one keeps playing meanwhile).
    pub fn begin_select_audio_track(&mut self, track_index: i32) -> Result<()> {
        let video = self
            .video
            .as_ref()
            .ok_or_else(|| error(t!("audio: no hay vídeo abierto")))?;
        let label = video
            .info()
            .audio_tracks
            .iter()
            .find(|t| t.index == track_index)
            .map(|t| t.label.clone())
            .ok_or_else(|| error(tf!("audio: la pista {track_index} no existe en el archivo", track_index = track_index)))?;
        self.begin_audio_load(track_index);
        self.status = tf!("Cargando la pista de audio #{track_index} ({label})…", track_index = track_index, label = label);
        Ok(())
    }

    /// Changes the active audio track of the opened video (synchronous: tests and command line).
    pub fn select_audio_track(&mut self, track_index: i32) -> Result<()> {
        let cache = Self::cache_dir();
        let cancel = Cancellation::default();
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| error(t!("audio: no hay vídeo abierto")))?;
        video.switch_audio_track(track_index, &cache, &cancel)?;
        let label = video
            .info()
            .audio_tracks
            .iter()
            .find(|t| t.index == track_index)
            .map(|t| t.label.clone())
            .unwrap_or_else(|| tf!("pista {track_index}", track_index = track_index));
        self.status = tf!("Pista de audio activa: #{track_index} ({label})", track_index = track_index, label = label);
        Ok(())
    }

    /// Reopens the default audio output device without losing the
    /// current video position.
    pub fn reopen_audio_device(&mut self) -> Result<String> {
        let cache = Self::cache_dir();
        let cancel = Cancellation::default();
        let volume = self.volume;
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| error(t!("audio: no hay vídeo abierto")))?;
        let name = video.reopen_audio_device(volume, &cache, &cancel)?;
        self.status = tf!("Salida de audio reconectada: {name}", name = name);
        Ok(name)
    }
}

/// Tabs: several documents open at once.
///
/// The active document lives in `project` and `selection`, as always. The other tabs are in
/// `tabs` with their own selection. The visual order is that of `tabs` with the active one inserted at
/// position `active_tab`. Switching tabs swaps the active one with the parked one and resends its
/// ASS to the video, which is shared. Undo/redo, preview and autosave go
/// per document.
impl AppCore {
    /// Number of open tabs (0 if there is no document).
    pub fn tab_count(&self) -> usize {
        self.tabs.len() + usize::from(self.project.is_some())
    }

    /// Visual position of the active tab (0 if there is none).
    pub fn active_tab(&self) -> usize {
        if self.project.is_some() {
            self.active_tab
        } else {
            0
        }
    }

    /// Summary of all tabs in visual order, to draw the tab bar.
    pub fn tab_infos(&self) -> Vec<TabInfo> {
        self.projects_in_order()
            .into_iter()
            .enumerate()
            .map(|(index, (project, active))| TabInfo {
                index,
                title: tab_title(project),
                modified: project.editor.is_modified(),
                active,
                path: project.path.clone(),
            })
            .collect()
    }

    /// A copy of the document in the tab at visual position `index` (to take styles or lines from another tab).
    pub fn tab_document(&self, index: usize) -> Option<Document> {
        self.projects_in_order().get(index).map(|(project, _)| project.editor.document().clone())
    }

    /// Visual positions of tabs with unsaved changes (active or parked).
    pub fn modified_tab_indices(&self) -> Vec<usize> {
        self.projects_in_order()
            .iter()
            .enumerate()
            .filter(|(_, (project, _))| project.editor.is_modified())
            .map(|(index, _)| index)
            .collect()
    }

    /// `true` if any tab, active or parked, has unsaved changes. Meant to
    /// confirm before closing the window.
    pub fn any_modified(&self) -> bool {
        self.project
            .iter()
            .chain(self.tabs.iter().map(|tab| &tab.project))
            .any(|project| project.editor.is_modified())
    }

    /// Opens a new empty document in a new tab, at the end, and parks the current one.
    pub fn new_tab(&mut self) {
        self.new_tab_with(|_| {});
    }

    /// Like [`Self::new_tab`], with the initial shape given by `prepare` (same as
    /// [`Self::new_document_with`]).
    pub fn new_tab_with(&mut self, prepare: impl FnOnce(&mut Document)) {
        let (editor, autosaver) = self.blank_session(prepare);
        self.push_tab(make_project(editor, None, SubFormat::Ass, autosaver));
        self.sync_video_with_document();
        self.sync_subtitles();
        self.status = t!("Proyecto nuevo.").to_owned();
    }

    /// Recovery is deliberately opt-in. The resulting tab is a dirty, unsaved
    /// ASS document, so neither Save nor autosave can write back to the input.
    pub fn recover_subtitles_copy(&mut self, path: &Path) -> Result<usize> {
        let source = std::fs::read_to_string(path)?;
        let mut report = match SubFormat::from_path(path) {
            SubFormat::Srt => snapcue_editor::recover_srt(&source),
            SubFormat::Ass => snapcue_editor::recover_ass(&source),
            _ => return Err(error(t!("Formato no admitido"))),
        };
        if report.document.lines.is_empty() {
            return Err(error(t!("No hay diálogos ni bloques recuperables.")));
        }
        let total = report.document.lines.len();
        let repairs = report.notices.len();
        let comments = report.notices.iter().filter(|n| n.code == "quarantined").count();
        report.document.title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut project = make_project(EditorSession::new(report.document), None, SubFormat::Ass,
            AutoSaver::new(AutoSavePolicy::default()));
        project.last_autosave_key = None;
        self.push_tab(project);
        self.sync_video_with_document();
        self.sync_subtitles();
        self.say(if repairs > 0 { StatusKind::Warning } else { StatusKind::Info },
            tf!("Copia sin guardar. {total} filas, {repairs} incidencias. Bloques dañados guardados como comentarios: {comments}.", total = total, repairs = repairs, comments = comments));
        Ok(repairs)
    }

    /// Opens an ASS/SSA or SRT in a new tab, at the end, and parks the current one. If the file is already
    /// open in some tab, switches to it instead of duplicating it. Returns the visual
    /// position of the tab for that file, which becomes active. If the file cannot be read, nothing
    /// changes.
    pub fn open_subtitles_in_new_tab(&mut self, path: &Path) -> Result<usize> {
        if let Some(index) = self.find_tab_by_path(path) {
            self.switch_tab(index);
            self.say(
                StatusKind::Info,
                tf!("Ese archivo ya estaba abierto: {path}", path = path.display()),
            );
            return Ok(index);
        }
        let (doc, format) = read_subtitles_file(path)?;
        let (editor, autosaver) = saved_session(doc);
        self.push_tab(make_project(editor, Some(path.to_path_buf()), format, autosaver));
        let index = self.active_tab();
        self.status = tf!("Subtítulos abiertos: {path}", path = path.display());
        self.apply_ass_hint(path);
        self.fit_srt_to_video();
        self.sync_subtitles();
        Ok(index)
    }

    /// Switches to the tab at visual position `index`. Returns `false` if it does not exist or is already
    /// active. The visual order does not change.
    pub fn switch_tab(&mut self, index: usize) -> bool {
        if index >= self.tab_count() || index == self.active_tab() {
            return false;
        }
        self.embedded_job = None;
        self.end_text_typing();
        let all = self.detach_all();
        self.attach(all, index);
        self.sync_video_with_document();
        self.sync_subtitles();
        true
    }

    /// Moves the tab at visual position `from` to position `to`. The active tab remains
    /// the same. Returns `false` if any position does not exist or they are equal.
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        let count = self.tab_count();
        if from >= count || to >= count || from == to {
            return false;
        }
        let active = self.active_tab();
        let mut all = self.detach_all();
        let moved = all.remove(from);
        all.insert(to, moved);
        let new_active = if active == from {
            to
        } else {
            // Position of the active one after removing `from` and reinserting at `to`.
            let after_removal = if active > from { active - 1 } else { active };
            if after_removal >= to {
                after_removal + 1
            } else {
                after_removal
            }
        };
        self.attach(all, new_active);
        self.sync_subtitles();
        true
    }

    /// Closes the tab at visual position `index`.
    ///
    /// With unsaved changes and `confirmed = false` it closes nothing and returns
    /// [`CloseTab::NeedsConfirmation`]: the UI saves or discards and calls again with
    /// `confirmed = true`. To save a parked tab it must be activated first
    /// ([`Self::switch_tab`]). When closing the active one, its neighbour becomes active (the one on the right, or
    /// the one on the left if it was the last). Closing the only tab leaves `project` as `None`.
    /// The autosave draft already on disk is kept.
    pub fn close_tab(&mut self, index: usize, confirmed: bool) -> CloseTab {
        if index >= self.tab_count() {
            return CloseTab::NoSuchTab;
        }
        let (title, modified) = {
            let (project, _) = self.projects_in_order()[index];
            (tab_title(project), project.editor.is_modified())
        };
        if modified && !confirmed {
            return CloseTab::NeedsConfirmation;
        }
        let active = self.active_tab();
        if index == active {
            self.embedded_job = None;
        }
        let mut all = self.detach_all();
        let closed = all.remove(index);
        if closed.project.path.is_none() {
            // A document without a file that is closed is gone for good: its draft too.
            discard_drafts(&closed.project, &self.autosave);
        }
        drop(closed);
        if all.is_empty() {
            self.attach(all, 0);
            self.prune_parked_videos();
            self.clear_video_subtitles();
            self.say(StatusKind::Info, format!("Pestaña cerrada: {title}"));
            return CloseTab::LastTabClosed;
        }
        let new_active = if index == active {
            index.min(all.len() - 1)
        } else if index < active {
            active - 1
        } else {
            active
        };
        self.attach(all, new_active);
        self.prune_parked_videos();
        self.sync_video_with_document();
        self.sync_subtitles();
        self.say(StatusKind::Info, format!("Pestaña cerrada: {title}"));
        CloseTab::Closed
    }

    /// Documents in visual order, with `true` on the active one.
    pub fn has_project_uid(&self, uid: u64) -> bool {
        self.projects_in_order().iter().any(|(p, _)| p.uid == uid)
    }

    fn projects_in_order(&self) -> Vec<(&ProjectState, bool)> {
        let mut parked = self.tabs.iter().map(|tab| &tab.project);
        let mut out = Vec::with_capacity(self.tab_count());
        for index in 0..self.tab_count() {
            match self.project.as_ref() {
                Some(active) if index == self.active_tab => out.push((active, true)),
                _ => {
                    if let Some(project) = parked.next() {
                        out.push((project, false));
                    }
                }
            }
        }
        out
    }

    /// Visual position of the tab that has `path` open (the same path or the same file).
    fn find_tab_by_path(&self, path: &Path) -> Option<usize> {
        self.projects_in_order()
            .iter()
            .position(|(project, _)| project.path.as_deref().is_some_and(|open| same_file(open, path)))
    }

    /// Takes out all tabs in visual order (including the active one) and leaves the core without an active
    /// document. With [`Self::attach`] one of them is installed again.
    fn detach_all(&mut self) -> Vec<ParkedTab> {
        // Keep just the position on the document even when its whole video is evicted.
        if self.video_is_the_documents()
            && let (Some(project), Some(video)) = (self.project.as_mut(), self.video.as_ref())
            && project.video.is_some()
        {
            project.resume = Some(ResumePoint::Position(video.position()));
        }
        let active = self.project.take().map(|project| ParkedTab {
            project,
            selection: std::mem::take(&mut self.selection),
        });
        let mut parked = std::mem::take(&mut self.tabs).into_iter();
        let mut all: Vec<ParkedTab> = parked.by_ref().take(self.active_tab).collect();
        all.extend(active);
        all.extend(parked);
        all
    }

    /// Installs `all[active]` as the active document (with its selection) and leaves the rest parked in
    /// their order. With an empty list, there is no active document left.
    fn attach(&mut self, mut all: Vec<ParkedTab>, active: usize) {
        self.preview = None;
        if all.is_empty() {
            self.tabs = all;
            self.active_tab = 0;
            self.project = None;
            self.selection = GridSelection::default();
            return;
        }
        let ParkedTab {
            mut project,
            selection,
        } = all.remove(active);
        // The video is shared: the ASS of this tab must be resent even if it has not changed.
        project.last_synced = None;
        self.tabs = all;
        self.active_tab = active;
        self.project = Some(project);
        self.selection = selection;
    }

    /// Parks the active document and puts `project` as the active tab at the end.
    fn push_tab(&mut self, project: ProjectState) {
        self.embedded_job = None;
        self.end_text_typing();
        let mut all = self.detach_all();
        let index = all.len();
        all.push(ParkedTab {
            project,
            selection: GridSelection::default(),
        });
        self.attach(all, index);
    }

    /// Removes the ASS from the video when there is no longer a document to show.
    fn clear_video_subtitles(&mut self) {
        if let Some(video) = self.video.as_mut() {
            if video.set_subtitles(write_ass(&Document::default(), false)).is_ok() {
                video.force_frame();
            }
        }
    }
}

/// New document with its own `uid` and the initial autosave state.
fn make_project(
    editor: EditorSession,
    path: Option<PathBuf>,
    format: SubFormat,
    autosaver: AutoSaver,
) -> ProjectState {
    let uid = next_project_uid();
    let revision = editor.document().revision;
    ProjectState {
        uid,
        editor,
        path,
        format,
        autosaver,
        last_synced: None,
        video: None,
        resume: None,
        last_autosave_key: Some((uid, revision)),
    }
}

/// Session of a document considered saved as is (opened or new, without changes).
fn saved_session(doc: Document) -> (EditorSession, AutoSaver) {
    let mut editor = EditorSession::new(doc);
    editor.mark_saved();
    let mut autosaver = AutoSaver::new(AutoSavePolicy::default());
    autosaver.mark_saved(editor.document());
    (editor, autosaver)
}

/// Reads an ASS/SSA or SRT from disk and converts it into a document (title: name without extension).
fn read_subtitles_file(path: &Path) -> Result<(Document, SubFormat)> {
    let text = std::fs::read_to_string(path)?;
    let format = SubFormat::from_path(path);
    let mut doc = match format {
        SubFormat::Srt => parse_srt(&text)?,
        SubFormat::Vtt => parse_vtt(&text)?,
        SubFormat::Sbv => parse_sbv(&text)?,
        SubFormat::Txt => return Err(error(t!("El texto plano no tiene tiempos: no se puede abrir como subtítulos"))),
        SubFormat::Ass => parse_ass(&text)?,
    };
    doc.title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(t!("Sin título"))
        .to_owned();
    Ok((doc, format))
}

/// Tab title: its file name or «Untitled».
fn tab_title(project: &ProjectState) -> String {
    project
        .path
        .as_deref()
        .and_then(Path::file_name)
        .map_or_else(|| t!("Sin título").to_owned(), |name| name.to_string_lossy().into_owned())
}

/// The two paths are the same file: literally equal or, if both exist, canonically equal.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// Autosave of a document (active or parked). Writes its draft if it changed, if the
/// interval passed or if its uid changed since the last draft. Without a path it does not write. `Ok(true)` if it wrote.
fn tick_project_autosave(project: &mut ProjectState, config: &AutosaveConfig) -> Result<bool> {
    if !project.editor.is_modified() {
        return Ok(false);
    }
    let Some(file) = draft_file(project, config) else {
        return Ok(false);
    };
    let key = (project.uid, project.editor.document().revision);
    if project.last_autosave_key == Some(key) {
        return Ok(false);
    }
    let same_document = project.last_autosave_key.map(|(uid, _)| uid) == Some(project.uid);
    project.autosaver.set_interval(config.interval);
    if project.autosaver.tick(&file, project.editor.document())? {
        project.last_autosave_key = Some(key);
        return Ok(true);
    }
    if same_document {
        return Ok(false);
    }
    let doc = project.editor.document().clone();
    file.autosave(&doc)?;
    project.autosaver.mark_saved(&doc);
    project.last_autosave_key = Some(key);
    Ok(true)
}

fn write_project(project: &ProjectState, path: &Path, meta: &ProjectMeta) -> Result<Vec<String>> {
    match SubFormat::from_path(path) {
        SubFormat::Ass => {
            // Metadata goes to a copy: saving does not add undo steps or change the document.
            let mut document = project.editor.document().clone();
            apply_project_metadata(&mut document, meta);
            FileProjectStore.save(path, &document)?;
            Ok(Vec::new())
        }
        format => {
            let document = project.editor.document();
            let (text, warnings) = match format {
                SubFormat::Vtt => write_vtt(document),
                SubFormat::Sbv => write_sbv(document),
                SubFormat::Txt => write_txt(document),
                _ => write_srt(document),
            };
            write_atomic_text(path, &text)?;
            Ok(warnings)
        }
    }
}

fn write_atomic_text(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
        .map_err(|e| error(format!("no se pudo guardar '{}': {e}", path.display())))?;
    Ok(())
}

/// Index of the match to select. A match that is already active steps off it and wraps.
/// Any other active line moves to the nearest match on the requested side, then wraps.
fn match_step_index(lines: &[SubtitleLine], matches: &[u64], active: Option<u64>, forward: bool) -> usize {
    let line_at = |id: u64| lines.iter().position(|line| line.id == id);
    if let Some(i) = active.and_then(|id| matches.iter().position(|found| *found == id)) {
        return if forward {
            (i + 1) % matches.len()
        } else if i == 0 {
            matches.len() - 1
        } else {
            i - 1
        };
    }
    let Some(pos) = active.and_then(line_at) else {
        return if forward { 0 } else { matches.len() - 1 };
    };
    if forward {
        matches
            .iter()
            .position(|id| line_at(*id).is_some_and(|at| at > pos))
            .unwrap_or(0)
    } else {
        matches
            .iter()
            .rposition(|id| line_at(*id).is_some_and(|at| at < pos))
            .unwrap_or(matches.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_is_dirty_and_keeps_the_original_and_current_tab() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("example.srt");
        let src = "1\nBAD --> bad\nOriginal\n\n2\n00:00:01,200 --> 00:00:03,500\nLine 2";
        std::fs::write(&file, src).unwrap();
        let mut core = AppCore::new();
        core.new_document();
        let id = core.insert_line().unwrap();
        core.update_text(id, "Keep me".into());
        assert_eq!(core.recover_subtitles_copy(&file).unwrap(), 1);
        assert_eq!(core.tab_count(), 2);
        let project = core.project.as_ref().unwrap();
        assert!(project.path.is_none() && project.editor.is_modified());
        assert!(project.editor.document().lines[0].comment);
        assert_eq!(project.editor.document().lines[1].text, "Line 2");
        assert!(core.switch_tab(0));
        assert_eq!(core.document().unwrap().lines[0].text, "Keep me");
        assert_eq!(std::fs::read_to_string(file).unwrap(), src);
    }

    #[test]
    fn a_layer_and_a_picture_are_matched_by_frame_not_by_exact_time() {
        let real: Vec<Time> = (0..5).map(|n| Time(n * 41_708)).collect();
        assert_eq!(layer_frame(&real, Time(41_708)), Some(1), "the frame's own instant");
        assert_eq!(layer_frame(&real, Time(40_000)), Some(0), "1.7 ms before the next frame: still the first one");
        assert_eq!(layer_frame(&real, Time(41_707)), Some(1), "a rounding of one microsecond is the same frame");
        assert_eq!(layer_frame(&real, Time(-5)), Some(0), "before the first frame: the first one");
        assert_eq!(layer_frame(&real, Time(10_000_000)), Some(4), "after the last frame: the last one");
        assert_eq!(layer_frame(&[], Time(7)), None, "no frames");
        assert_eq!(picture_frame(&[], Time(7)), None, "no frames");

        // With an override that moves the timecodes a little, the layer still lands on the real frame.
        let moved: Vec<Time> = real.iter().map(|t| Time(t.0 + 30_000)).collect();
        assert_eq!(layer_frame(&real, moved[2]), Some(2), "the real frame of the moved frame 2");

        // The decoder's PTS and the index's timecode of the same frame differ by a few ms (Matroska files such as the
        // 4K ones that showed no picture: 127.364 s in the index, 127.360 s from the decoder).
        let index: Vec<Time> = (0..6).map(|n| Time(127_364_000 + n * 40_000)).collect();
        for n in 0..6usize {
            let decoder = Time(127_360_000 + n as i64 * 40_000);
            assert_eq!(picture_frame(&index, decoder), Some(n), "the picture of frame {n}");
            assert_eq!(layer_frame(&index, index[n]), Some(n), "the layer of frame {n}");
        }
        assert_eq!(picture_frame(&index, Time(0)), Some(0));
        assert_eq!(picture_frame(&index, Time(999_000_000)), Some(5));
    }
    use std::time::Duration;

    fn core_with_line() -> (AppCore, u64) {
        let mut core = AppCore::new();
        core.new_document();
        let id = core.insert_line().unwrap();
        // Simulates a freshly saved document with one line.
        core.project.as_mut().unwrap().editor.mark_saved();
        (core, id)
    }

    #[test]
    fn find_next_and_previous_step_one_match_and_wrap() {
        let mut core = AppCore::new();
        core.new_document();
        let first = core.insert_line().unwrap();
        core.update_text(first, "alpha cat".into());
        let middle = core.insert_line().unwrap();
        core.update_text(middle, "beta dog".into());
        let last = core.insert_line().unwrap();
        core.update_text(last, "gamma cat".into());
        let query = snapcue_editor::SearchQuery {
            find: "cat".into(),
            field: snapcue_editor::SearchField::Text,
            match_case: false,
            use_regex: false,
            skip_tags: false,
            exact: false,
            whole_word: false,
            ignore_accents: false,
        };
        core.selection.select(first, false);
        assert_eq!(core.select_match_step(&query, true).unwrap(), 1);
        assert_eq!(core.selection.active, Some(last));
        assert_eq!(core.selection.selected.len(), 1);
        assert_eq!(core.select_match_step(&query, true).unwrap(), 1);
        assert_eq!(core.selection.active, Some(first), "the next match wraps");
        assert_eq!(core.select_match_step(&query, false).unwrap(), 1);
        assert_eq!(core.selection.active, Some(last), "the previous match wraps");
        core.selection.select(middle, false);
        assert_eq!(core.select_match_step(&query, true).unwrap(), 1);
        assert_eq!(core.selection.active, Some(last));
        core.selection.select(middle, false);
        assert_eq!(core.select_match_step(&query, false).unwrap(), 1);
        assert_eq!(core.selection.active, Some(first));
        let none = snapcue_editor::SearchQuery { find: "missing".into(), ..query };
        assert_eq!(core.select_match_step(&none, true).unwrap(), 0);
        assert!(core.selection.active.is_none());
    }

    #[test]
    fn edits_undo_redo_and_modified_flag() {
        let (mut core, id) = core_with_line();
        assert!(!core.is_modified(), "recién creado queda guardado");
        core.update_text(id, "uno".to_owned());
        assert!(core.is_modified());
        assert_eq!(core.document().unwrap().lines[0].text, "uno");

        assert!(core.undo(), "deshacer el texto");
        assert_eq!(core.document().unwrap().lines[0].text, "");
        assert!(core.undo(), "deshacer la inserción");
        assert!(core.document().unwrap().lines.is_empty());
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines.len(), 1);
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines[0].text, "uno");
    }

    #[test]
    fn automation_document_is_one_undo_step_and_maps_selection() {
        let (mut core, id) = core_with_line();
        core.update_text(id, "antes".to_owned());

        let mut next = core.document().unwrap().clone();
        next.lines[0].text = "después".to_owned();
        next.lines.push(SubtitleLine {
            id: 500,
            text: "nueva".to_owned(),
            ..SubtitleLine::default()
        });
        assert!(
            core.apply_automation(next.clone(), Some(vec![1]), "macro de prueba")
                .unwrap()
        );
        assert_eq!(core.document().unwrap().lines.len(), 2);
        assert_eq!(core.selected_indices(), vec![1], "selección del guion");

        assert!(core.undo(), "un solo paso de deshacer");
        assert_eq!(core.document().unwrap().lines.len(), 1);
        assert_eq!(core.document().unwrap().lines[0].text, "antes");
        assert!(core.redo());

        // Identical document: there is no new operation.
        let same = core.document().unwrap().clone();
        assert!(
            !core
                .apply_automation(same, None, "macro de prueba")
                .unwrap()
        );
    }

    #[test]
    fn times_and_meta_edit() {
        let (mut core, id) = core_with_line();
        core.update_times(id, Time::from_ms(100), Time::from_ms(900));
        let line = &core.document().unwrap().lines[0];
        assert_eq!(line.start, Time::from_ms(100));
        assert_eq!(line.end, Time::from_ms(900));
        core.update_times(id, Time::from_ms(900), Time::from_ms(100));
        assert_eq!(
            core.document().unwrap().lines[0].start,
            Time::from_ms(100),
            "tiempos inválidos no se aplican"
        );
        core.update_meta(id, Some("Default".into()), Some("Actor".into()), None, Some(3), Some(true));
        let line = &core.document().unwrap().lines[0];
        assert_eq!(line.actor, "Actor");
        assert_eq!(line.layer, 3);
        assert!(line.comment);
    }

    #[test]
    fn save_ass_roundtrip_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let (mut core, id) = core_with_line();
        core.update_text(id, "HOLA SNAPCUE".to_owned());
        core.save_as(&path).unwrap();
        assert!(!core.is_modified());

        let mut reopened = AppCore::new();
        reopened.open_subtitles(&path).unwrap();
        let doc = reopened.document().unwrap();
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "HOLA SNAPCUE");
        assert!(!reopened.is_modified());
    }

    #[test]
    fn save_srt_writes_subrip_and_reports_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.srt");
        let (mut core, id) = core_with_line();
        core.update_text(id, "HOLA".to_owned());
        core.save_as(&path).unwrap();
        assert_eq!(core.project.as_ref().unwrap().format, SubFormat::Srt);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("HOLA"));
        assert!(text.contains("-->"), "formato SRT: {text}");
    }

    /// WebVTT and SBV become the document's file (they open again); plain text is only a copy.
    #[test]
    fn other_formats_save_and_reopen_and_plain_text_is_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, id) = core_with_line();
        core.update_text(id, "{\\i1}HOLA{\\i0}\\Nmundo".to_owned());
        for (name, format) in [("ep.vtt", SubFormat::Vtt), ("ep.sbv", SubFormat::Sbv)] {
            let path = dir.path().join(name);
            core.save_as(&path).unwrap();
            assert_eq!(core.project.as_ref().unwrap().format, format);
            assert!(!core.is_modified());
            let mut reopened = AppCore::new();
            reopened.open_subtitles(&path).unwrap();
            let line = &reopened.document().unwrap().lines[0];
            assert!(line.text.contains("HOLA") && line.text.contains("\\N"), "{name}: {}", line.text);
        }
        core.update_text(id, "otra".to_owned());
        let txt = dir.path().join("ep.txt");
        core.save_as(&txt).unwrap();
        assert_eq!(std::fs::read_to_string(&txt).unwrap(), "otra\n");
        let project = core.project.as_ref().unwrap();
        assert_eq!(project.path.as_deref(), Some(dir.path().join("ep.sbv").as_path()), "the document keeps its file");
        assert!(core.is_modified(), "a text copy does not count as saving the document");
        assert!(AppCore::new().open_subtitles(&txt).is_err());
    }

    /// REVIEW-003 regression (P2): a failed «Save as» does not change the active
    /// path or the project format.
    #[test]
    fn an_extracted_embedded_track_opens_as_an_unsaved_project_with_its_styles() {
        let text = "[Script Info]
PlayResX: 1280
PlayResY: 720

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,40,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hola
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,Adiós
";
        let mut core = AppCore::new();
        assert!(core.subtitles_are_empty(), "sin proyecto no hay nada que perder");
        let (_tx, rx) = mpsc::channel();
        let job = EmbeddedJob { number: 4, label: "Inglés · ASS".to_owned(), mode: EmbeddedMode::Replace, confirmed: false, rx };
        let extracted = crate::mkv::ExtractedSubs {
            text: text.to_owned(),
            codec: crate::mkv::SubCodec::Ass,
            lines: 2,
        };
        core.open_extracted_subtitles(&job, extracted).expect("abre la pista");
        let doc = core.document().expect("hay proyecto");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "Hola");
        assert!(core.project.as_ref().unwrap().path.is_none(), "sin ruta: hay que «Guardar como»");
        assert!(core.selection.active.is_some(), "selecciona la primera línea");
        assert!(!core.subtitles_are_empty(), "ahora sí hay contenido");
    }

    #[test]
    fn failed_save_as_preserves_original_project_target() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.ass");
        let blocked = dir.path().join("inaccessible.ass");
        let (mut core, id) = core_with_line();
        core.update_text(id, "ORIGINAL".to_owned());
        core.save_as(&original).unwrap();
        std::fs::create_dir(&blocked).unwrap();
        assert!(core.save_as(&blocked).is_err());
        let project = core.project.as_ref().unwrap();
        assert_eq!(project.path.as_ref(), Some(&original));
        assert_eq!(project.format, SubFormat::Ass);
        // Normal saving still works on the original path.
        assert!(core.save().is_ok());
        assert!(!core.is_modified());
    }

    #[test]
    fn remove_selected_lines() {
        let (mut core, first) = core_with_line();
        let second = core.insert_line().unwrap();
        core.selection.select(first, false);
        core.selection.toggle(second);
        assert_eq!(core.remove_selected(), 2);
        assert!(core.document().unwrap().lines.is_empty());
    }

    #[test]
    fn deleting_a_line_selects_the_one_that_takes_its_place() {
        let (mut core, first) = core_with_line();
        let second = core.insert_line().unwrap();
        let third = core.insert_line().unwrap();
        let ids = |core: &AppCore| -> Vec<u64> {
            core.document().unwrap().lines.iter().map(|line| line.id).collect()
        };
        assert_eq!(ids(&core), vec![first, second, third]);

        // Middle: the next line is selected.
        core.selection.select(second, false);
        assert_eq!(core.remove_selected(), 1);
        assert_eq!(core.selection.active, Some(third));
        assert_eq!(core.selection.selected.iter().copied().collect::<Vec<_>>(), vec![third]);

        // Last: the previous one is selected.
        core.selection.select(third, false);
        assert_eq!(core.remove_selected(), 1);
        assert_eq!(core.selection.active, Some(first));

        // Several in the middle: the line after the block is selected.
        let more = core.insert_line().unwrap();
        core.insert_line();
        core.insert_line();
        let all = ids(&core);
        let after_block = all[3];
        core.selection.clear();
        for id in &all[1..3] {
            core.selection.select(*id, true);
        }
        assert_eq!(core.remove_selected(), 2);
        assert_eq!(core.selection.active, Some(after_block));
        assert_ne!(core.selection.active, Some(more), "se elige la línea siguiente al bloque");

        // Empty document: no selection, and undo restores the lines.
        core.selection.clear();
        for id in ids(&core) {
            core.selection.select(id, true);
        }
        let removed = core.remove_selected();
        assert!(removed > 0);
        assert!(core.document().unwrap().lines.is_empty());
        assert_eq!(core.selection.active, None);
        assert!(core.selection.selected.is_empty());
        assert!(core.undo());
        assert!(!core.document().unwrap().lines.is_empty());
    }

    #[test]
    fn line_clipboard_cut_copy_paste_and_paste_over() {
        let (mut core, first) = core_with_line();
        core.update_text(first, "uno".to_owned());
        let second = core.insert_line().unwrap();
        core.update_text(second, "dos".to_owned());

        // Copy the first one and paste it before the active one (the second one).
        core.selection.select(first, false);
        assert_eq!(core.copy_selected_lines(), 1);
        core.selection.select(second, false);
        assert_eq!(core.paste_lines(false), 1);
        let texts: Vec<String> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(texts, vec!["uno", "uno", "dos"], "pegado antes de la activa");
        assert_eq!(
            core.selection.active,
            Some(core.document().unwrap().lines[1].id),
            "la primera línea pegada queda activa"
        );

        // Paste replacing: the text of the selected ones becomes that of the
        // clipboard, keeping the times.
        let times: Vec<(i64, i64)> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| (line.start.0, line.end.0))
            .collect();
        core.selection.clear();
        for id in [first, second] {
            core.selection.select(id, true);
        }
        assert_eq!(core.paste_lines(true), 2);
        let document = core.document().unwrap();
        assert_eq!(document.lines[0].text, "uno");
        assert_eq!(document.lines[1].text, "uno");
        assert_eq!(
            (document.lines[0].start.0, document.lines[0].end.0),
            times[0],
            "pegar reemplazando conserva los tiempos"
        );

        // Cut removes the line and leaves the clipboard ready.
        core.selection.select(second, false);
        assert_eq!(core.cut_selected_lines(), 1);
        assert_eq!(core.document().unwrap().lines.len(), 2);
        assert!(core.undo(), "el corte es deshacible");
        assert_eq!(core.document().unwrap().lines.len(), 3);
    }

    #[test]
    fn cut_copy_and_paste_undo_as_one_step_and_restore_the_selection() {
        let (mut core, first) = core_with_line();
        core.update_text(first, "uno".into());
        core.update_meta(first, Some("Dialogo".into()), Some("Ana".into()), Some("fx".into()), None, None);
        let second = core.insert_line().unwrap();
        core.update_text(second, "dos".into());
        let third = core.insert_line().unwrap();
        core.update_text(third, "tres".into());

        // Copy does not push a step and does not throw away redo.
        core.undo();
        assert!(core.project.as_ref().unwrap().editor.can_redo());
        core.selection.select(first, false);
        assert_eq!(core.copy_selected_lines(), 1);
        assert!(core.project.as_ref().unwrap().editor.can_redo(), "copiar no rompe la pila");
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == third).unwrap().text, "tres");

        // Paste of several lines is one step; undo restores the previous selection.
        core.selection.clear();
        core.selection.select(first, false);
        core.selection.select(second, true);
        assert_eq!(core.copy_selected_lines(), 2);
        let depth = core.project.as_ref().unwrap().editor.undo_len();
        core.selection.select(third, false);
        assert_eq!(core.paste_lines(false), 2);
        assert_eq!(core.project.as_ref().unwrap().editor.undo_len(), depth + 1);
        let pasted: Vec<u64> = core.selection.selected.iter().copied().collect();
        assert_eq!(pasted.len(), 2);
        assert!(core.undo());
        assert!(core.selection.selected.contains(&third));
        assert_eq!(core.selection.selected.len(), 1);
        assert_eq!(core.document().unwrap().lines.len(), 3);
        assert!(core.redo());
        assert_eq!(core.selection.selected.len(), 2);
        assert_eq!(core.document().unwrap().lines.len(), 5);
        assert!(core.undo());

        // Paste over several lines is one step and keeps times.
        core.selection.clear();
        core.selection.select(second, false);
        core.selection.select(third, true);
        let times: Vec<(u64, i64, i64)> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| (line.id, line.start.0, line.end.0))
            .collect();
        let depth = core.project.as_ref().unwrap().editor.undo_len();
        assert_eq!(core.paste_lines(true), 2);
        assert_eq!(core.project.as_ref().unwrap().editor.undo_len(), depth + 1);
        let document = core.document().unwrap();
        assert_eq!(document.lines.iter().find(|line| line.id == second).unwrap().text, "uno");
        assert_eq!(document.lines.iter().find(|line| line.id == second).unwrap().style, "Dialogo");
        assert_eq!(document.lines.iter().find(|line| line.id == second).unwrap().actor, "Ana");
        assert_eq!(document.lines.iter().find(|line| line.id == third).unwrap().text, "dos");
        for (id, start, end) in times {
            let line = document.lines.iter().find(|line| line.id == id).unwrap();
            assert_eq!((line.start.0, line.end.0), (start, end));
        }
        assert!(core.undo());
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == second).unwrap().text, "dos");
        assert!(core.selection.selected.contains(&second));
        assert!(core.selection.selected.contains(&third));
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == third).unwrap().text, "dos");

        // Cut of several lines is one step; undo selects them again.
        core.undo();
        core.selection.clear();
        core.selection.select(first, false);
        core.selection.select(second, true);
        let depth = core.project.as_ref().unwrap().editor.undo_len();
        assert_eq!(core.cut_selected_lines(), 2);
        assert_eq!(core.project.as_ref().unwrap().editor.undo_len(), depth + 1);
        assert_eq!(core.document().unwrap().lines.len(), 1);
        assert!(core.undo());
        assert_eq!(core.document().unwrap().lines.len(), 3);
        assert!(core.selection.selected.contains(&first));
        assert!(core.selection.selected.contains(&second));
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == first).unwrap().text, "uno");
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines.len(), 1);
        assert!(!core.selection.selected.contains(&first));
        assert!(core.undo());
    }

    #[test]
    fn snap_and_split_use_the_video_position() {
        let (mut core, id) = core_with_line();
        // Without an open video, the position is 0.
        core.selection.select(id, false);
        assert_eq!(core.snap_start_to_video(), 1);
        assert_eq!(core.document().unwrap().lines[0].start, Time(0));
        assert_eq!(core.snap_end_to_video(), 1);
        assert_eq!(core.document().unwrap().lines[0].end, Time(0));
        // Both at the same time.
        core.update_times(id, Time::from_ms(100), Time::from_ms(900));
        assert_eq!(core.snap_both_to_video(), 1);
        assert_eq!(core.document().unwrap().lines[0].start, Time(0));
        assert_eq!(core.document().unwrap().lines[0].end, Time(0));

        // Split at the video position (0 falls outside the range → halfway).
        core.update_times(id, Time::from_ms(100), Time::from_ms(900));
        let (first, second) = core.split_active_at_video(true).expect("dividir");
        assert_eq!(first, id);
        assert_ne!(first, second);
        assert_eq!(core.document().unwrap().lines.len(), 2);
        assert_eq!(core.document().unwrap().lines[0].end, Time::from_ms(500));
    }

    #[test]
    fn move_selected_lines_reorders_in_one_undo_step() {
        let (mut core, first) = core_with_line();
        core.update_text(first, "A".to_owned());
        let second = core.insert_line().unwrap();
        core.update_text(second, "B".to_owned());
        let third = core.insert_line().unwrap();
        core.update_text(third, "C".to_owned());

        core.selection.select(third, false);
        assert_eq!(core.move_selected_lines(-1), 1);
        let texts: Vec<String> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(texts, vec!["A", "C", "B"]);
        assert_eq!(core.move_selected_lines(-1), 1);
        let texts: Vec<String> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(texts, vec!["C", "A", "B"]);
        // Already at the top: there is no movement and no new operation.
        assert_eq!(core.move_selected_lines(-1), 0);
        assert!(core.undo());
        assert!(core.undo());
        let texts: Vec<String> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(texts, vec!["A", "B", "C"]);
    }

    #[test]
    fn select_adjacent_line_walks_the_document() {
        let (mut core, first) = core_with_line();
        let second = core.insert_line().unwrap();
        let third = core.insert_line().unwrap();
        core.selection.clear();
        assert_eq!(core.select_adjacent_line(true), Some(first));
        assert_eq!(core.select_adjacent_line(true), Some(second));
        assert_eq!(core.select_adjacent_line(true), Some(third));
        assert_eq!(core.select_adjacent_line(true), Some(third), "tope final");
        assert_eq!(core.select_adjacent_line(false), Some(second));
        assert_eq!(core.selection.active, Some(second));
    }

    #[test]
    fn sort_lines_by_start_orders_the_table() {
        let (mut core, first) = core_with_line();
        core.update_times(first, Time::from_ms(5000), Time::from_ms(6000));
        core.update_text(first, "tarde".to_owned());
        let second = core.insert_line().unwrap();
        core.update_times(second, Time::from_ms(1000), Time::from_ms(2000));
        core.update_text(second, "temprano".to_owned());
        assert!(core.sort_lines_by_start());
        let texts: Vec<String> = core
            .document()
            .unwrap()
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(texts, vec!["temprano", "tarde"]);
    }

    #[test]
    fn sort_lines_by_columns_and_apply_a_visible_order() {
        use snapcue_editor::LineSort;
        let (mut core, first) = core_with_line();
        core.update_times(first, Time::from_ms(1000), Time::from_ms(4000));
        core.update_text(first, "b largo".to_owned());
        core.update_meta(first, Some("Zeta".to_owned()), None, None, None, None);
        let second = core.insert_line().unwrap();
        core.update_times(second, Time::from_ms(5000), Time::from_ms(5500));
        core.update_text(second, "a corto".to_owned());
        core.update_meta(second, Some("Alfa".to_owned()), None, None, None, None);
        let texts = |core: &AppCore| -> Vec<String> {
            core.document().unwrap().lines.iter().map(|l| l.text.clone()).collect()
        };
        assert!(core.sort_lines_by(LineSort::Style, false));
        assert_eq!(texts(&core), vec!["a corto", "b largo"]);
        assert!(core.sort_lines_by(LineSort::Duration, true));
        assert_eq!(texts(&core), vec!["b largo", "a corto"]);
        assert!(core.sort_lines_by(LineSort::Text, false));
        assert_eq!(texts(&core), vec!["a corto", "b largo"]);
        // Applying the visible order (ids in the desired order) reorders the document.
        assert!(core.apply_visible_order(&[first, second]));
        assert_eq!(texts(&core), vec!["b largo", "a corto"]);
        assert!(core.undo());
        assert_eq!(texts(&core), vec!["a corto", "b largo"]);
    }

    #[test]
    fn a_new_line_inherits_the_style_of_the_active_line_and_goes_after_it() {
        let (mut core, first) = core_with_line();
        core.update_meta(first, Some("Dialogos".to_owned()), Some("Ana".to_owned()), None, Some(2), None);
        let second = core.insert_line().unwrap();
        let third = core.insert_line().unwrap();
        // Go back to the first and add another: it goes right behind it, not at the end.
        core.selection.select(first, false);
        let inserted = core.insert_line().unwrap();
        let lines = &core.document().unwrap().lines;
        let order: Vec<u64> = lines.iter().map(|l| l.id).collect();
        assert_eq!(order, vec![first, inserted, second, third]);
        let new_line = lines.iter().find(|l| l.id == inserted).unwrap();
        assert_eq!(new_line.style, "Dialogos");
        assert_eq!(new_line.actor, "Ana");
        assert_eq!(new_line.layer, 2);
        // Without a selection it inherits from the last line of the document.
        core.selection.clear();
        let last_style = core.document().unwrap().lines.last().unwrap().style.clone();
        let appended = core.insert_line().unwrap();
        let line = core.document().unwrap().lines.iter().find(|l| l.id == appended).cloned().unwrap();
        assert_eq!(line.style, last_style);
    }

    #[test]
    fn a_real_script_keeps_its_resolution_and_new_lines_use_its_styles() {
        let ass = "\u{feff}[Script Info]\r\nPlayResX: 1920\r\nPlayResY: 1080\r\n\r\n[V4+ Styles]\r\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\r\nStyle: Dialogues,Arial,64,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,3,1,2,20,20,110,1\r\n\r\n[Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\nDialogue: 0,0:00:01.00,0:00:02.00,Dialogues,,0,0,0,,Hola\r\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("real.ass");
        std::fs::write(&path, ass).unwrap();
        let mut core = AppCore::new();
        core.open_subtitles(&path).unwrap();
        assert_eq!(core.script_resolution(), Some((1920, 1080)), "el BOM no pierde PlayRes");
        // No active line and no «Default» style: the new line uses the script style.
        core.selection.clear();
        let id = core.insert_line().unwrap();
        let line = core.document().unwrap().lines.iter().find(|l| l.id == id).cloned().unwrap();
        assert_eq!(line.style, "Dialogues");
    }

    #[test]
    /// With a drafts folder: drafts of files and of documents without a file go there (never next to the file), the
    /// interval is the configured one, saving removes them, and a draft left next to the file by an earlier version is
    /// still offered.
    #[test]
    fn autosave_uses_the_configured_folder_and_interval() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("drafts");
        let path = dir.path().join("ep.ass");
        let (mut core, id) = core_with_line();
        core.autosave = AutosaveConfig { enabled: true, interval: Duration::ZERO, folder: Some(folder.clone()) };
        core.save_as(&path).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        core.update_text(id, "borrador".to_owned());
        assert!(core.tick_autosave());
        assert!(!dir.path().join("ep.ass.autosave").exists(), "nothing next to the file");
        let draft = core.pending_autosave().expect("draft in the folder");
        assert!(draft.starts_with(&folder) && draft.file_name().unwrap().to_string_lossy().starts_with("ep.ass."), "{}", draft.display());
        core.save().unwrap();
        assert!(!draft.exists(), "saving removes the draft");

        // A long interval: the second edit waits.
        core.autosave.interval = Duration::from_secs(3600);
        core.update_text(id, "uno".to_owned());
        assert!(!core.tick_autosave(), "the next draft waits for the interval, counted from the save");
        core.autosave.interval = Duration::ZERO;
        assert!(core.tick_autosave(), "a shorter interval writes it at once");
        core.autosave.enabled = false;
        core.update_text(id, "tres".to_owned());
        assert!(!core.tick_autosave(), "autosave off");

        // A document without a file gets its draft in the folder too.
        core.autosave = AutosaveConfig { enabled: true, interval: Duration::ZERO, folder: Some(folder.clone()) };
        core.new_tab();
        let untitled = core.insert_line().expect("a line in the new document");
        core.update_text(untitled, "sin archivo".to_owned());
        assert!(core.tick_autosave());
        let drafts: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(drafts.iter().any(|name| name.starts_with("untitled-")), "{drafts:?}");

        // A draft next to the file from an earlier version is still found.
        let mut old = AppCore::new();
        old.autosave.folder = Some(folder.clone());
        old.open_subtitles(&path).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        std::fs::write(dir.path().join("ep.ass.autosave"), std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(old.pending_autosave(), Some(dir.path().join("ep.ass.autosave")));
    }

    /// The tabs of a session are reopened with their unsaved drafts: a file shows its newer draft as modified, a
    /// document without a file comes back from its draft, and the active tab is the same.
    #[test]
    fn a_session_reopens_its_tabs_with_their_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("drafts");
        let config = AutosaveConfig { enabled: true, interval: Duration::ZERO, folder: Some(folder.clone()) };
        let path = dir.path().join("ep.ass");
        let (mut core, id) = core_with_line();
        core.autosave = config.clone();
        core.save_as(&path).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        core.update_text(id, "cambio sin guardar".to_owned());
        core.new_tab();
        let untitled = core.insert_line().expect("a line in the new document");
        core.update_text(untitled, "documento sin archivo".to_owned());
        core.switch_tab(0);
        assert_eq!(core.write_all_drafts(), 2);
        let tabs = core.session_tabs();
        assert_eq!(tabs.len(), 2);
        assert!(tabs[0].active && tabs[0].path.as_deref() == Some(path.as_path()) && tabs[0].draft.is_some());
        assert!(tabs[1].path.is_none() && tabs[1].draft.is_some());

        let mut next = AppCore::new();
        next.autosave = config;
        next.new_document();
        let problems = next.restore_session(&tabs);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(next.tab_count(), 2, "the empty start document was replaced");
        assert_eq!(next.active_tab(), 0);
        assert_eq!(next.document().unwrap().lines[0].text, "cambio sin guardar");
        assert!(next.is_modified());
        next.switch_tab(1);
        assert_eq!(next.document().unwrap().lines[0].text, "documento sin archivo");
        assert!(next.project.as_ref().unwrap().path.is_none());

        let missing = vec![SessionTab { path: Some(dir.path().join("gone.ass")), draft: None, active: false }];
        assert_eq!(next.restore_session(&missing).len(), 1, "a file that no longer exists is reported");
    }

    #[test]
    fn autosave_writes_draft_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let (mut core, id) = core_with_line();
        core.update_text(id, "definitivo".to_owned());
        core.save_as(&path).unwrap();

        std::thread::sleep(Duration::from_millis(10));
        core.update_text(id, "borrador".to_owned());
        {
            let project = core.project.as_mut().unwrap();
            project.autosaver = AutoSaver::new(AutoSavePolicy {
                interval: Duration::ZERO,
            });
        }
        assert!(core.tick_autosave(), "escribe el borrador");
        assert!(core.project.as_ref().unwrap().path.as_ref().unwrap().exists());

        let mut recovered = AppCore::new();
        recovered.open_subtitles(&path).unwrap();
        let draft = recovered.pending_autosave().expect("borrador detectado");
        assert!(draft.ends_with("ep.ass.autosave"));
        recovered.recover_autosave().unwrap();
        assert_eq!(recovered.document().unwrap().lines[0].text, "borrador");
        assert!(
            recovered.is_modified(),
            "el borrador recuperado queda pendiente de guardar"
        );
        recovered.discard_autosave().unwrap();
        assert!(recovered.pending_autosave().is_none());
    }

    #[test]
    fn split_at_playhead_cuts_inside_edge_outside_cursor_tags_and_newline() {
        let (mut core, id) = core_with_line();
        core.update_times(id, Time::from_ms(1_000), Time::from_ms(3_000));
        core.update_text(id, "{\\i1}Hola mundo".into());
        core.update_meta(
            id,
            Some("Dialogo".into()),
            Some("Ana".into()),
            Some("fx".into()),
            Some(4),
            None,
        );
        core.selection.select(id, false);
        let before = core.document().unwrap().lines.clone();

        // Without video: midpoint of the active one, and the cursor splits the text.
        match core.split_at_playhead(Some(4)) {
            SplitOutcome::Split {
                first_id,
                second_id,
                at,
                at_midpoint,
            } => {
                assert!(at_midpoint);
                assert_eq!(at, Time::from_ms(2_000));
                assert_eq!(first_id, id);
                assert_eq!(core.selection.active, Some(second_id));
                let lines = &core.document().unwrap().lines;
                assert_eq!(lines[0].text, "{\\i1}Hola");
                assert_eq!(lines[1].text, "{\\i1} mundo");
                assert_eq!(lines[0].end, at);
                assert_eq!(lines[1].start, at);
                assert_eq!(lines[1].style, "Dialogo");
                assert_eq!(lines[1].actor, "Ana");
                assert_eq!(lines[1].effect, "fx");
                assert_eq!(lines[1].layer, 4);
            }
            other => panic!("se esperaba un corte: {other:?}"),
        }
        assert!(core.undo());
        assert_eq!(core.document().unwrap().lines, before, "deshacer restaura el corte");
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines[0].text, "{\\i1}Hola");
        assert_eq!(core.document().unwrap().lines[1].text, "{\\i1} mundo");
        assert!(core.undo());

        // ASS line break, without cursor: natural separator and active tag.
        core.update_text(id, "{\\i1}Hola mundo\\Nsegunda parte".into());
        match core.split_at_playhead(None) {
            SplitOutcome::Split { at_midpoint, .. } => {
                assert!(at_midpoint);
                let lines = &core.document().unwrap().lines;
                assert_eq!(lines[0].text, "{\\i1}Hola mundo");
                assert_eq!(lines[1].text, "{\\i1}segunda parte");
            }
            other => panic!("se esperaba el salto: {other:?}"),
        }
        let jumped = core.document().unwrap().lines.clone();
        assert!(core.undo());
        assert!(core.redo());
        assert_eq!(core.document().unwrap().lines, jumped);
        assert!(core.undo());

        // With a cursor the break does not rule.
        core.update_text(id, "{\\i1}Hola\\Nmundo".into());
        match core.split_at_playhead(Some(2)) {
            SplitOutcome::Split { .. } => {
                let lines = &core.document().unwrap().lines;
                assert_eq!(lines[0].text, "{\\i1}Ho");
                assert_eq!(lines[1].text, "{\\i1}la\\Nmundo");
            }
            other => panic!("se esperaba el cursor: {other:?}"),
        }
        assert!(core.undo());

        // Too short, and the (simulated) playhead on the edge, inside and outside.
        core.update_times(id, Time::from_ms(0), Time::from_ms(30));
        assert!(matches!(core.split_at_playhead(None), SplitOutcome::TooShort));
        assert_eq!(core.document().unwrap().lines.len(), 1);

        let lines = core.document().unwrap().lines.clone();
        assert!(matches!(
            plan_split(&lines, Some(id), Some(Time::from_ms(10))),
            SplitPlan::TooShort
        ));
        core.update_times(id, Time::from_ms(0), Time::from_ms(1_000));
        let lines = core.document().unwrap().lines.clone();
        assert!(matches!(
            plan_split(&lines, Some(id), Some(Time::from_ms(10))),
            SplitPlan::PlayheadAtEdge
        ));
        assert!(matches!(
            plan_split(&lines, Some(id), Some(Time::from_ms(20))),
            SplitPlan::Cut { at_midpoint: false, .. }
        ));
        assert!(matches!(
            plan_split(&lines, Some(id), Some(Time::from_ms(1_500))),
            SplitPlan::NothingUnderPlayhead
        ));
        // The active one wins even if another starts earlier; if it does not contain it, the start rules.
        let other = core.insert_line().unwrap();
        core.update_times(id, Time::from_ms(0), Time::from_ms(2_000));
        core.update_times(other, Time::from_ms(0), Time::from_ms(2_000));
        core.selection.select(other, false);
        let lines = core.document().unwrap().lines.clone();
        match plan_split(&lines, Some(other), Some(Time::from_ms(500))) {
            SplitPlan::Cut { id: chosen, .. } => assert_eq!(chosen, other),
            other => panic!("debía elegir la activa: {other:?}"),
        }
        core.update_times(other, Time::from_ms(3_000), Time::from_ms(4_000));
        let lines = core.document().unwrap().lines.clone();
        match plan_split(&lines, Some(other), Some(Time::from_ms(500))) {
            SplitPlan::Cut { id: chosen, .. } => assert_eq!(chosen, id),
            other => panic!("debía elegir la que contiene el cabezal: {other:?}"),
        }
    }

    #[test]
    fn split_at_playhead_follows_the_open_video() {
        let dir = tempfile::tempdir().unwrap();
        let avi = dir.path().join("clip.avi");
        snapcue_media::fixtures::write_avi(&avi, 16, 16, 25, 25, 1, 8_000, 8_000).unwrap();
        let mut core = AppCore::new();
        core.open_video(&avi).expect("vídeo de prueba");
        core.new_document();
        let id = core.insert_line().unwrap();
        core.update_times(id, Time::from_ms(0), Time::from_ms(1_000));
        core.update_text(id, "ABCDEFGH".into());
        core.selection.select(id, false);
        core.video.as_mut().unwrap().seek(Time::from_ms(250)).unwrap();
        match core.split_at_playhead(None) {
            SplitOutcome::Split { first_id, second_id, at, at_midpoint } => {
                assert!(!at_midpoint);
                assert_eq!(at, Time::from_ms(250));
                assert_eq!(first_id, id);
                assert_eq!(core.selection.active, Some(second_id));
                let lines = &core.document().unwrap().lines;
                assert_eq!(lines[0].end, Time::from_ms(250));
                assert_eq!(lines[1].start, Time::from_ms(250));
                assert_eq!(lines[0].text, "AB");
                assert_eq!(lines[1].text, "CDEFGH");
            }
            other => panic!("el cabezal debía cortar: {other:?}"),
        }
        let split = core.document().unwrap().lines.clone();
        let second = core.selection.active;
        assert!(core.undo());
        assert_eq!(core.selection.active, Some(id), "deshacer vuelve a la línea original");
        assert!(core.selection.selected.contains(&id));
        assert!(!core.selection.selected.contains(&second.unwrap()));
        assert!(core.redo());
        assert_eq!(core.selection.active, second, "rehacer vuelve a la segunda");
        assert_eq!(core.document().unwrap().lines, split);
        core.video.as_mut().unwrap().seek(Time::from_ms(10)).unwrap();
        // The split line no longer covers 10 ms the same way: a long line is left.
        assert!(core.undo());
        core.video.as_mut().unwrap().seek(Time::from_ms(10)).unwrap();
        assert!(matches!(core.split_at_playhead(None), SplitOutcome::PlayheadAtEdge));
        core.video.as_mut().unwrap().seek(Time::from_ms(900)).unwrap();
        core.update_times(id, Time::from_ms(0), Time::from_ms(200));
        assert!(matches!(
            core.split_at_playhead(None),
            SplitOutcome::NothingUnderPlayhead
        ));
    }

    #[test]
    fn undo_and_redo_reconcile_selection_preview_and_resync() {
        let (mut core, first) = core_with_line();
        core.update_text(first, "uno".into());
        let second = core.insert_line().unwrap();
        core.update_text(second, "dos".into());
        core.selection.select(first, false);
        core.selection.select(second, true);
        assert!(core.undo(), "deshacer el texto de la segunda");
        // The id still exists: the multiple selection is preserved.
        assert!(core.selection.selected.contains(&first));
        assert!(core.selection.selected.contains(&second));
        assert!(core.undo(), "deshacer la inserción de la segunda");
        assert!(core.document().unwrap().lines.iter().all(|line| line.id != second));
        assert!(core.selection.selected.contains(&first));
        assert!(!core.selection.selected.contains(&second));
        assert_eq!(core.selection.active, Some(first));

        let third = core.insert_line().unwrap();
        core.selection.select(first, false);
        core.selection.select(third, true);
        core.selection.selected.insert(999_999);
        core.selection.active = Some(999_999);
        assert!(core.undo());
        assert!(!core.selection.selected.contains(&999_999));
        assert_ne!(core.selection.active, Some(999_999));
        let active = core.selection.active.expect("hay una línea cercana");
        assert!(core.document().unwrap().lines.iter().any(|line| line.id == active));

        // Delete with multiple selection and undo: no orphan ids remain.
        let ids: Vec<u64> = core.document().unwrap().lines.iter().map(|line| line.id).collect();
        core.selection.clear();
        for id in &ids {
            core.selection.select(*id, true);
        }
        assert_eq!(core.remove_selected(), ids.len());
        assert!(core.selection.selected.is_empty());
        assert!(core.undo());
        assert_eq!(core.document().unwrap().lines.len(), ids.len());
        assert!(
            core.selection.selected.iter().all(|id| core.document().unwrap().lines.iter().any(|line| line.id == *id)),
            "la selección no conserva ids que no existen"
        );

        // Preview and resend: undo clears both.
        let id = core.document().unwrap().lines[0].id;
        core.update_text(id, "editado".into());
        core.sync_subtitles();
        let key = core.doc_key();
        assert_eq!(core.project.as_ref().unwrap().last_synced, Some(key));
        let mut preview = core.document().unwrap().lines[0].clone();
        preview.text = "previa".into();
        core.preview_line(&preview);
        assert!(core.is_previewing());
        assert!(core.undo());
        assert!(!core.is_previewing());
        assert!(core.project.as_ref().unwrap().last_synced.is_none());
        let restored = core.doc_key();
        core.sync_subtitles();
        assert_eq!(core.project.as_ref().unwrap().last_synced, Some(restored));

        assert!(core.undo());
        assert!(core.document().unwrap().lines.is_empty() || core.selection.active.is_some() || core.selection.selected.is_empty());
        // Empty it completely.
        while core.document().unwrap().lines.iter().next().is_some() && core.undo() {}
        if core.document().unwrap().lines.is_empty() {
            assert!(core.selection.active.is_none());
            assert!(core.selection.selected.is_empty());
        }
    }

    #[test]
    fn preview_style_leaves_the_document_and_the_undo_stack_alone() {
        let (mut core, id) = core_with_line();
        let before = core.style_lines();
        let undo = core.project.as_ref().unwrap().editor.undo_len();
        let text = core.document().unwrap().lines[0].text.clone();
        let style = core.document().unwrap().lines[0].style.clone();
        let ids: Vec<u64> = core.document().unwrap().lines.iter().map(|line| line.id).collect();
        let mut fields: Vec<String> = before[0].split(',').map(str::to_owned).collect();
        fields[2] = "96".to_owned();
        fields[16] = "7".to_owned();
        core.preview_style(&fields.join(","), false);
        assert!(core.is_previewing(), "the video is showing the draft style");
        assert_eq!(core.style_lines(), before);
        assert_eq!(core.project.as_ref().unwrap().editor.undo_len(), undo);
        assert_eq!(core.document().unwrap().lines[0].text, text);
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == id).unwrap().style, style);
        assert_eq!(
            core.document().unwrap().lines.iter().map(|line| line.id).collect::<Vec<_>>(),
            ids,
            "a style preview does not reorder the document"
        );
        core.clear_preview();
        assert!(!core.is_previewing());

        core.preview_style(
            "PreviewOnly,Arial,80,&H000000FF,&H000000FF,&H00FFFFFF,&H80000000,0,0,0,0,100,100,0,0,1,6,3,2,20,20,30,1",
            true,
        );
        assert!(core.is_previewing());
        assert!(!core.styles().iter().any(|name| name == "PreviewOnly"));
        assert_eq!(core.document().unwrap().lines.iter().find(|line| line.id == id).unwrap().style, style);
        assert_eq!(core.project.as_ref().unwrap().editor.undo_len(), undo);
        core.clear_preview();
        assert!(!core.is_previewing());
    }

    #[test]
    fn doc_key_changes_when_another_document_reuses_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let first_path = dir.path().join("uno.ass");
        let second_path = dir.path().join("dos.ass");
        let mut core = AppCore::new();
        assert_eq!(core.doc_key(), (0, 0));
        core.new_document();
        let fresh = core.doc_key();
        assert_ne!(fresh.0, 0);
        core.new_document();
        let again = core.doc_key();
        assert_eq!(fresh.1, again.1, "un documento nuevo repite la revisión");
        assert_ne!(fresh.0, again.0);
        core.save_as(&first_path).unwrap();
        core.new_document();
        core.save_as(&second_path).unwrap();
        core.open_subtitles(&first_path).unwrap();
        let opened = core.doc_key();
        core.open_subtitles(&second_path).unwrap();
        let reopened = core.doc_key();
        assert_eq!(opened.1, reopened.1);
        assert_ne!(opened, reopened);

        // Autosave does not skip a different document with the same revision.
        let (mut core, id) = core_with_line();
        let path = dir.path().join("ep.ass");
        core.update_text(id, "borrador".into());
        core.save_as(&path).unwrap();
        core.update_text(id, "cambio".into());
        {
            let project = core.project.as_mut().unwrap();
            project.autosaver = AutoSaver::new(AutoSavePolicy { interval: Duration::ZERO });
        }
        assert!(core.tick_autosave());
        let key = core.doc_key();
        assert_eq!(core.project.as_ref().unwrap().last_autosave_key, Some(key));
        assert!(!core.tick_autosave(), "la misma clave no se reescribe");
        core.project.as_mut().unwrap().uid = next_project_uid();
        assert_ne!(core.doc_key().0, key.0);
        assert_eq!(core.doc_key().1, key.1, "la revisión no cambió");
        assert!(core.tick_autosave(), "otro uid con la misma revisión sí se guarda");
        assert_eq!(core.project.as_ref().unwrap().last_autosave_key, Some(core.doc_key()));
    }

    /// Creates a saved ASS with a `text` line and returns its path.
    fn ass_file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        let mut core = AppCore::new();
        core.new_document();
        let id = core.insert_line().unwrap();
        core.update_text(id, text.to_owned());
        core.save_as(&path).unwrap();
        path
    }

    /// Texts of the lines of the active document.
    fn texts_of_active(core: &AppCore) -> Vec<String> {
        core.document().unwrap().lines.iter().map(|line| line.text.clone()).collect()
    }

    /// Tab titles in visual order.
    fn titles(core: &AppCore) -> Vec<String> {
        core.tab_infos().into_iter().map(|tab| tab.title).collect()
    }

    #[test]
    fn con_una_sola_pestana_nuevo_y_abrir_reemplazan_el_documento() {
        let mut core = AppCore::new();
        assert_eq!(core.tab_count(), 0);
        core.new_document();
        core.new_document();
        assert_eq!(core.tab_count(), 1, "reemplaza, no añade pestañas");
        assert_eq!(core.active_tab(), 0);
        assert!(!core.switch_tab(0), "ya es la activa");
        assert!(!core.switch_tab(1), "no existe");
    }

    #[test]
    fn tres_pestanas_conservan_texto_y_seleccion_por_pestana() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::new();
        core.new_document();
        let a1 = core.insert_line().unwrap();
        core.update_text(a1, "a1".to_owned());
        let a2 = core.insert_line().unwrap();
        core.update_text(a2, "a2".to_owned());
        core.selection.select(a1, false);
        core.save_as(&dir.path().join("a.ass")).unwrap();

        core.new_tab();
        let b1 = core.insert_line().unwrap();
        core.update_text(b1, "b1".to_owned());
        core.selection.select(b1, false);

        core.new_tab();
        let c1 = core.insert_line().unwrap();
        core.update_text(c1, "c1".to_owned());
        assert_eq!(core.tab_count(), 3);
        assert_eq!(core.active_tab(), 2);

        assert!(core.switch_tab(0));
        assert_eq!(texts_of_active(&core), ["a1", "a2"]);
        assert_eq!(core.selection.active, Some(a1), "la selección de la pestaña 0 vuelve");
        core.update_text(a2, "a2 editada".to_owned());
        core.selection.select(a2, false);

        assert!(core.switch_tab(1));
        assert_eq!(texts_of_active(&core), ["b1"]);
        assert_eq!(core.selection.active, Some(b1));
        assert!(core.is_modified(), "la pestaña 1 tiene su propia edición");

        assert!(core.switch_tab(0));
        assert_eq!(texts_of_active(&core), ["a1", "a2 editada"], "el texto editado se conserva");
        assert_eq!(core.selection.active, Some(a2), "la selección también");
        assert!(core.is_modified());
        let modified: Vec<bool> = core.tab_infos().iter().map(|tab| tab.modified).collect();
        assert_eq!(modified, vec![true, true, true], "cada pestaña lleva su propia edición");
        assert!(core.tab_infos()[0].active);

        assert!(core.switch_tab(2));
        assert_eq!(texts_of_active(&core), ["c1"]);
        assert_eq!(core.active_tab(), 2);
    }

    #[test]
    fn cerrar_una_pestana_modificada_pide_confirmacion() {
        let dir = tempfile::tempdir().unwrap();
        let path = ass_file(dir.path(), "a.ass", "guardada");
        let mut core = AppCore::new();
        core.open_subtitles(&path).unwrap();
        let id = core.document().unwrap().lines[0].id;
        core.update_text(id, "sin guardar".to_owned());
        core.new_tab();
        assert_eq!(core.modified_tab_indices(), vec![0]);
        assert!(core.any_modified());

        assert_eq!(core.close_tab(0, false), CloseTab::NeedsConfirmation, "aparcada y modificada");
        assert_eq!(core.tab_count(), 2, "no se cerró nada");

        assert!(core.switch_tab(0));
        assert_eq!(core.close_tab(0, false), CloseTab::NeedsConfirmation, "activa y modificada");
        assert_eq!(core.tab_count(), 2);
        assert_eq!(core.close_tab(0, true), CloseTab::Closed);
        assert_eq!(core.tab_count(), 1);
        assert!(!core.any_modified(), "la modificada ya no está");
        assert!(texts_of_active(&core).is_empty(), "queda la pestaña nueva");
    }

    #[test]
    fn cerrar_la_ultima_pestana_deja_sin_documento() {
        let mut core = AppCore::new();
        assert_eq!(core.close_tab(0, false), CloseTab::NoSuchTab);
        core.new_document();
        assert_eq!(core.close_tab(1, true), CloseTab::NoSuchTab);
        assert_eq!(core.close_tab(0, false), CloseTab::LastTabClosed);
        assert!(!core.has_project());
        assert_eq!(core.tab_count(), 0);
        assert_eq!(core.active_tab(), 0);
        assert!(core.tab_infos().is_empty());
        assert!(!core.any_modified());
        core.new_tab();
        assert_eq!(core.tab_count(), 1, "se puede volver a empezar");
    }

    #[test]
    fn cerrar_la_activa_activa_la_vecina_y_cerrar_otra_conserva_la_activa() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::new();
        for name in ["a.ass", "b.ass", "c.ass"] {
            let path = ass_file(dir.path(), name, name);
            core.open_subtitles_in_new_tab(&path).unwrap();
        }
        assert_eq!(titles(&core), ["a.ass", "b.ass", "c.ass"]);
        assert_eq!(core.active_tab(), 2);

        assert!(core.switch_tab(1));
        assert_eq!(core.close_tab(1, false), CloseTab::Closed);
        assert_eq!(titles(&core), ["a.ass", "c.ass"]);
        assert_eq!(texts_of_active(&core), ["c.ass"], "la vecina de la derecha queda activa");

        assert_eq!(core.close_tab(1, false), CloseTab::Closed, "era la última: pasa la de la izquierda");
        assert_eq!(texts_of_active(&core), ["a.ass"]);

        core.open_subtitles_in_new_tab(&dir.path().join("b.ass")).unwrap();
        assert_eq!(core.active_tab(), 1);
        assert_eq!(core.close_tab(0, false), CloseTab::Closed, "cerrar una aparcada");
        assert_eq!(titles(&core), ["b.ass"]);
        assert_eq!(core.active_tab(), 0);
        assert_eq!(texts_of_active(&core), ["b.ass"], "la activa no cambia");
    }

    #[test]
    fn no_duplica_un_archivo_ya_abierto() {
        let dir = tempfile::tempdir().unwrap();
        let a = ass_file(dir.path(), "a.ass", "uno");
        let b = ass_file(dir.path(), "b.ass", "dos");
        let mut core = AppCore::new();
        assert_eq!(core.open_subtitles_in_new_tab(&a).unwrap(), 0);
        assert_eq!(core.tab_count(), 1);

        core.new_tab();
        assert_eq!(core.open_subtitles_in_new_tab(&a).unwrap(), 0);
        assert_eq!(core.tab_count(), 2, "no duplica");
        assert_eq!(core.active_tab(), 0, "cambia a la pestaña que ya tenía el archivo");
        assert_eq!(texts_of_active(&core), ["uno"]);

        assert_eq!(core.open_subtitles_in_new_tab(&b).unwrap(), 2);
        assert_eq!(core.tab_count(), 3);
        assert_eq!(titles(&core), ["a.ass", "Sin título", "b.ass"]);

        assert!(core.open_subtitles_in_new_tab(&dir.path().join("no.ass")).is_err());
        assert_eq!(core.tab_count(), 3, "un archivo que no se puede leer no cambia nada");
    }

    #[test]
    fn mover_pestanas_conserva_la_activa() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::new();
        for name in ["a.ass", "b.ass", "c.ass"] {
            let path = ass_file(dir.path(), name, name);
            core.open_subtitles_in_new_tab(&path).unwrap();
        }
        assert_eq!(core.active_tab(), 2);

        assert!(core.move_tab(2, 0));
        assert_eq!(titles(&core), ["c.ass", "a.ass", "b.ass"]);
        assert_eq!(core.active_tab(), 0, "la activa sigue siendo c.ass");
        assert_eq!(texts_of_active(&core), ["c.ass"]);

        assert!(core.move_tab(0, 1));
        assert_eq!(titles(&core), ["a.ass", "c.ass", "b.ass"]);
        assert_eq!(core.active_tab(), 1);
        assert_eq!(texts_of_active(&core), ["c.ass"]);

        assert!(!core.move_tab(1, 1), "misma posición");
        assert!(!core.move_tab(0, 9), "no existe");
        assert!(!core.move_tab(9, 0), "no existe");

        assert!(core.switch_tab(0));
        assert_eq!(texts_of_active(&core), ["a.ass"], "cada pestaña conserva su documento");
    }

    #[test]
    fn any_modified_y_modified_tab_indices_miran_las_aparcadas() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::new();
        for name in ["a.ass", "b.ass", "c.ass"] {
            let path = ass_file(dir.path(), name, name);
            core.open_subtitles_in_new_tab(&path).unwrap();
        }
        assert!(!core.any_modified());
        assert!(core.modified_tab_indices().is_empty());

        assert!(core.switch_tab(1));
        let id = core.document().unwrap().lines[0].id;
        core.update_text(id, "cambio".to_owned());
        assert!(core.switch_tab(0));
        assert!(core.any_modified(), "la modificada está aparcada");
        assert_eq!(core.modified_tab_indices(), vec![1]);

        assert!(core.switch_tab(1));
        core.save().unwrap();
        assert!(!core.any_modified());
    }

    #[test]
    fn deshacer_y_rehacer_no_cruzan_pestanas() {
        let mut core = AppCore::new();
        core.new_document();
        let a = core.insert_line().unwrap();
        core.update_text(a, "a1".to_owned());
        core.new_tab();
        let b = core.insert_line().unwrap();
        core.update_text(b, "b1".to_owned());

        assert!(core.undo(), "deshace el texto de la pestaña 1");
        assert_eq!(texts_of_active(&core), [""]);
        assert!(core.switch_tab(0));
        assert_eq!(texts_of_active(&core), ["a1"], "la pestaña 0 no se toca");
        assert!(!core.redo(), "la pestaña 0 no tiene nada que rehacer");

        assert!(core.undo(), "deshace en la pestaña 0");
        assert_eq!(texts_of_active(&core), [""]);
        assert!(core.switch_tab(1));
        assert_eq!(texts_of_active(&core), [""], "la 1 sigue deshecha");
        assert!(core.redo(), "rehace con su propio historial");
        assert_eq!(texts_of_active(&core), ["b1"]);
        assert!(core.switch_tab(0));
        assert_eq!(texts_of_active(&core), [""], "la 0 sigue deshecha");
    }

    #[test]
    fn doc_key_distingue_pestanas_con_la_misma_revision() {
        let mut core = AppCore::new();
        core.new_document();
        let first = core.doc_key();
        core.new_tab();
        let second = core.doc_key();
        assert_eq!(first.1, second.1, "un documento nuevo repite la revisión");
        assert_ne!(first, second);
        assert!(core.switch_tab(0));
        assert_eq!(core.doc_key(), first);
    }

    #[test]
    fn las_pestanas_aparcadas_tambien_se_autoguardan() {
        let dir = tempfile::tempdir().unwrap();
        let path = ass_file(dir.path(), "a.ass", "guardado");
        let mut core = AppCore::new();
        core.open_subtitles(&path).unwrap();
        let id = core.document().unwrap().lines[0].id;
        core.update_text(id, "borrador de la aparcada".to_owned());
        core.project.as_mut().unwrap().autosaver = AutoSaver::new(AutoSavePolicy {
            interval: Duration::ZERO,
        });
        core.new_tab();
        assert!(core.tick_autosave(), "escribe el borrador de la pestaña aparcada");
        let draft = ProjectFile::new(&path)
            .load_autosave()
            .unwrap()
            .expect("hay borrador");
        assert_eq!(draft.lines[0].text, "borrador de la aparcada");
        assert!(!core.tick_autosave(), "sin cambios nuevos no reescribe");
    }
}

/// Video and active line restored when opening an `.ass`.
#[derive(Debug, Default, PartialEq)]
pub struct ProjectHint {
    /// Existing video (absolute path or relative to the `.ass`) ready to open.
    pub video: Option<PathBuf>,
    /// Saved path that does not exist on this machine.
    pub missing_video: Option<PathBuf>,
    /// Index (0-based) of the active line when saving.
    pub active_line: Option<usize>,
}

/// Reads the video and the active line from the `.ass` with [`read_project_meta`]: first its own
/// section and, if it does not bring it, the one inherited from another program (read-only).
pub fn project_hint(doc: &Document, ass_path: &Path) -> ProjectHint {
    let meta = read_project_meta(doc);
    let mut hint = ProjectHint {
        active_line: meta.active_line,
        ..ProjectHint::default()
    };
    let Some(value) = meta.video_file else {
        return hint;
    };
    let raw = PathBuf::from(value);
    let candidates = if raw.is_absolute() {
        vec![raw.clone()]
    } else {
        let base = ass_path.parent().map(Path::to_path_buf).unwrap_or_default();
        vec![base.join(&raw)]
    };
    // If the saved path no longer exists, it is tried next to the .ass with the same name.
    let beside = ass_path
        .parent()
        .zip(raw.file_name())
        .map(|(dir, name)| dir.join(name));
    match candidates
        .into_iter()
        .chain(beside)
        .find(|candidate| candidate.is_file())
    {
        Some(found) => hint.video = Some(found),
        None => hint.missing_video = Some(raw),
    }
    hint
}

/// Replacing and appending embedded tracks: pure merging of styles and lines, and full flows with
/// a Matroska video generated with ffmpeg (the test is skipped if ffmpeg is missing).
#[cfg(test)]
mod embedded_modes_tests {
    use super::*;
    use crate::mkv::SubCodec;
    use std::time::Duration;

    const STYLE_FORMAT: &str = "Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding";
    const DEFAULT_40: &str = "Default,Arial,40,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1";
    const DEFAULT_48: &str = "Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1";
    const SIGN_60: &str = "Sign,Impact,60,&H0000FFFF,&H000000FF,&H00101010,&H00000000,-1,0,0,0,90,110,2,15,1,3,0,8,10,10,15,0";
    const CARTEL_30: &str = "Cartel,Arial,30,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1";

    /// Minimal ASS with the given resolution, styles and dialogues (`Start,End,Style,…,Text`).
    fn ass(res: (u32, u32), styles: &[&str], events: &[&str]) -> String {
        let mut text = format!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: {}\nPlayResY: {}\n\n[V4+ Styles]\nFormat: {}\n",
            res.0, res.1, STYLE_FORMAT
        );
        for style in styles {
            text.push_str(&format!("Style: {style}\n"));
        }
        text.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
        for event in events {
            text.push_str(&format!("Dialogue: {event}\n"));
        }
        text
    }

    fn doc_of(text: &str) -> Document {
        parse_ass(text).expect("ASS de prueba válido")
    }

    fn texts(doc: &Document) -> Vec<String> {
        doc.lines.iter().map(|l| l.text.clone()).collect()
    }

    fn style_names(doc: &Document) -> Vec<String> {
        styles_of(doc).into_iter().map(|s| s.name).collect()
    }

    fn line_at(id: u64, start_ms: i64, text: &str) -> SubtitleLine {
        SubtitleLine {
            id,
            start: Time::from_ms(start_ms),
            end: Time::from_ms(start_ms + 1000),
            style: "Default".to_owned(),
            text: text.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn agregar_con_la_misma_resolucion_omite_el_estilo_identico_y_ordena() {
        let mut doc = doc_of(&ass((1280, 720), &[DEFAULT_40, SIGN_60], &["0,0:00:05.00,0:00:06.00,Default,,0,0,0,,Dos"]));
        let incoming = doc_of(&ass(
            (1280, 720),
            &[DEFAULT_40, CARTEL_30],
            &["0,0:00:03.00,0:00:04.00,Cartel,,0,0,0,,Tres", "0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Uno"],
        ));
        let report = merge_embedded(&mut doc, incoming, false);
        assert_eq!(report, AppendReport { lines: 2, styles_added: 1, styles_renamed: 0, resampled: false });
        assert_eq!(style_names(&doc), ["Default", "Sign", "Cartel"], "Default idéntico no se duplica");
        assert_eq!(texts(&doc), ["Uno", "Tres", "Dos"], "ordenadas por inicio");
        let mut ids: Vec<u64> = doc.lines.iter().map(|l| l.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3, "ids únicos");
        assert_eq!(doc.lines[1].style, "Cartel");
    }

    #[test]
    fn agregar_con_otra_resolucion_escala_posiciones_y_tamanos() {
        let mut doc = doc_of(&ass((1280, 720), &[SIGN_60], &[]));
        let incoming = doc_of(&ass(
            (640, 360),
            &[DEFAULT_40],
            &["0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\pos(200,100)}Hola"],
        ));
        let report = merge_embedded(&mut doc, incoming, false);
        assert!(report.resampled);
        assert_eq!(report.lines, 1);
        assert_eq!(doc.lines[0].text, "{\\pos(400,200)}Hola", "posición escalada al doble");
        let default = styles_of(&doc).into_iter().find(|s| s.name == "Default").expect("estilo importado");
        assert_eq!(default.fontsize, 80.0, "el tamaño escala con la resolución");
        assert_eq!(play_res(&doc), Some((1280, 720)), "el guion conserva su resolución");
    }

    #[test]
    fn los_estilos_en_conflicto_se_renombran_y_sus_reinicios_se_remapean() {
        let mut doc = doc_of(&ass((1280, 720), &[DEFAULT_48], &["0,0:00:05.00,0:00:06.00,Default,,0,0,0,,Base"]));
        let incoming = doc_of(&ass(
            (1280, 720),
            &[DEFAULT_40],
            &["0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\rDefault\\b1}Uno"],
        ));
        let report = merge_embedded(&mut doc, incoming, false);
        assert_eq!(report.styles_renamed, 1);
        let styles = styles_of(&doc);
        let original = styles.iter().find(|s| s.name == "Default").expect("estilo del guion");
        assert_eq!(original.fontsize, 48.0, "el estilo del guion no cambia");
        let copy = styles.iter().find(|s| s.name == "Default copy").expect("copia renombrada");
        assert_eq!(copy.fontsize, 40.0);
        let base = doc.lines.iter().find(|l| l.text == "Base").expect("línea del guion");
        assert_eq!(base.style, "Default");
        let uno = doc.lines.iter().find(|l| l.text.ends_with("Uno")).expect("línea agregada");
        assert_eq!(uno.style, "Default copy");
        assert_eq!(uno.text, "{\\rDefault copy\\b1}Uno", "el reinicio sigue al estilo renombrado");
    }

    #[test]
    fn un_srt_usa_el_estilo_del_guion_y_no_remuestrea() {
        let mut doc = doc_of(&ass((1280, 720), &[DEFAULT_40], &[]));
        let incoming = parse_srt("1\n00:00:01,000 --> 00:00:02,000\nHola SRT\n\n").expect("SRT válido");
        let report = merge_embedded(&mut doc, incoming, true);
        assert_eq!(report, AppendReport { lines: 1, styles_added: 0, styles_renamed: 0, resampled: false });
        assert_eq!(doc.lines[0].style, "Default");
        assert_eq!(doc.lines[0].text, "Hola SRT");
        assert_eq!(style_names(&doc), ["Default"]);
    }

    /// Test Matroska: 320×180 video and a subtitle track with the given text (ffmpeg).
    /// `None` if ffmpeg is not installed.
    fn mkv_with_subs(dir: &Path, sub_name: &str, out_name: &str, sub_text: &str) -> Option<PathBuf> {
        let sub = dir.join(sub_name);
        std::fs::write(&sub, sub_text).unwrap();
        let out = dir.join(out_name);
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25:duration=3", "-i"])
            .arg(&sub)
            .args(["-map", "0", "-map", "1", "-c:v", "libx264", "-c:s", "copy"])
            .arg(&out)
            .status()
            .ok()?;
        assert!(status.success() && out.is_file(), "ffmpeg no generó {}", out.display());
        Some(out)
    }

    /// A short clip of the given size (ffmpeg). `None` if ffmpeg is not installed.
    fn plain_clip(dir: &Path, name: &str, size: &str) -> Option<PathBuf> {
        let out = dir.join(name);
        // libx264 when the ffmpeg build has it; otherwise an encoder every build carries.
        for codec in ["libx264", "libopenh264", "mpeg4"] {
            let status = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
                .arg(format!("testsrc=size={size}:rate=25:duration=2"))
                .args(["-c:v", codec, "-pix_fmt", "yuv420p"])
                .arg(&out)
                .status()
                .ok()?;
            if status.success() && out.is_file() {
                return Some(out);
            }
        }
        None
    }

    /// Waits until the video opening in progress finishes.
    fn finish_opening(core: &mut AppCore) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while core.is_opening() {
            core.poll_open_video();
            assert!(Instant::now() < deadline, "la apertura no termina");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn switching_between_tabs_with_different_videos_reuses_the_open_video_instead_of_opening_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let (Some(a), Some(b)) = (plain_clip(dir.path(), "a.mp4", "320x180"), plain_clip(dir.path(), "b.mp4", "256x144")) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de vídeos por pestaña");
            return;
        };
        let size_of = |core: &AppCore| core.video.as_ref().map(|v| (v.info().width, v.info().height));
        let mut core = AppCore::new();
        core.new_document();
        core.begin_open_video(&a);
        finish_opening(&mut core);
        assert_eq!(size_of(&core), Some((320, 180)));
        core.new_tab();
        core.begin_open_video(&b);
        finish_opening(&mut core);
        assert_eq!(size_of(&core), Some((256, 144)));
        assert_eq!(core.parked_video_count(), 1, "the first tab's video stays open");

        // Back to the first tab: its video is on screen at once, with nothing to open.
        let generation = core.video_generation();
        assert!(core.switch_tab(0));
        assert!(!core.is_opening(), "no new opening: the video was kept");
        assert_eq!(size_of(&core), Some((320, 180)));
        assert_ne!(core.video_generation(), generation, "the window is told the video changed");
        assert_eq!(core.parked_video_count(), 1, "and the other tab's video is now the parked one");
        assert!(core.switch_tab(1));
        assert!(!core.is_opening());
        assert_eq!(size_of(&core), Some((256, 144)));

        // The parked video follows its tab: closing that tab closes it.
        assert!(core.switch_tab(0));
        assert_eq!(core.close_tab(1, true), CloseTab::Closed);
        assert_eq!(core.parked_video_count(), 0, "nothing keeps a video no tab asks for");
        assert_eq!(size_of(&core), Some((320, 180)));
    }

    #[test]
    fn retimed_video_matches_editor_layers_to_original_frames() {
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = plain_clip(dir.path(), "retime.mp4", "320x180") else { return };
        let mut core = AppCore::new();
        core.open_video(&path).unwrap();
        let video = core.video.as_mut().unwrap();
        let original = video.info.timecodes.clone();
        let times: Vec<_> = (0..original.len()).map(|i| Time(i as i64 * 56_000)).collect();
        video.apply_timecodes(times.clone()).unwrap();
        video.seek(times[12]).unwrap();
        video.request_current_frame().unwrap();
        let start = Instant::now();
        loop {
            if let Some(frame) = video.take_frame() {
                assert_eq!(frame.number, 12);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(video.layer_frame_at(times[12]), Some(12));
        assert_eq!(video.picture_frame_at(original[12]), Some(12));
        assert_eq!(video.source_time(12), Some(original[12]));
        if video.enable_direct(false, 0) {
            video.step(-1);
            video.request_current_frame().unwrap();
            let start = Instant::now();
            loop {
                if let Some((pts, _)) = video.take_yuv(None) {
                    assert_eq!(video.picture_frame_at(Time(pts)), Some(11));
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(8));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        video.clear_timecodes();
        assert_eq!(video.info.timecodes, original);
    }

    #[test]
    fn the_direct_decoder_opens_in_the_background_and_a_parked_video_lets_go_of_it() {
        if !snapcue_hwdec::available() {
            eprintln!("sin FFmpeg: se omite la prueba del decodificador directo en segundo plano");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = plain_clip(dir.path(), "d.mp4", "320x180") else {
            eprintln!("ffmpeg no disponible: se omite");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&path).expect("vídeo de prueba");
        let video = core.video.as_mut().unwrap();
        assert!(!video.direct_active());
        video.enable_direct_async(false, 0);
        assert!(video.direct_active(), "it counts as active at once: nothing else draws the picture meanwhile");
        let deadline = Instant::now() + Duration::from_secs(20);
        while video.hw.is_none() {
            assert!(video.poll_direct().is_none(), "the decoder opened");
            assert!(Instant::now() < deadline, "the decoder never became ready");
            std::thread::sleep(Duration::from_millis(5));
        }
        video.force_frame();
        let _ = video.request_current_frame();
        let deadline = Instant::now() + Duration::from_secs(20);
        while video.take_yuv(None).is_none() {
            assert!(Instant::now() < deadline, "no picture from the background decoder");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Parking drops the decoder; waking and enabling it again brings it back.
        video.park();
        assert!(!video.direct_active(), "a parked video holds no decoder");
        video.wake(1.0);
        video.enable_direct_async(false, 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        while video.hw.is_none() {
            assert!(video.poll_direct().is_none());
            assert!(Instant::now() < deadline, "the decoder did not come back");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_srt_takes_the_resolution_of_the_video_in_either_order_without_being_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let Some(video) = plain_clip(dir.path(), "wide.mp4", "320x136") else {
            eprintln!("ffmpeg no disponible: se omite la prueba del SRT sobre un vídeo ancho");
            return;
        };
        let srt = dir.path().join("subs.srt");
        std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:01,500\nHola\n\n2\n00:00:01,600 --> 00:00:02,000\nAdiós\n\n").unwrap();
        let resolution = |core: &AppCore| play_res(core.document().unwrap());

        // The video first, then the SRT.
        let mut core = AppCore::new();
        core.open_video(&video).expect("vídeo de prueba");
        core.open_subtitles(&srt).unwrap();
        assert_eq!(resolution(&core), Some((320, 136)), "the SRT follows the video's shape");
        assert!(!core.is_modified(), "fitting is not an edit");
        let default = styles_of(core.document().unwrap()).into_iter().find(|s| s.name == "Default").unwrap();
        assert_eq!(default.scale_x, 100.0, "letters keep their proportions");
        assert!((default.fontsize - 48.0 * 136.0 / 1080.0).abs() < 0.01, "size follows the height: {}", default.fontsize);
        assert!(!core.project.as_ref().unwrap().editor.can_undo(), "no undo step to undo the fit");

        // The SRT first, then the video.
        let mut core = AppCore::new();
        core.open_subtitles(&srt).unwrap();
        assert_eq!(resolution(&core), Some((1920, 1080)));
        core.open_video(&video).expect("vídeo de prueba");
        assert_eq!(resolution(&core), Some((320, 136)));
        assert!(!core.is_modified());

        // An SRT that was already edited is left alone when a video arrives.
        let mut core = AppCore::new();
        core.open_subtitles(&srt).unwrap();
        let id = core.document().unwrap().lines[0].id;
        core.update_text(id, "Cambiado".to_owned());
        core.open_video(&video).expect("vídeo de prueba");
        assert_eq!(resolution(&core), Some((1920, 1080)), "edited: the question to the user stays");

        // An ASS keeps the resolution it was made for.
        let ass = dir.path().join("subs.ass");
        std::fs::write(&ass, "[Script Info]\nPlayResX: 1280\nPlayResY: 720\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,40\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hola\n").unwrap();
        let mut core = AppCore::new();
        core.open_video(&video).expect("vídeo de prueba");
        core.open_subtitles(&ass).unwrap();
        assert_eq!(resolution(&core), Some((1280, 720)));
    }

    #[test]
    fn at_most_two_other_videos_stay_parked() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = ["320x180", "256x144", "192x108", "160x90"];
        let clips: Vec<PathBuf> = sizes.iter().enumerate().filter_map(|(n, size)| plain_clip(dir.path(), &format!("c{n}.mp4"), size)).collect();
        if clips.len() < sizes.len() {
            eprintln!("ffmpeg no disponible: se omite la prueba del límite de vídeos aparcados");
            return;
        }
        let mut core = AppCore::new();
        core.new_document();
        for (n, clip) in clips.iter().enumerate() {
            if n > 0 {
                core.new_tab();
            }
            core.begin_open_video(clip);
            finish_opening(&mut core);
        }
        assert_eq!(core.parked_video_count(), MAX_PARKED_VIDEOS, "the oldest was closed to keep the memory bounded");
        // The one that was closed opens again (slower) and is correct anyway.
        assert!(core.switch_tab(0));
        finish_opening(&mut core);
        assert_eq!(core.video.as_ref().map(|v| v.info().width), Some(320));
    }

    /// A script without a video, opened in a new tab, does not borrow the video of another tab (and so is not compared
    /// with its resolution); that video stays parked and comes back with its own tab. A new empty tab neither.
    #[test]
    fn a_script_without_video_does_not_take_the_video_of_another_tab() {
        let dir = tempfile::tempdir().unwrap();
        let Some(clip) = plain_clip(dir.path(), "uhd.mp4", "320x180") else {
            eprintln!("ffmpeg no disponible: se omite la prueba");
            return;
        };
        let mut core = AppCore::new();
        core.new_document();
        core.begin_open_video(&clip);
        finish_opening(&mut core);
        assert!(core.video.is_some());
        let generation = core.video_generation();

        let script = dir.path().join("fhd.ass");
        std::fs::write(&script, two_events_ass((1920, 1080))).unwrap();
        core.open_subtitles_in_new_tab(&script).unwrap();
        assert!(core.video.is_none(), "the other tab's video is not shown under this script");
        assert!(core.project.as_ref().unwrap().video.is_none());
        assert_eq!(core.parked_video_count(), 1, "it stays parked for its own tab");
        assert_ne!(core.video_generation(), generation, "the window learns the picture changed");

        core.new_tab();
        assert!(core.video.is_none() && core.project.as_ref().unwrap().video.is_none(), "an empty tab neither");

        assert!(core.switch_tab(0));
        finish_opening(&mut core);
        assert_eq!(core.video.as_ref().map(|v| v.info().width), Some(320), "the first tab gets its video back");
        assert!(core.switch_tab(1));
        assert!(core.video.is_none());

        // With no tab owning it, an opened video is still adopted by a script without one.
        let mut single = AppCore::new();
        single.begin_open_video(&clip);
        finish_opening(&mut single);
        single.open_subtitles(&script).unwrap();
        assert!(single.video.is_some());
        assert_eq!(single.project.as_ref().unwrap().video.as_deref(), Some(clip.as_path()));
    }

    /// Waits for the extraction in progress to finish and collects its result.
    fn finish_extraction(core: &mut AppCore) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while core.is_extracting_embedded() {
            core.poll_open_video();
            assert!(Instant::now() < deadline, "la extracción no termina");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn two_events_ass(res: (u32, u32)) -> String {
        ass(
            res,
            &[DEFAULT_40],
            &["0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hola", "0,0:00:03.00,0:00:04.00,Default,,0,0,0,,Adiós"],
        )
    }

    #[test]
    fn embedded_subtitles_keep_their_video_across_warm_and_cold_tab_switches() {
        let dir = tempfile::tempdir().unwrap();
        let Some(mkv) = mkv_with_subs(dir.path(), "line.ass", "vídeo.mkv", &two_events_ass((320, 180))) else {
            return;
        };
        check_embedded_tabs(&mkv);
    }

    #[test]
    fn embedded_mp4_text_and_playhead_survive_tab_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("track.srt");
        let mp4 = dir.path().join("vídeo.mp4");
        std::fs::write(&input, "1\n00:00:01,000 --> 00:00:02,000\nHola\n\n").unwrap();
        let Ok(status) = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=3", "-i"])
            .arg(&input)
            .args(["-map", "0:v", "-map", "1:s", "-c:v", "mpeg4", "-c:s", "mov_text"])
            .arg(&mp4)
            .status()
        else {
            eprintln!("ffmpeg unavailable, skipping MP4 fixture");
            return;
        };
        assert!(status.success());
        check_embedded_tabs(&mp4);
    }

    fn check_embedded_tabs(clip: &Path) {
        for mode in [EmbeddedMode::Replace, EmbeddedMode::Append] {
            let mut core = AppCore::new();
            core.new_document();
            core.begin_open_video(clip);
            finish_opening(&mut core);
            let number = core.embedded_subs()[0].number;
            assert_eq!(core.begin_extract_embedded_mode(number, mode, false), EmbeddedStart::Started);
            finish_extraction(&mut core);
            let id = core.document().unwrap().lines[0].id;
            core.update_text_typing(id, "Edición á".to_owned());
            assert!(core.document_path().is_none());
            let path = core.video.as_ref().unwrap().info().path.clone();
            let position = Time::from_ms(1207);
            core.video.as_mut().unwrap().seek(position).unwrap();
            core.new_tab();
            for keep in [2, 0, 2] {
                core.set_max_parked_videos(keep);
                assert!(core.video.is_none());
                assert!(core.embedded_subs().is_empty());
                assert!(core.switch_tab(0));
                finish_opening(&mut core);
                assert!(core.video_has_current_subtitles());
                assert_eq!(core.embedded_subs()[0].number, number);
                assert_eq!(core.document().unwrap().lines[0].text, "Edición á");
                let video = core.video.as_mut().unwrap();
                assert_eq!(video.info().path, path);
                assert_eq!(video.position(), position);
                video.request_current_frame().unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    if let Some(frame) = video.take_frame() {
                        if frame.number == video.frame_number_at(position) {
                            assert_eq!((frame.width, frame.height), (320, 180));
                            break;
                        }
                    }
                    assert!(Instant::now() < deadline, "no frame after restoring the embedded track");
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(core.switch_tab(1));
            }
            assert!(core.switch_tab(0));
            assert!(core.undo());
            assert_eq!(core.document().unwrap().lines[0].text, "Hola");
        }
    }

    #[test]
    fn sustituir_sin_cambios_sin_guardar_no_pide_confirmacion() {
        let dir = tempfile::tempdir().unwrap();
        let Some(mkv) = mkv_with_subs(dir.path(), "subs.ass", "vídeo.mkv", &two_events_ass((320, 180))) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de sustitución");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&mkv).expect("vídeo de prueba");
        core.new_document();
        assert!(!core.is_modified());
        let number = core.embedded_subs()[0].number;
        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Replace, false), EmbeddedStart::Started);
        finish_extraction(&mut core);
        assert_eq!(texts(core.document().unwrap()), ["Hola", "Adiós"]);
        assert!(!core.is_modified());
    }

    #[test]
    fn sustituir_con_cambios_sin_guardar_pide_confirmacion_y_luego_sustituye() {
        let dir = tempfile::tempdir().unwrap();
        let Some(mkv) = mkv_with_subs(dir.path(), "subs.ass", "vídeo.mkv", &two_events_ass((320, 180))) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de confirmación");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&mkv).expect("vídeo de prueba");
        core.new_document();
        core.insert_line().expect("línea de prueba");
        assert!(core.is_modified());
        let number = core.embedded_subs()[0].number;

        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Replace, false), EmbeddedStart::NeedsConfirmation);
        assert!(!core.is_extracting_embedded(), "sin confirmación no empieza");
        assert_eq!(core.document().unwrap().lines.len(), 1, "nada cambia hasta confirmar");
        core.begin_extract_embedded(number);
        assert!(!core.is_extracting_embedded(), "la versión sin modo tampoco sustituye con cambios");

        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Replace, true), EmbeddedStart::Started);
        finish_extraction(&mut core);
        assert_eq!(texts(core.document().unwrap()), ["Hola", "Adiós"]);
    }

    #[test]
    fn agregar_es_un_solo_paso_de_deshacer() {
        let dir = tempfile::tempdir().unwrap();
        let Some(mkv) = mkv_with_subs(dir.path(), "subs.ass", "vídeo.mkv", &two_events_ass((320, 180))) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de agregar");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&mkv).expect("vídeo de prueba");
        core.new_document();
        core.transform_document("línea propia", |doc| doc.lines.push(line_at(1, 9000, "Propia")));
        let before = core.document().unwrap().clone();
        let number = core.embedded_subs()[0].number;

        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Append, false), EmbeddedStart::Started);
        finish_extraction(&mut core);
        assert_eq!(texts(core.document().unwrap()), ["Hola", "Adiós", "Propia"]);

        assert!(core.undo(), "el agregado se deshace");
        let after_undo = core.document().unwrap();
        assert_eq!(after_undo.lines, before.lines, "un solo Ctrl+Z quita todo lo agregado");
        assert_eq!(after_undo.sections, before.sections, "y también los estilos");
    }

    #[test]
    fn agregar_con_otra_resolucion_reescala_la_pista_al_guion() {
        let dir = tempfile::tempdir().unwrap();
        let subs = ass((640, 360), &[DEFAULT_40], &["0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\pos(200,100)}Hola"]);
        let Some(mkv) = mkv_with_subs(dir.path(), "subs.ass", "vídeo.mkv", &subs) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de resolución");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&mkv).expect("vídeo de prueba");
        core.new_document();
        assert_eq!(play_res(core.document().unwrap()), Some((320, 180)));
        let number = core.embedded_subs()[0].number;

        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Append, false), EmbeddedStart::Started);
        finish_extraction(&mut core);
        let doc = core.document().unwrap();
        assert_eq!(texts(doc), ["{\\pos(100,50)}Hola"], "posición a la mitad, como la resolución del guion");
        assert_eq!(play_res(doc), Some((320, 180)), "el guion conserva su resolución");
        // The new document already brings its «Default» (48): the track one comes in as a scaled copy.
        let styles = styles_of(doc);
        let copy = styles.iter().find(|s| s.name == "Default copy").expect("copia del estilo escalado");
        assert_eq!(copy.fontsize, 20.0, "el tamaño escala a la mitad");
        assert_eq!(styles.iter().find(|s| s.name == "Default").expect("estilo del guion").fontsize, 48.0);
        assert_eq!(doc.lines[0].style, "Default copy");
    }

    #[test]
    fn agregar_un_srt_incrustado_usa_el_estilo_del_guion() {
        let dir = tempfile::tempdir().unwrap();
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nHola SRT\n\n2\n00:00:03,000 --> 00:00:04,500\nAdiós SRT\n\n";
        let Some(mkv) = mkv_with_subs(dir.path(), "subs.srt", "vídeo.mkv", srt) else {
            eprintln!("ffmpeg no disponible: se omite la prueba de SRT incrustado");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&mkv).expect("vídeo de prueba");
        assert_eq!(core.embedded_subs()[0].codec, SubCodec::Srt);
        core.new_document();
        core.transform_document("línea propia", |doc| doc.lines.push(line_at(1, 9000, "Propia")));
        let styles_before = style_names(core.document().unwrap());
        let number = core.embedded_subs()[0].number;

        assert_eq!(core.begin_extract_embedded_mode(number, EmbeddedMode::Append, false), EmbeddedStart::Started);
        finish_extraction(&mut core);
        let doc = core.document().unwrap();
        assert_eq!(texts(doc), ["Hola SRT", "Adiós SRT", "Propia"]);
        assert!(doc.lines[..2].iter().all(|l| l.style == "Default"));
        assert_eq!(style_names(doc), styles_before, "un SRT no agrega estilos");
    }

    #[test]
    fn sin_video_o_con_pista_inexistente_no_empieza() {
        let mut core = AppCore::new();
        assert!(matches!(
            core.begin_extract_embedded_mode(2, EmbeddedMode::Append, false),
            EmbeddedStart::Rejected(_)
        ));
        assert!(!core.is_extracting_embedded());
    }
}

#[cfg(test)]
mod project_hint_tests {
    use super::*;
    use snapcue_contracts::AssSection;

    fn doc_with(lines: &[&str]) -> Document {
        let mut doc = Document::default();
        doc.sections.push(AssSection {
            name: "Aegisub Project Garbage".to_owned(),
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        });
        doc
    }

    #[test]
    fn reads_the_video_active_line_and_ignores_dummy_videos() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("ep.mkv");
        std::fs::write(&video, b"x").unwrap();
        let ass = dir.path().join("ep.ass");
        let doc = doc_with(&["Video File: ep.mkv", "Active Line: 5", "Video Position: 10"]);
        let hint = project_hint(&doc, &ass);
        assert_eq!(hint.video, Some(video.clone()));
        assert_eq!(hint.active_line, Some(4));
        // Absolute path.
        let absolute = doc_with(&[&format!("Video File: {}", video.display())]);
        assert_eq!(project_hint(&absolute, &ass).video, Some(video));
        // Synthetic video: nothing to open and it is not «missing» either.
        let dummy = doc_with(&["Video File: ?dummy:23.976000:40000:640:480:47:163:254:"]);
        assert_eq!(project_hint(&dummy, &ass), ProjectHint::default());
    }

    #[test]
    fn a_missing_path_falls_back_to_the_same_name_beside_the_ass() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("ep.mkv");
        std::fs::write(&video, b"x").unwrap();
        let ass = dir.path().join("ep.ass");
        let moved = doc_with(&["Video File: Z:\\viejo\\sitio\\ep.mkv"]);
        let hint = project_hint(&moved, &ass);
        assert_eq!(hint.video, Some(video), "se encuentra junto al .ass");
        let gone = doc_with(&["Video File: Z:\\viejo\\sitio\\otro.mkv"]);
        let hint = project_hint(&gone, &ass);
        assert!(hint.video.is_none() && hint.missing_video.is_some());
    }
}

#[cfg(test)]
mod hdr_tests {
    use super::*;

    fn pq_clip(dir: &Path) -> Option<PathBuf> {
        let out = dir.join("hdr.mp4");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=1"])
            .args(["-vf", "format=yuv420p10le", "-c:v", "libx265", "-x265-params"])
            .arg("colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc")
            .args(["-pix_fmt", "yuv420p10le"])
            .arg(&out)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        ok.then_some(out)
    }

    #[test]
    fn un_pico_invalido_vuelve_al_valor_por_omision() {
        let mut core = AppCore::new();
        core.set_tone_mapping(false, f32::NAN);
        assert_eq!(core.tone_mapping, (false, 1000.0));
        core.set_tone_mapping(true, 600.0);
        assert_eq!(core.tone_mapping, (true, 600.0));
        assert_eq!(core.hdr_badge(), None, "sin vídeo no hay insignia");
    }

    #[test]
    fn la_insignia_de_hdr_sigue_al_tone_mapping() {
        let dir = tempfile::tempdir().unwrap();
        let Some(clip) = pq_clip(dir.path()) else {
            eprintln!("ffmpeg con libx265 no disponible: se omite la prueba de HDR");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&clip).expect("vídeo HDR de prueba");
        assert_eq!(core.hdr_badge(), Some("HDR → SDR"));
        core.set_tone_mapping(false, 1000.0);
        assert_eq!(core.hdr_badge(), Some("HDR"));
    }
}

#[cfg(test)]
mod project_meta_tests {
    use super::*;
    use snapcue_contracts::{SubtitleRenderer, VideoFrame};
    use std::sync::Arc;

    fn line(id: u64, start_ms: i64, text: &str) -> SubtitleLine {
        SubtitleLine {
            id,
            start: Time::from_ms(start_ms),
            end: Time::from_ms(start_ms + 2000),
            style: "Default".to_owned(),
            text: text.to_owned(),
            ..Default::default()
        }
    }

    fn with_three_lines() -> AppCore {
        let mut core = AppCore::new();
        core.new_document();
        core.transform_document("tres líneas", |doc| {
            doc.lines.push(line(1, 1000, "uno"));
            doc.lines.push(line(2, 3000, "dos"));
            doc.lines.push(line(3, 5000, "tres"));
        });
        core
    }

    /// Opaque black frame (text shows when blending it).
    fn blank_frame(width: u32, height: u32) -> VideoFrame {
        let mut rgba = vec![0u8; width as usize * height as usize * 4];
        for alpha in rgba.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        VideoFrame {
            number: 0,
            pts: Time(0),
            width,
            height,
            stride: width as usize * 4,
            rgba: Arc::from(rgba),
        }
    }

    /// 1 s clip of 1080×1920 generated with ffmpeg (not versioned). `None` if there is no ffmpeg.
    fn clip_vertical(dir: &Path) -> Option<PathBuf> {
        let out = dir.join("vertical.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v", "error", "-y", "-f", "lavfi", "-i",
                "testsrc=size=1080x1920:rate=10:duration=1", "-c:v", "mpeg4", "-q:v", "5",
            ])
            .arg(&out)
            .status()
            .ok()?;
        (status.success() && out.is_file()).then_some(out)
    }

    #[test]
    fn guardar_escribe_la_cabecera_sin_pasos_de_deshacer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let mut core = with_three_lines();
        let undo_before = core
            .project
            .as_ref()
            .unwrap()
            .editor
            .undo_description()
            .map(str::to_owned);
        let key_before = core.doc_key();
        core.save_as(&path).unwrap();

        let undo_after = core
            .project
            .as_ref()
            .unwrap()
            .editor
            .undo_description()
            .map(str::to_owned);
        assert_eq!(undo_after, undo_before, "guardar no añade un paso de deshacer");
        assert_eq!(core.doc_key(), key_before, "la revisión no cambia al guardar");
        assert!(!core.is_modified());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!(
            "; Script generated by SnapCue: Subtitle Studio v{}",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(!text.contains("[SnapCue Project Data]"), "sin vídeo ni línea activa no hay nada que guardar");
        assert!(!text.contains("SnapCue Lines"), "el número de líneas se deduce, no se guarda");
        assert!(!text.contains("Video File"), "sin vídeo no hay ruta que guardar");
    }

    #[test]
    fn la_linea_activa_se_restaura_al_reabrir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let mut core = with_three_lines();
        core.selection.select(2, false);
        core.save_as(&path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("Active Line: 2"));

        let mut reopened = AppCore::new();
        reopened.open_subtitles(&path).unwrap();
        assert_eq!(reopened.selection.active, Some(2));
        assert!(!reopened.is_modified());
    }

    #[test]
    fn la_seccion_heredada_se_lee_al_abrir_y_se_guarda_intacta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let text = "[Script Info]\nTitle: x\nScriptType: v4.00+\n\n\
            [Aegisub Project Garbage]\nActive Line: 2\n\
            Video File: ?dummy:23.976000:40000:640:480:47:163:254:\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,uno\n\
            Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,dos\n";
        std::fs::write(&path, text).unwrap();

        let mut core = AppCore::new();
        core.open_subtitles(&path).unwrap();
        assert_eq!(core.selection.active, Some(2), "la línea activa de la sección heredada");
        core.save().unwrap();

        let legacy = |doc: &Document| {
            doc.sections
                .iter()
                .find(|s| s.name == "Aegisub Project Garbage")
                .map(|s| s.lines.clone())
        };
        let before = parse_ass(text).unwrap();
        let after = parse_ass(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(legacy(&before).is_some());
        assert_eq!(legacy(&after), legacy(&before), "la sección heredada no se reescribe");
    }

    #[test]
    fn la_exportacion_no_lleva_rutas_ni_estado_de_la_app() {
        let core = with_three_lines();
        let text = core.export_ass().unwrap();
        assert!(text.contains("; Script generated by SnapCue"));
        assert!(text.contains("PlayResX: 1920"));
        assert!(!text.contains("[SnapCue Project Data]"));
        assert!(!text.contains("SnapCue Audio"));
        assert!(!text.contains("Active Line"));
        assert!(text.contains("Dialogue: 0,0:00:01.00,0:00:03.00"), "las líneas siguen");
    }

    #[test]
    fn libass_abre_el_proyecto_guardado_y_pinta_el_texto() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ep.ass");
        let mut core = with_three_lines();
        core.save_as(&path).unwrap();
        let ass = std::fs::read_to_string(&path).unwrap();

        let mut renderer = snapcue_render::LibassRenderer::new().expect("libass");
        let base = blank_frame(1920, 1080);
        let out = renderer
            .render(&base, &ass, Time::from_ms(1500))
            .expect("libass acepta el archivo guardado");
        assert_ne!(out.rgba, base.rgba, "se pinta el subtítulo de la línea 1");
    }

    #[test]
    fn documento_nuevo_con_video_vertical_toma_1080x1920_y_se_reabre_con_su_video() {
        let dir = tempfile::tempdir().unwrap();
        let Some(video) = clip_vertical(dir.path()) else {
            eprintln!("ffmpeg no disponible: se omite la prueba del vídeo vertical");
            return;
        };
        let mut core = AppCore::new();
        core.open_video(&video).unwrap();
        let (width, height) = {
            let info = core.video.as_ref().unwrap().info();
            (info.width, info.height)
        };
        assert_eq!((width, height), (1080, 1920));

        core.new_document();
        let meta = read_project_meta(core.document().unwrap());
        assert_eq!(meta.play_res, Some((1080, 1920)));
        assert_eq!(meta.ycbcr_matrix, Some(ColorMatrix::Bt709));

        // Saved next to the video: relative path and reopening the video from the .ass.
        core.transform_document("añadir línea", |doc| doc.lines.push(line(1, 1000, "HOLA")));
        let ass = dir.path().join("ep.ass");
        core.save_as(&ass).unwrap();
        let text = std::fs::read_to_string(&ass).unwrap();
        assert!(text.contains("PlayResX: 1080") && text.contains("PlayResY: 1920"), "{text}");
        assert!(text.contains("Video File: vertical.mp4"), "{text}");

        let mut again = AppCore::new();
        again.open_subtitles(&ass).unwrap();
        assert!(again.is_opening(), "el vídeo guardado se vuelve a abrir");
        again.cancel_open_video();

        // libass accepts the file over the vertical frame and paints the text.
        let mut renderer = snapcue_render::LibassRenderer::new().expect("libass");
        let base = blank_frame(1080, 1920);
        let out = renderer
            .render(&base, &text, Time::from_ms(1500))
            .expect("libass acepta el archivo vertical");
        assert_ne!(out.rgba, base.rgba);
    }
}
