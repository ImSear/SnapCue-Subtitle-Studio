//! Playback engine: decoding + cache + subtitle rendering.
//!
//! `PlaybackEngine` composes a `MediaService` (real FFMS2 by default) with an
//! optional `SubtitleRenderer` (libass) and resolves the frame corresponding
//! to a time using the real PTS timecodes (VFR-safe): the frame number
//! is never used as a time.

use searsub_contracts::{
    AudioBuffer, Cancellation, MediaInfo, MediaService, Overlay, Result, SubtitleRenderer, Time, VideoFrame,
};
use std::path::Path;

/// Open media plus an optional subtitle renderer.
pub struct PlaybackEngine {
    media: Box<dyn MediaService>,
    renderer: Option<Box<dyn SubtitleRenderer>>,
    info: MediaInfo,
    ass: String,
    /// Layer mode: the engine does not deliver video, only the subtitle layer at this size (the video is drawn on the GPU).
    overlay_size: Option<(u32, u32)>,
}

impl PlaybackEngine {
    /// Opens `path` with the given services. `cancel` aborts indexing/decoding.
    pub fn open(
        mut media: Box<dyn MediaService>,
        renderer: Option<Box<dyn SubtitleRenderer>>,
        path: &Path,
        cache_dir: &Path,
        cancel: &Cancellation,
    ) -> Result<Self> {
        let info = media.open(path, cache_dir, cancel)?;
        Ok(Self {
            media,
            renderer,
            info,
            ass: String::new(),
            overlay_size: None,
        })
    }

    /// Opens with the real services (FFMS2 + libass).
    ///
    /// libass is optional: without the DLL the app opens the video and warns about it (the
    /// subtitles are not drawn) instead of blocking startup; `has_subtitle_renderer`
    /// lets the UI show it.
    pub fn open_default(path: &Path, cache_dir: &Path, cancel: &Cancellation) -> Result<Self> {
        let media: Box<dyn MediaService> = Box::new(searsub_media::FfmsMediaService::new()?);
        let renderer: Option<Box<dyn SubtitleRenderer>> =
            match searsub_render::LibassRenderer::new() {
                Ok(renderer) => Some(Box::new(renderer)),
                Err(e) => {
                    eprintln!("app: libass unavailable ({e}); video without subtitles");
                    None
                }
            };
        Self::open(media, renderer, path, cache_dir, cancel)
    }

    pub fn info(&self) -> &MediaInfo {
        &self.info
    }

    pub fn duration(&self) -> Time {
        self.info.duration
    }

    pub fn has_subtitle_renderer(&self) -> bool {
        self.renderer.is_some()
    }

    /// Audio decoded at the requested rate (for `AudioPlayer::sample_rate`).
    pub fn audio(&mut self, track: i32, rate: u32, cancel: &Cancellation) -> Result<AudioBuffer> {
        self.media.audio(track, rate, cancel)
    }

