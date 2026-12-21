//! Playback engine: decoding + cache + subtitle rendering.
//!
//! `PlaybackEngine` composes a `MediaService` (real FFMS2 by default) with an
//! optional `SubtitleRenderer` (libass) and resolves the frame corresponding
//! to a time using the real PTS timecodes (VFR-safe): the frame number
//! is never used as a time.

use snapcue_contracts::{
    AudioBuffer, Cancellation, MediaInfo, MediaService, Overlay, Result, SubtitleRenderer, Time, VideoFrame,
};
use std::path::Path;
use std::sync::Arc;

/// Open media plus an optional subtitle renderer.
pub struct PlaybackEngine {
    media: Box<dyn MediaService>,
    renderer: Option<Box<dyn SubtitleRenderer>>,
    info: MediaInfo,
    ass: String,
    /// Layer mode: the engine does not deliver video, only the subtitle layer at this size (the video is drawn on the GPU).
    overlay_size: Option<(u32, u32)>,
    /// The displayed picture and the following one. The service only reuses a
    /// buffer if every consumer (including screenshots and OCR) has let it go.
    playback_pixels: [Option<Arc<[u8]>>; 2],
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
            playback_pixels: [None, None],
        })
    }

    /// Opens with the real services (FFMS2 + libass).
    ///
    /// libass is optional: without the DLL the app opens the video and warns about it (the
    /// subtitles are not drawn) instead of blocking startup; `has_subtitle_renderer`
    /// lets the UI show it.
    pub fn open_default(path: &Path, cache_dir: &Path, cancel: &Cancellation) -> Result<Self> {
        let mut media = snapcue_media::FfmsMediaService::new()?;
        media.reuse_timeline(true);
        let media: Box<dyn MediaService> = Box::new(media);
        let renderer: Option<Box<dyn SubtitleRenderer>> =
            match snapcue_render::LibassRenderer::new() {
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
    pub(crate) fn replace_timecodes(&mut self, timecodes: Vec<Time>) {
        self.info.timecodes = timecodes;
    }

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
        let frame = self.media.preview_frame(number)?;
        self.render_preview(frame, pts)
    }

    /// Streaming has one outstanding request from the presentation clock. The frame is
    /// disposable, so libass can paint directly into it without touching seek history.
    pub(crate) fn playback_at(&mut self, time: Time) -> Result<VideoFrame> {
        let number = self.frame_number_at(time);
        let pts = self.frame_time(number).unwrap_or(time);
        let spare = self.playback_pixels[0].take();
        let mut frame = self.media.playback_frame(number, spare)?;
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_storage_size(self.info.width, self.info.height);
            frame = renderer.render_owned(frame, &self.ass, pts)?;
        }
        self.playback_pixels[0] = self.playback_pixels[1].take();
        self.playback_pixels[1] = Some(frame.rgba.clone());
        Ok(frame)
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
        let frame = self.media.frame(number)?;
        self.render_preview(frame, time)
    }

    fn render_preview(&mut self, frame: VideoFrame, time: Time) -> Result<VideoFrame> {
        self.playback_pixels = [None, None];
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
        self.media.preview_frame(number).map(|_| ())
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
        self.playback_pixels = [None, None];
        self.overlay_size = size;
        if size.is_some() {
            // Another decoder serves the picture: this one's reference frames are not needed (it reopens on demand).
            self.media.release_video_decoder();
        }
    }

    pub fn overlay_mode(&self) -> Option<(u32, u32)> {
        self.overlay_size
    }

    /// The tab keeps its index and timecodes. The active document will send its current script on return.
    pub(crate) fn park(&mut self) {
        self.playback_pixels = [None, None];
        self.overlay_size = None;
        self.media.release_video_decoder();
        self.ass = String::new();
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
        provider: snapcue_render::FontProvider,
        fonts_dir: Option<std::path::PathBuf>,
    ) -> Result<()> {
        let options = snapcue_render::RenderOptions {
            provider,
            fonts_dir,
            ..snapcue_render::RenderOptions::default()
        };
        let renderer = snapcue_render::LibassRenderer::with_options(options)?;
        self.renderer = Some(Box::new(renderer));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::{MockMedia, Time};
    use std::path::Path;

    /// MockMedia: 240 frames at 24 fps, PTS = n·1e6/24 µs, duration 10 s.
    fn mock_engine() -> PlaybackEngine {
        let media: Box<dyn MediaService> = Box::new(MockMedia::default());
        PlaybackEngine::open(
            media,
            None,
            Path::new("memoria"),
            Path::new("cache"),
            &Cancellation::default(),
        )
        .unwrap()
    }

    #[test]
    fn frame_number_follows_timecodes() {
        let engine = mock_engine();
        assert_eq!(engine.frame_number_at(Time(0)), 0);
        assert_eq!(engine.frame_number_at(Time(-5)), 0, "antes del inicio");
        assert_eq!(engine.frame_number_at(Time(41_000)), 0, "f1=41_666");
        assert_eq!(engine.frame_number_at(Time(41_666)), 1);
        assert_eq!(engine.frame_number_at(Time(100_000)), 2, "f3=125_000");
        assert_eq!(engine.frame_number_at(Time(9_958_333)), 239);
        assert_eq!(engine.frame_number_at(Time(60_000_000)), 239, "fin de medio");
    }

    #[test]
    fn frame_at_decodes_expected_number() {
        let mut engine = mock_engine();
        let frame = engine.frame_at(Time(100_000)).unwrap();
        assert_eq!(frame.number, 2);
        assert_eq!(frame.pts, Time(83_333));
        let frame = engine.frame(7).unwrap();
        assert_eq!(frame.number, 7);
        assert_eq!(frame.pts, Time(7 * 1_000_000 / 24));
    }

    #[test]
    fn without_renderer_frames_pass_through() {
        let mut engine = mock_engine();
        assert!(!engine.has_subtitle_renderer());
        engine.set_subtitles("no usado sin renderer");
        assert_eq!(engine.subtitles(), "no usado sin renderer");
        let base = engine.frame_at(Time(0)).unwrap();
        assert_eq!(base.number, 0);
        assert_eq!(base.rgba.len(), base.stride * base.height as usize);
    }

    #[test]
    fn keyframe_navigation_uses_real_pts() {
        let engine = mock_engine(); // MockMedia: keyframes [0, 120] at 24 fps
        assert_eq!(engine.frame_time(3), Some(Time(125_000)));
        assert_eq!(engine.frame_time(240), None, "no hay fotograma 240");

        assert_eq!(engine.next_keyframe(Time(0)), Some(120), "el 0 no es 'siguiente'");
        assert_eq!(engine.next_keyframe(Time(4_999_999)), Some(120));
        assert_eq!(engine.next_keyframe(Time(5_000_000)), None);

        assert_eq!(engine.previous_keyframe(Time(5_000_001)), Some(120));
        assert_eq!(engine.previous_keyframe(Time(5_000_000)), Some(0));
        assert_eq!(engine.previous_keyframe(Time(0)), None);
    }

    /// Test renderer: records the storage received and returns the frame intact.
    struct RecordStorage(std::sync::Arc<std::sync::Mutex<Option<(u32, u32)>>>);

    impl SubtitleRenderer for RecordStorage {
        fn render(&mut self, frame: &VideoFrame, _: &str, _: Time) -> Result<VideoFrame> {
            Ok(frame.clone())
        }

        fn set_storage_size(&mut self, width: u32, height: u32) {
            *self.0.lock().unwrap() = Some((width, height));
        }
    }

    #[test]
    fn scaled_preview_renders_with_the_native_storage_size() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let media: Box<dyn MediaService> = Box::new(MockMedia::default());
        let renderer: Box<dyn SubtitleRenderer> = Box::new(RecordStorage(seen.clone()));
        let mut engine = PlaybackEngine::open(
            media,
            Some(renderer),
            Path::new("memoria"),
            Path::new("cache"),
            &Cancellation::default(),
        )
        .unwrap();
        engine.set_preview_max_width(160);
        let frame = engine.frame(3).unwrap();
        assert_eq!((frame.width, frame.height), (160, 90), "fotograma reducido");
        assert_eq!(*seen.lock().unwrap(), Some((640, 360)), "almacenamiento nativo");
        assert_eq!(engine.info().width, 640, "MediaInfo sin cambios");

        engine.set_preview_max_width(0);
        let frame = engine.frame(3).unwrap();
        assert_eq!((frame.width, frame.height), (640, 360));
    }

    #[test]
    fn audio_forwards_to_media_service() {
        let mut engine = mock_engine();
        // The simulated media has no audio: the service error must come through.
        assert!(engine.audio(0, 48_000, &Cancellation::default()).is_err());
    }
}
