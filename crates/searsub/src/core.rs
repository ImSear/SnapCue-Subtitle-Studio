//! Application core without egui: opening video (FFMS2/libass), playback
//! clock with audio, transactional editing and saving subtitles.
//!
//! The window (`crate::gui`) is a thin layer over these operations; there are no
//! GUI types here, so the full path can be
//! tested with real media and real documents (`tests/walkthrough.rs`).

use crate::{t, tf};
use searsub_app::{
    slice_audio, AppAudioAnalysis, AutoSavePolicy, AutoSaver, FileProjectStore, PlaybackEngine,
    ProjectFile, VideoWorker, ANALYSIS_SAMPLE_RATE,
};
pub use searsub_app::FontProvider;
use searsub_contracts::{
    error, AudioBuffer, AudioService, Cancellation, Document, Error, MediaInfo, MediaService,
    ProjectStore, Result, SubtitleLine, Time, VideoFrame, WaveformPeaks,
};
use searsub_editor::{
    apply_project_metadata, fit_plain_script, import_styles, parse_ass, parse_srt, play_res, read_project_meta,
    relative_path, resample_document, styles_of, write_ass, write_srt, ColorMatrix,
    ConflictPolicy, EditorSession, GridSelection, ProjectMeta, ResampleOptions, StyleDef,
};
use searsub_platform::AudioPlayer;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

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
            _ => SubFormat::Ass,
        }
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
        if let Some(rate) = searsub_platform::audio::default_output_sample_rate() {
            match engine.audio(index, rate, cancel) {
                Ok(buffer) => {
                    // Same rate as the analysis: the one decode serves both.
                    if rate == ANALYSIS_SAMPLE_RATE {
                        analysis = Some(AppAudioAnalysis::new(buffer.clone()));
                    }
                    playback_audio = Some(buffer);
                }
                Err(e) if matches!(e, Error::Cancelled) => return Err(e),
                Err(e) => eprintln!("searsub: audio cannot be played ({e})"),
            }
        } else {
            eprintln!("searsub: no audio output; playing without sound");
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
        let mut media = searsub_media::FfmsMediaService::new()?;
        media.open(path, cache_dir, cancel)?;
        media.audio(track, rate, cancel)
    };
    let out_rate = searsub_platform::audio::default_output_sample_rate();
    // Most devices run at the analysis rate: one decode serves both uses (the samples are shared, not copied).
    if out_rate == Some(ANALYSIS_SAMPLE_RATE) {
        let analysis = decode(ANALYSIS_SAMPLE_RATE)?;
        return Ok(LoadedAudio {
            track,
            playback: Some(analysis.clone()),
            analysis,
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
            eprintln!("searsub: audio cannot be played ({e})");
            None
        }
        None => {
            eprintln!("searsub: no audio output; playing without sound");
            None
        }
    };
    Ok(LoadedAudio {
        track,
        playback,
        analysis: analysis?,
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
    original_timecodes: Vec<Time>,
    /// A timecode override is active (user v1/v2 file).
    timecodes_override: bool,
    /// Direct player (libavcodec, with GPU when possible): video arrives as YUV and is converted on the GPU.
    hw: Option<crate::hwplay::HwPlayer>,
    /// The direct decoder is opening on another thread (`Ok(None)`: the video does not suit it).
    hw_opening: Option<mpsc::Receiver<std::result::Result<Option<crate::hwplay::HwPlayer>, String>>>,
    /// Size of the subtitle layer (that of the preview) while `hw` is active.
    overlay_size: (u32, u32),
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

    /// Assembles the final state. The `AudioPlayer` must be created on the thread
    /// that will use it (its cpal stream is not `Send`).
    fn from_prepared(prepared: PreparedVideo, player: Option<AudioPlayer>) -> Result<Self> {
        let info = prepared.engine.info().clone();
        let original_timecodes = info.timecodes.clone();
        let subtitle_renderer = prepared.engine.has_subtitle_renderer();
        let worker = VideoWorker::spawn(prepared.engine)?;
        Ok(Self {
            info,
            worker,
            player,
            active_audio_track: prepared.active_audio_track,
            playback_audio: prepared.playback_audio,
            analysis: prepared.analysis,
            state: PlayState::Stopped,
            base: Time(0),
            started: None,
            paused_at: Time(0),
            last_requested: None,
            resume_in_place: false,
            subtitle_renderer,
            original_timecodes,
            timecodes_override: false,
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
        self.playback_audio = loaded.playback;
        self.analysis = Some(AppAudioAnalysis::new(loaded.analysis));
        self.active_audio_track = Some(loaded.track);
        if self.player.is_none() && self.playback_audio.is_some() {
            self.player = AudioPlayer::open_default().ok();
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

    /// Leaves the video stopped and cheap to keep: paused where it was and without the direct decoder (whose frames and
    /// surfaces are what weighs most). The audio stream stays: closing and opening an audio device costs more than the
    /// whole tab switch should. [`Self::wake`] undoes it.
    fn park(&mut self) {
        if self.is_playing() {
            self.pause();
        }
        if let Some(player) = self.player.as_mut() {
            player.stop();
        }
        let pending = self.hw_opening.take().is_some();
        if let Some(hw) = self.hw.take() {
            // Closing the decoder waits for its thread: not on the interface's time.
            let _ = std::thread::Builder::new().name("searsub-hw-close".to_owned()).spawn(move || drop(hw));
        }
        if pending || self.overlay_size != (0, 0) {
            let _ = self.worker.set_overlay_mode(None);
        }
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
        if let (Some(player), Some(buffer)) = (self.player.as_mut(), self.playback_audio.as_ref()) {
            player.play(&slice_audio(buffer, time)?)?;
        }
        self.base = time;
        self.started = Some(Instant::now());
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
                if self.player.is_some() && self.playback_audio.is_some() {
                    if self.resume_in_place {
                        // Pause without jumps: audio continues where it was.
                        if let Some(player) = self.player.as_mut() {
                            player.resume();
                        }
                    } else {
                        // There was a jump (click on a line, frame step…): the pending audio
                        // belongs to the old position, so it restarts from here.
                        return self.play_from(self.paused_at);
                    }
                } else {
                    self.base = self.paused_at;
                    self.started = Some(Instant::now());
                }
                self.state = PlayState::Playing;
                Ok(())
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
            self.resume_in_place = true;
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
        let target = (current + delta).clamp(0, self.info.frames.saturating_sub(1) as i64) as usize;
        if let Some(time) = self.frame_time(target) {
            self.paused_at = time;
            self.resume_in_place = false;
            self.state = PlayState::Paused;
            self.force_frame();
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

    /// Frame a subtitle layer rendered at `time` belongs to (an override may have moved the timecodes a little, never
    /// by a frame). `None` without timecodes.
    pub fn layer_frame_at(&self, time: Time) -> Option<usize> {
        layer_frame(&self.original_timecodes, time)
    }

    /// Frame of a picture the direct player delivered with PTS `pts`. `None` without timecodes.
    pub fn picture_frame_at(&self, pts: Time) -> Option<usize> {
        picture_frame(&self.original_timecodes, pts)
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
        self.info.timecodes = timecodes;
        self.timecodes_override = true;
        self.last_requested = None;
        Ok(())
    }

    /// Restores the original timecodes from the file.
    pub fn clear_timecodes(&mut self) {
        self.info.timecodes = self.original_timecodes.clone();
        self.timecodes_override = false;
        self.last_requested = None;
    }

    /// Is a timecode override active?
    pub fn has_timecodes_override(&self) -> bool {
        self.timecodes_override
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
            override_active: self.timecodes_override,
        }
    }

    /// Writes the current timecodes: v2 with the real PTS or v1 CFR with `fps`.
    pub fn write_timecodes(&self, path: &Path, fps: Option<f64>) -> Result<()> {
        match fps {
            Some(fps) => searsub_media::write_timecodes_v1_cfr(path, fps),
            None => searsub_media::write_timecodes_v2(path, &self.info.timecodes),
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
        if self.info.color.hdr != searsub_contracts::HdrKind::None || self.info.width == 0 {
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
        if self.info.color.hdr != searsub_contracts::HdrKind::None || self.info.width == 0 {
            return;
        }
        self.overlay_size = preview_dims(self.info.width, self.info.height, preview_width);
        if self.worker.set_overlay_mode(Some(self.overlay_size)).is_err() {
            return;
        }
        let path = self.info.path.clone();
        // Where the video is: the decoder starts there instead of at frame 0.
        let number = self.frame_number_at(self.position());
        let start_us = self.frame_time(number).map_or(self.position().0, |time| time.0);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("searsub-hw-open".to_owned()).spawn(move || {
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
        if self.hw.take().is_some() || pending {
            let _ = self.worker.set_overlay_mode(None);
            self.force_frame();
        }
    }

    /// The direct player serves the picture, or is about to (its decoder is opening).
    pub fn direct_active(&self) -> bool {
        self.hw.is_some() || self.hw_opening.is_some()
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
    pub fn take_overlay(&self) -> Option<(Time, searsub_contracts::Overlay)> {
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
        let message = self.hw.as_ref()?.take_error()?;
        self.disable_direct();
        Some(message)
    }

    /// Requests the frame for `time` if its number changed since the last request.
    pub fn request_frame_at(&mut self, time: Time) -> Result<()> {
        let number = self.frame_number_at(time);
        if let Some(hw) = self.hw.as_ref() {
            // The video is served by the direct player; the video thread only computes the subtitles for that frame.
            hw.set_target(self.frame_time(number).map_or(time.0, |t| t.0));
            hw.set_playing(self.state == PlayState::Playing);
            if self.last_requested != Some(number) {
                self.worker.request_frame(self.frame_time(number).unwrap_or(time))?;
                self.last_requested = Some(number);
            }
            return Ok(());
        }
        if self.last_requested != Some(number) {
            self.worker.request_frame(time)?;
            self.last_requested = Some(number);
        }
        Ok(())
    }

    /// Requests the frame at the current position.
    pub fn request_current_frame(&mut self) -> Result<()> {
        self.request_frame_at(self.position())
    }

    /// Forces the next request to be sent even if the number does not change.
    pub fn force_frame(&mut self) {
        self.last_requested = None;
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
        let mut media = searsub_media::FfmsMediaService::new()?;
        media.open(&self.info.path, cache_dir, cancel)?;
        let out_rate = self
            .player
            .as_ref()
            .map(|p| p.sample_rate())
            .or_else(searsub_platform::audio::default_output_sample_rate);
        self.playback_audio = match out_rate {
            Some(rate) => Some(media.audio(track_index, rate, cancel)?),
            None => None,
        };
        let analysis_buf = media.audio(track_index, ANALYSIS_SAMPLE_RATE, cancel)?;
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
        let was_playing = self.is_playing();
        let current_pos = self.position();
        if was_playing {
            self.pause();
        }
        let mut player = AudioPlayer::open_default()?;
        player.set_volume(volume);
        let device_name = player.device_name().to_owned();
        let new_rate = player.sample_rate();
        let needs_redecode = self
            .playback_audio
            .as_ref()
            .is_some_and(|buf| buf.sample_rate != new_rate);
        if needs_redecode {
            if let Some(track) = self.active_audio_track {
                let mut media = searsub_media::FfmsMediaService::new()?;
                media.open(&self.info.path, cache_dir, cancel)?;
                self.playback_audio = Some(media.audio(track, new_rate, cancel)?);
            }
        }
        self.player = Some(player);
        if was_playing {
            self.play_from(current_pos)?;
        }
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
    /// Last `(uid, revision)` that autosave already wrote or considered saved.
    last_autosave_key: Option<(u64, u64)>,
}

/// Default maximum preview width: a 4K is delivered at 1920 and costs four times less to process.
pub const DEFAULT_PREVIEW_WIDTH: u32 = 1920;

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

/// Video opening in progress on the `searsub-open-video` thread.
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
    /// Position to go to when the video finishes opening (active line saved in the project).
    pending_seek: Option<Time>,
    /// Videos of other tabs that stay open so that switching back is instant (least recently used first).
    parked_videos: Vec<ParkedVideo>,
    /// Parked tabs, in visual order, not counting the active one (which lives in `project` and `selection`).
    tabs: Vec<ParkedTab>,
    /// Visual position of the active tab (0 if there is none).
    active_tab: usize,
    cancel: Cancellation,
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
            pending_seek: None,
            parked_videos: Vec::new(),
            tabs: Vec::new(),
            active_tab: 0,
            cancel: Cancellation::default(),
        }
    }

    fn cache_dir() -> PathBuf {
        match searsub_platform::paths::cache_dir() {
            Ok(path) => path,
            Err(_) => std::env::temp_dir().join("searsub-cache"),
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
        self.quiet_open = false;
        self.cancel_open_video();
        self.cancel_audio_load();
        let path = path.to_path_buf();
        // The active document becomes the one for this video (switching back to its tab reopens it).
        if let Some(project) = self.project.as_mut() {
            project.video = Some(path.clone());
        }
        self.prune_parked_videos();
        let cancel = Cancellation::default();
        let thread_path = path.clone();
        let thread_cancel = cancel.clone();
        let cache = Self::cache_dir();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("searsub-open-video".to_owned())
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
        let cancel = Cancellation::default();
        let thread_cancel = cancel.clone();
        let cache = Self::cache_dir();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("snapcue-audio".to_owned())
            .spawn(move || {
                match load_audio_buffers(&path, &cache, track, &thread_cancel) {
                    // Cancelled (another video or another track): discarded without notice.
                    Err(Error::Cancelled) => {}
                    result => {
                        let _ = tx.send(result.map_err(|e| e.to_string()));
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
        searsub_media::indexing_percent()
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
                    eprintln!("searsub: no audio output ({e}); playing without sound");
                    None
                }
            }
        } else {
            None
        };
        let video = VideoState::from_prepared(prepared, player)?;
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
        // The pending position is the start of a line: the first frame that shows it, not the instant itself (which
        // usually falls between two frames and would park the video on the one before the line appears).
        if let Some(time) = self.pending_seek.take() {
            let time = self.line_start_seek_time(time);
            if let Some(video) = self.video.as_mut() {
                let _ = video.seek(time);
            }
        }
        self.video_generation = self.video_generation.wrapping_add(1);
        mark("done");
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
        if project.format == SubFormat::Srt {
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
        let path = video.info().path.clone();
        if !self.video_wanted_by_a_tab(&path) {
            return;
        }
        video.park();
        self.parked_videos.retain(|parked| !same_file(&parked.video.info().path, &path));
        self.parked_videos.push(ParkedVideo { video, embedded: std::mem::take(&mut self.embedded) });
        while self.parked_videos.len() > MAX_PARKED_VIDEOS {
            self.parked_videos.remove(0);
        }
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
        let ParkedVideo { video, embedded } = self.parked_videos.remove(index);
        // Whatever was being opened or decoded for the tab we leave is no longer wanted.
        if let Some(opening) = self.opening.take() {
            opening.cancel.cancel();
        }
        self.cancel_audio_load();
        self.quiet_open = true;
        self.embedded_job = None;
        let first_track = video.info().audio_tracks.first().map(|t| t.index);
        let needs_audio = !video.has_audio_buffer() && first_track.is_some();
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
    /// Today it is not tab-aware: installs the document in the active tab with
    /// `set_project`, so it replaces the active document (same as `open_subtitles`).
    /// Integrating it with tabs (open in a new tab) is left for the end.
    fn open_extracted_subtitles(&mut self, job: &EmbeddedJob, extracted: crate::mkv::ExtractedSubs) -> Result<()> {
        let format = if extracted.codec == crate::mkv::SubCodec::Ass {
            SubFormat::Ass
        } else {
            SubFormat::Srt
        };
        let mut doc = match format {
            SubFormat::Ass => parse_ass(&extracted.text)?,
            SubFormat::Srt => parse_srt(&extracted.text)?,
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
        self.fit_srt_to_video();
        self.sync_subtitles();
        self.status = tf!("Subtítulos abiertos: {path}", path = path.display());
        self.apply_ass_hint(path);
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
                    self.pending_seek = self
                        .document()
                        .and_then(|d| d.lines.iter().find(|l| l.id == id))
                        .map(|l| l.start);
                    if self.video.is_some() {
                        if let Some(time) = self.pending_seek.take() {
                            let time = self.line_start_seek_time(time);
                            if let Some(video) = self.video.as_mut() {
                                let _ = video.seek(time);
                            }
                        }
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
    }

    /// Leaves the video of the active document open: if the document stores one different from the one open (or opening)
    /// it opens it; if it stores none, it adopts the current one.
    pub fn sync_video_with_document(&mut self) {
        let current = self.video.as_ref().map(|v| v.info().path.clone());
        let opening = self.opening.as_ref().map(|o| o.path.clone());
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
        for request in searsub_platform::fonts::style_fonts(doc) {
            if !fonts_used.contains(&request.family) {
                fonts_used.push(request.family);
            }
        }
        let mut fonts_missing: Vec<String> = Vec::new();
        if let Ok(requests) = searsub_platform::fonts::missing_fonts(doc) {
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
        let ass = write_ass(project.editor.document(), false);
        project.last_synced = Some(key);
        if let Some(video) = self.video.as_mut() {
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
        if searsub_editor::upsert_style(&mut document.sections, style_line.to_owned()).is_err() {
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
        searsub_ai::whisper::to_mono_16k(buffer.samples.as_slice(), buffer.channels, buffer.sample_rate)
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
    pub fn sort_lines_by(&mut self, key: searsub_editor::LineSort, descending: bool) -> bool {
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
        searsub_editor::ass::lines_to_text(&self.clipboard)
    }

    /// Replaces the internal clipboard with the `Dialogue:` / `Comment:` lines found in `text` (the system clipboard).
    /// Returns how many were read; the clipboard is left untouched when there are none.
    pub fn load_clipboard_text(&mut self, text: &str) -> usize {
        let lines = searsub_editor::ass::text_to_lines(text);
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
            let edits: Vec<(u64, searsub_editor::PastedContent)> = ids
                .iter()
                .enumerate()
                .filter_map(|(index, id)| {
                    let source = clipboard.get(index).or(clipboard.last())?;
                    Some((
                        *id,
                        searsub_editor::PastedContent {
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
        query: &searsub_editor::SearchQuery,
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
        query: &searsub_editor::SearchQuery,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let lines = self
            .document()
            .ok_or_else(|| error(t!("búsqueda: no hay documento abierto")))?
            .lines
            .clone();
        let matches = searsub_editor::find_all(&lines, query, only)?;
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
        query: &searsub_editor::SearchQuery,
        forward: bool,
    ) -> Result<usize> {
        self.select_match_step_in(query, forward, None)
    }

    /// Like [`Self::select_match_step`], limited to `only` when it is `Some` (the selection scope).
    pub fn select_match_step_in(
        &mut self,
        query: &searsub_editor::SearchQuery,
        forward: bool,
        only: Option<&[u64]>,
    ) -> Result<usize> {
        let lines = self
            .document()
            .ok_or_else(|| error(t!("búsqueda: no hay documento abierto")))?
            .lines
            .clone();
        let matches = searsub_editor::find_all(&lines, query, only)?;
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
        query: &searsub_editor::SearchQuery,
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
        query: &searsub_editor::SearchQuery,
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
        query: &searsub_editor::SearchQuery,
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
        let Some(from) = self.project.as_ref().map(|project| project.editor.document().clone()) else {
            return false;
        };
        let done = self.project.as_mut().is_some_and(|project| project.editor.undo());
        if !done {
            return false;
        }
        let to = self
            .project
            .as_ref()
            .expect("el proyecto sigue abierto")
            .editor
            .document()
            .clone();
        let bookmark = self
            .project
            .as_ref()
            .and_then(|project| project.editor.undone_selection());
        if let Some(bookmark) = bookmark {
            self.preview = None;
            if let Some(project) = self.project.as_mut() {
                project.last_synced = None;
            }
            self.restore_selection_bookmark(&bookmark);
        } else {
            self.reconcile_selection(&from, &to);
        }
        self.status = t!("Deshecho").to_owned();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(from) = self.project.as_ref().map(|project| project.editor.document().clone()) else {
            return false;
        };
        let done = self.project.as_mut().is_some_and(|project| project.editor.redo());
        if !done {
            return false;
        }
        let to = self
            .project
            .as_ref()
            .expect("el proyecto sigue abierto")
            .editor
            .document()
            .clone();
        let bookmark = self
            .project
            .as_ref()
            .and_then(|project| project.editor.redone_selection());
        if let Some(bookmark) = bookmark {
            self.preview = None;
            if let Some(project) = self.project.as_mut() {
                project.last_synced = None;
            }
            self.restore_selection_bookmark(&bookmark);
        } else {
            self.reconcile_selection(&from, &to);
        }
        self.status = t!("Rehecho").to_owned();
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
    /// Clears the preview and forces the ASS to be resent.
    fn reconcile_selection(&mut self, from: &Document, to: &Document) {
        self.preview = None;
        if let Some(project) = self.project.as_mut() {
            project.last_synced = None;
        }
        if to.lines.is_empty() {
            self.selection.clear();
            return;
        }
        if let Some((_first, second)) = detect_split(from, to) {
            if to.lines.iter().any(|line| line.id == second) {
                self.selection.select(second, false);
                return;
            }
        }
        if let Some((first, _second)) = detect_split(to, from) {
            if to.lines.iter().any(|line| line.id == first) {
                self.selection.select(first, false);
                return;
            }
        }
        let live: BTreeSet<u64> = to.lines.iter().map(|line| line.id).collect();
        self.selection.selected.retain(|id| live.contains(id));
        if self.selection.active.is_some_and(|id| !live.contains(&id)) {
            let anchor = self
                .selection
                .active
                .and_then(|id| from.lines.iter().find(|line| line.id == id))
                .map(|line| line.start);
            match closest_line(&to.lines, anchor) {
                Some(id) => {
                    self.selection.active = Some(id);
                    self.selection.selected.insert(id);
                }
                None => self.selection.active = None,
            }
        }
        if self.selection.anchor.is_some_and(|id| !live.contains(&id)) {
            self.selection.anchor = self.selection.active.filter(|id| live.contains(id));
        }
    }

    /// `Style:` lines of the document (without the prefix), for the style manager.
    pub fn style_lines(&self) -> Vec<String> {
        self.project
            .as_ref()
            .map(|p| searsub_editor::style_lines(&p.editor.document().sections))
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
            .map(|p| searsub_editor::style_names(&p.editor.document().sections))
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
        let _ = ProjectFile::new(&path).discard_autosave();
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
    pub fn tick_autosave(&mut self) -> bool {
        let mut wrote_any = false;
        for tab in &mut self.tabs {
            match tick_project_autosave(&mut tab.project) {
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
        match tick_project_autosave(project) {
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
        let path = self.project.as_ref()?.path.as_ref()?;
        let file = ProjectFile::new(path);
        if file.has_autosave() && file.autosave_newer_than_project() {
            Some(file.autosave_path())
        } else {
            None
        }
    }

    /// Recovers the autosave draft (left pending save).
    pub fn recover_autosave(&mut self) -> Result<()> {
        let Some(project) = self.project.as_mut() else {
            return Err(error(t!("No hay proyecto")));
        };
        let path = project
            .path
            .clone()
            .ok_or_else(|| error(t!("El proyecto no tiene ruta")))?;
        let file = ProjectFile::new(&path);
        let doc = file
            .load_autosave()?
            .ok_or_else(|| error(t!("No hay borrador de autosalvado")))?;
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

    /// Discards the autosave draft.
    pub fn discard_autosave(&mut self) -> Result<()> {
        let Some(project) = self.project.as_ref() else {
            return Ok(());
        };
        let Some(path) = project.path.clone() else {
            return Ok(());
        };
        ProjectFile::new(&path).discard_autosave()?;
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
        let timecodes = searsub_media::parse_timecodes_for_frames(&text, frames)?;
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
        let installed = searsub_platform::fonts::installed_fonts()?;
        let installed_total = installed.len();
        let Some(doc) = self.document() else {
            return Ok(FontAuditReport {
                entries: Vec::new(),
                missing_count: 0,
                installed_total,
            });
        };
        let requests = searsub_platform::fonts::style_fonts(doc);
        let mut entries = Vec::with_capacity(requests.len());
        let mut missing_count = 0usize;
        for req in requests {
            let found =
                searsub_platform::fonts::find_font(&installed, &req.family, req.bold, req.italic);
            if found.is_none() {
                missing_count += 1;
            }
            entries.push(FontAuditEntry {
                family: req.family,
                bold: req.bold,
                italic: req.italic,
                installed_file: found.map(|f| f.file.clone()),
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
        let copied = searsub_platform::fonts::collect_fonts(&doc, out_dir)?;
        let missing = searsub_platform::fonts::missing_fonts(&doc)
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
        if video.info().color.hdr == searsub_contracts::HdrKind::None {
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
        self.sync_subtitles();
        self.status = t!("Proyecto nuevo.").to_owned();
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
        self.fit_srt_to_video();
        self.sync_subtitles();
        self.status = tf!("Subtítulos abiertos: {path}", path = path.display());
        self.apply_ass_hint(path);
        Ok(index)
    }

    /// Switches to the tab at visual position `index`. Returns `false` if it does not exist or is already
    /// active. The visual order does not change.
    pub fn switch_tab(&mut self, index: usize) -> bool {
        if index >= self.tab_count() || index == self.active_tab() {
            return false;
        }
        let all = self.detach_all();
        self.attach(all, index);
        self.sync_subtitles();
        self.sync_video_with_document();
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
        let mut all = self.detach_all();
        drop(all.remove(index));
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
        self.sync_subtitles();
        self.sync_video_with_document();
        self.say(StatusKind::Info, format!("Pestaña cerrada: {title}"));
        CloseTab::Closed
    }

    /// Documents in visual order, with `true` on the active one.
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
fn tick_project_autosave(project: &mut ProjectState) -> Result<bool> {
    if !project.editor.is_modified() {
        return Ok(false);
    }
    let Some(path) = project.path.clone() else {
        return Ok(false);
    };
    let key = (project.uid, project.editor.document().revision);
    if project.last_autosave_key == Some(key) {
        return Ok(false);
    }
    let same_document = project.last_autosave_key.map(|(uid, _)| uid) == Some(project.uid);
    let file = ProjectFile::new(&path);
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
        SubFormat::Srt => {
            let (text, warnings) = write_srt(project.editor.document());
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