    /// Last frame with PTS ≤ `time` (0 if the time precedes the start).
    pub fn frame_number_at(&self, time: Time) -> usize {
        let timecodes = &self.info.timecodes;
        if timecodes.is_empty() {
            return 0;
        }
        match timecodes.binary_search(&time) {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) => index - 1,
        }
    }

    /// Time (real PTS) of frame `number`, if it exists.
    pub fn frame_time(&self, number: usize) -> Option<Time> {
        self.info.timecodes.get(number).copied()
    }

    /// First keyframe with a PTS strictly after `time`.
    pub fn next_keyframe(&self, time: Time) -> Option<usize> {
        self.info
            .keyframes
            .iter()
            .copied()
            .find(|number| self.frame_time(*number).is_some_and(|pts| pts > time))
    }

    /// Keyframe with a PTS strictly before `time`.
    pub fn previous_keyframe(&self, time: Time) -> Option<usize> {
        self.info
            .keyframes
            .iter()
            .rev()
            .copied()
            .find(|number| self.frame_time(*number).is_some_and(|pts| pts < time))
    }

    /// Decodes (with cache) the frame at the given time and draws the
    /// current subtitles.
    pub fn frame_at(&mut self, time: Time) -> Result<VideoFrame> {
        let number = self.frame_number_at(time);
        // Subtitles are drawn with the frame's PTS, not the clock: this way a line that starts at
        // frame N is seen exactly from N, also during playback.
        let pts = self.frame_time(number).unwrap_or(time);
        self.render_number(number, pts)
    }

    /// Decodes by frame number (the frame's PTS is the time
    /// for subtitle rendering).
    pub fn frame(&mut self, number: usize) -> Result<VideoFrame> {
        let time = self
            .info
            .timecodes
            .get(number)
            .copied()
            .unwrap_or(Time(0));
        self.render_number(number, time)
    }

    fn render_number(&mut self, number: usize, time: Time) -> Result<VideoFrame> {
        let frame = self.media.frame(number)?;
        match self.renderer.as_mut() {
            Some(renderer) => {
                // libass's storage is the native video size, even when the frame
                // comes scaled by the preview (so the borders do not change thickness).
                renderer.set_storage_size(self.info.width, self.info.height);
                renderer.render(&frame, &self.ass, time)
            }
            None => Ok(frame),
        }
    }

    /// Decodes a frame only to warm it in the service's cache
    /// (without subtitle rendering). Used by the video worker when preloading.
    pub fn prefetch(&mut self, number: usize) -> Result<()> {
        self.media.frame(number).map(|_| ())
    }

    /// Replaces the full ASS text (after each edit of the document).
    pub fn set_subtitles(&mut self, ass: impl Into<String>) {
        self.ass = ass.into();
    }

    pub fn subtitles(&self) -> &str {
        &self.ass
    }

    /// Enables or disables HDR → SDR tone mapping and sets the source peak (only if the file does not declare it).
    pub fn set_tone_mapping(&mut self, enabled: bool, peak_nits: f32) {
        self.media.set_tone_mapping(enabled, peak_nits);
    }

    /// Maximum width of the scaled preview (0 = full size). Frames requested
    /// afterwards come out at that size; `info()` still reports the full dimensions.
    pub fn set_preview_max_width(&mut self, max_width: u32) {
        self.media.set_preview_max_width(max_width);
    }

    /// Enables or disables layer mode (`None` = the engine delivers frames with the subtitles blended in).
    pub fn set_overlay_mode(&mut self, size: Option<(u32, u32)>) {
        self.overlay_size = size;
        if size.is_some() {
            // Another decoder serves the picture: this one's reference frames are not needed (it reopens on demand).
            self.media.release_video_decoder();
        }
    }

    pub fn overlay_mode(&self) -> Option<(u32, u32)> {
        self.overlay_size
    }

    /// Subtitle layer at the instant `time` at the layer mode's size (nothing if there is no renderer).
    pub fn overlay_at(&mut self, time: Time) -> Result<Overlay> {
        let Some((width, height)) = self.overlay_size else {
            return Ok(Overlay::Empty);
        };
        match self.renderer.as_mut() {
            Some(renderer) => {
                renderer.set_storage_size(self.info.width, self.info.height);
                // Same as `render_number`: the subtitles are evaluated in milliseconds of the requested instant.
                renderer.render_overlay(width, height, &self.ass, time)
            }
            None => Ok(Overlay::Empty),
        }
    }

    /// Replaces the subtitle renderer on the fly.
    pub fn set_renderer(&mut self, renderer: Option<Box<dyn SubtitleRenderer>>) {
        self.renderer = renderer;
    }

    /// Recreates the libass renderer with the given font provider and
    /// additional folder, without reopening or reindexing the video.
    pub fn set_font_provider(
        &mut self,
        provider: searsub_render::FontProvider,
        fonts_dir: Option<std::path::PathBuf>,
    ) -> Result<()> {
        let options = searsub_render::RenderOptions {
            provider,
            fonts_dir,
            ..searsub_render::RenderOptions::default()
        };
        let renderer = searsub_render::LibassRenderer::with_options(options)?;
        self.renderer = Some(Box::new(renderer));
        Ok(())
    }
}

