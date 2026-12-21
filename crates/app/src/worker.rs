//! Video worker: decodes outside the UI thread.
//!
//! The UI must never block while decoding (`docs/IMPLEMENTATION.md`, line
//! 33). [`VideoWorker`] moves the [`PlaybackEngine`] to its own thread:
//!
//! - The UI requests the frame for a time (`request_frame`) and collects the
//!   latest ready one (`take_frame`) without blocking (requests are coalesced:
//!   the most recent always wins).
//! - The first paused request and consecutive forward requests can warm
//!   the next frames. A new request interrupts this speculative work.
//! - `set_subtitles` replaces the current ASS text; frames served from then on
//!   already carry the updated render.
//! - When it is dropped, `Shutdown` is sent and the thread is joined (no leaks).
//!
//! Every publish wakes the interface (`snapcue_contracts::wake`), so it draws the
//! result at once instead of polling on a timer. The publishing thread holds the
//! slot only to move a value in, so `take_*` lock it without a measurable wait
//! (a `try_lock` miss used to lose a result until the next unrelated repaint).

use crate::PlaybackEngine;
use snapcue_contracts::{error, t, Overlay, Result, Time, VideoFrame};
use std::{
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
};

/// Frames decoded ahead when prefetching (by default).
pub const DEFAULT_PREFETCH_FRAMES: usize = 2;

enum Command {
    Request(Time),
    Playback(Time),
    SetTimecodes(Vec<Time>),
    SetSubtitles(String),
    SetFontProvider(snapcue_render::FontProvider, Option<std::path::PathBuf>),
    SetToneMapping(bool, f32),
    SetPreviewWidth(u32),
    SetOverlayMode(Option<(u32, u32)>),
    Park,
    Shutdown,
}

#[derive(Default)]
struct SlotData {
    frame: Option<VideoFrame>,
    /// Last subtitle layer served (layer mode) and the instant it corresponds to.
    overlay: Option<(Time, Overlay)>,
    error: Option<String>,
}

#[derive(Default)]
struct Slot {
    data: Mutex<SlotData>,
}

impl Slot {
    fn publish_frame(&self, frame: VideoFrame) {
        if let Ok(mut data) = self.data.lock() {
            data.frame = Some(frame);
            data.error = None;
        }
        snapcue_contracts::wake::wake();
    }

    fn publish_error(&self, message: String) {
        if let Ok(mut data) = self.data.lock() {
            data.error = Some(message);
        }
        snapcue_contracts::wake::wake();
    }

    fn publish_overlay(&self, time: Time, overlay: Overlay) {
        if let Ok(mut data) = self.data.lock() {
            // "Unchanged" with respect to the previous one must not overwrite a layer the UI has not yet collected.
            let overlay = match (data.overlay.take(), overlay) {
                (Some((_, pending)), Overlay::Unchanged) if pending != Overlay::Unchanged => pending,
                (_, new) => new,
            };
            data.overlay = Some((time, overlay));
            data.error = None;
        }
        snapcue_contracts::wake::wake();
    }

    fn take_overlay(&self) -> Option<(Time, Overlay)> {
        self.data.lock().ok().and_then(|mut data| data.overlay.take())
    }

    fn take_frame(&self) -> Option<VideoFrame> {
        self.data.lock().ok().and_then(|mut data| data.frame.take())
    }

    fn take_error(&self) -> Option<String> {
        self.data.lock().ok().and_then(|mut data| data.error.take())
    }
}

/// Decoding thread + subtitle rendering for the UI.
pub struct VideoWorker {
    commands: mpsc::Sender<Command>,
    slot: Arc<Slot>,
    join: Option<JoinHandle<()>>,
}

impl VideoWorker {
    /// Launches the thread with the default prefetch.
    pub fn spawn(engine: PlaybackEngine) -> Result<Self> {
        Self::spawn_with_prefetch(engine, DEFAULT_PREFETCH_FRAMES)
    }

    /// Launches the thread, decoding `prefetch` frames ahead.
    pub fn spawn_with_prefetch(engine: PlaybackEngine, prefetch: usize) -> Result<Self> {
        let (commands, rx) = mpsc::channel();
        let slot = Arc::new(Slot::default());
        let worker_slot = Arc::clone(&slot);
        let join = thread::Builder::new()
            .name("snapcue-video".to_owned())
            .spawn(move || run(engine, prefetch, rx, worker_slot))
            .map_err(|e| error(format!("no se pudo lanzar el hilo de vídeo: {e}")))?;
        Ok(Self {
            commands,
            slot,
            join: Some(join),
        })
    }

    /// Use the editor's timeline for frame selection and subtitle rendering.
    pub fn set_timecodes(&self, times: &[Time]) -> Result<()> {
        self.commands
            .send(Command::SetTimecodes(times.to_vec()))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Requests the frame at time `time` (does not block; the most recent wins).
    pub fn request_frame(&self, time: Time) -> Result<()> {
        self.commands
            .send(Command::Request(time))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// The presentation clock already requested the next frame in advance.
    pub fn request_playback(&self, time: Time) -> Result<()> {
        self.commands
            .send(Command::Playback(time))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Replaces the current ASS text for the next frames.
    pub fn set_subtitles(&self, ass: impl Into<String>) -> Result<()> {
        self.commands
            .send(Command::SetSubtitles(ass.into()))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Changes the libass font provider (and optional directory) on the
    /// render thread without reopening the video.
    pub fn set_font_provider(
        &self,
        provider: snapcue_render::FontProvider,
        fonts_dir: Option<std::path::PathBuf>,
    ) -> Result<()> {
        self.commands
            .send(Command::SetFontProvider(provider, fonts_dir))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Enables or disables HDR → SDR tone mapping on the decoding thread.
    pub fn set_tone_mapping(&self, enabled: bool, peak_nits: f32) -> Result<()> {
        self.commands
            .send(Command::SetToneMapping(enabled, peak_nits))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Maximum width of the scaled preview (0 = full) on the decoding thread.
    /// Frames served afterwards come out at that size (see `PlaybackEngine`).
    pub fn set_preview_max_width(&self, max_width: u32) -> Result<()> {
        self.commands
            .send(Command::SetPreviewWidth(max_width))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Layer mode: the thread stops decoding and serves only the subtitle layer of `size` (`None` = normal mode).
    pub fn set_overlay_mode(&self, size: Option<(u32, u32)>) -> Result<()> {
        self.commands
            .send(Command::SetOverlayMode(size))
            .map_err(|_| error(t!("reproductor de vídeo detenido")))
    }

    /// Last subtitle layer served, with its instant (consumes it).
    pub fn take_overlay(&self) -> Option<(Time, Overlay)> {
        self.slot.take_overlay()
    }

    /// Last frame served (or `None` if none is ready yet).
    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.slot.take_frame()
    }

    /// Last pending decoding/rendering error to be shown.
    pub fn take_error(&self) -> Option<String> {
        self.slot.take_error()
    }

    /// Release heavyweight resources in queue order, off the UI thread. A later request reopens the decoder.
    pub fn park(&self) {
        let _ = self.commands.send(Command::Park);
    }
}

impl Drop for VideoWorker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn apply(
    cmd: Command,
    engine: &mut PlaybackEngine,
    pending: &mut Option<(Time, bool)>,
    slot: &Slot,
) -> bool {
    match cmd {
        Command::Request(time) => {
            *pending = Some((time, false));
            true
        }
        Command::Playback(time) => {
            *pending = Some((time, true));
            true
        }
        Command::SetSubtitles(ass) => {
            engine.set_subtitles(ass);
            true
        }
        Command::SetFontProvider(provider, fonts_dir) => {
            if let Err(e) = engine.set_font_provider(provider, fonts_dir) {
                slot.publish_error(e.to_string());
            }
            true
        }
        Command::SetToneMapping(enabled, peak_nits) => {
            engine.set_tone_mapping(enabled, peak_nits);
            true
        }
        Command::SetPreviewWidth(max_width) => {
            engine.set_preview_max_width(max_width);
            true
        }
        Command::SetTimecodes(times) => {
            *pending = None;
            engine.replace_timecodes(times);
            if let Ok(mut data) = slot.data.lock() {
                data.frame = None;
                data.overlay = None;
            }
            true
        }
        Command::SetOverlayMode(size) => {
            engine.set_overlay_mode(size);
            true
        }
        Command::Park => {
            *pending = None;
            engine.park();
            if let Ok(mut data) = slot.data.lock() {
                *data = SlotData::default();
            }
            true
        }
        Command::Shutdown => false,
    }
}

/// Handles commands without blocking. `false` = the thread must finish.
fn drain(
    rx: &mpsc::Receiver<Command>,
    engine: &mut PlaybackEngine,
    pending: &mut Option<(Time, bool)>,
    slot: &Slot,
) -> bool {
    loop {
        match rx.try_recv() {
            Ok(cmd) => {
                if !apply(cmd, engine, pending, slot) {
                    return false;
                }
            }
            Err(mpsc::TryRecvError::Empty) => return true,
            Err(mpsc::TryRecvError::Disconnected) => return false,
        }
    }
}

fn prefetch_count(previous: Option<usize>, number: usize, bytes: usize, limit: usize) -> usize {
    // A 4K RGBA picture occupies almost half the cache. Reading N+1 after
    // a backward step or a jump would evict useful pictures and move the
    // decoder in the wrong direction.
    if previous.is_some_and(|prev| prev.checked_add(1) != Some(number)) {
        return 0;
    }
    let room = (snapcue_media::DEFAULT_FRAME_CACHE_BYTES / bytes.max(1)).saturating_sub(1);
    limit.min(room)
}

fn run(mut engine: PlaybackEngine, prefetch: usize, rx: mpsc::Receiver<Command>, slot: Arc<Slot>) {
    let mut pending = None;
    let mut previous = None;
    loop {
        if pending.is_none() {
            match rx.recv() {
                Ok(cmd) => {
                    if !apply(cmd, &mut engine, &mut pending, &slot) {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
        if !drain(&rx, &mut engine, &mut pending, &slot) {
            return;
        }
        let Some((time, playing)) = pending.take() else {
            continue;
        };
        if engine.overlay_mode().is_some() {
            previous = None;
            // Layer mode: the GPU draws the video; here only the subtitles are computed.
            match engine.overlay_at(time) {
                Ok(overlay) => slot.publish_overlay(time, overlay),
                Err(e) => slot.publish_error(e.to_string()),
            }
            continue;
        }
        if playing {
            previous = None;
            // The window asks for N+1 while displaying N. Extra speculative requests
            // would allocate more full-sized pictures and slow down rapid seeks.
            match engine.playback_at(time) {
                Ok(frame) => slot.publish_frame(frame),
                Err(e) => slot.publish_error(e.to_string()),
            }
            continue;
        }
        let ahead = match engine.frame_at(time) {
            Ok(frame) => {
                let count = prefetch_count(previous, frame.number, frame.rgba.len(), prefetch);
                previous = Some(frame.number);
                slot.publish_frame(frame);
                count
            }
            Err(e) => {
                slot.publish_error(e.to_string());
                continue;
            }
        };
        let base = engine.frame_number_at(time);
        let frames = engine.info().frames;
        for offset in 1..=ahead {
            // Any command supersedes speculative work. In particular a Park or a switch to
            // overlay mode must not immediately reopen the decoder that it just released.
            match rx.try_recv() {
                Ok(cmd) => {
                    if !apply(cmd, &mut engine, &mut pending, &slot) {
                        return;
                    }
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {}
            }
            let number = base + offset;
            if number >= frames {
                break;
            }
            let _ = engine.prefetch(number);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::{
        AudioBuffer, Cancellation, MediaInfo, MediaService, MockMedia, Time,
    };
    use std::{
        path::Path,
        thread::sleep,
        time::{Duration, Instant},
    };

    fn mock_engine() -> PlaybackEngine {
        PlaybackEngine::open(
            Box::new(MockMedia::default()),
            None,
            Path::new("memoria"),
            Path::new("cache"),
            &Cancellation::default(),
        )
        .unwrap()
    }

    #[test]
    fn a_reverse_step_or_jump_does_not_decode_an_unrequested_uhd_frame() {
        let bytes = 3840 * 2160 * 4;
        assert_eq!(prefetch_count(None, 160, bytes, 2), 1);
        assert_eq!(prefetch_count(Some(160), 161, bytes, 2), 1);
        for frame in [159, 150, 0, 160, 170] {
            assert_eq!(prefetch_count(Some(160), frame, bytes, 2), 0);
        }
        assert_eq!(prefetch_count(Some(160), 161, 4 * bytes, 2), 0);
    }

    #[test]
    fn parking_discards_work_and_results_before_the_next_request() {
        let mut engine = mock_engine();
        let mut pending = Some((Time(0), true));
        let slot = Slot::default();
        slot.publish_frame(engine.frame_at(Time(0)).unwrap());
        slot.publish_overlay(Time(0), Overlay::Empty);
        slot.publish_error("old error".to_owned());
        engine.set_subtitles("old script".to_owned());
        engine.set_overlay_mode(Some((64, 48)));
        assert!(apply(Command::Park, &mut engine, &mut pending, &slot));
        assert!(pending.is_none() && engine.overlay_mode().is_none());
        assert!(engine.subtitles().is_empty());
        assert!(slot.take_frame().is_none() && slot.take_overlay().is_none() && slot.take_error().is_none());
        assert!(apply(Command::Request(Time(1)), &mut engine, &mut pending, &slot));
        assert_eq!(pending, Some((Time(1), false)));
    }

    fn wait_frame(worker: &VideoWorker, timeout: Duration) -> VideoFrame {
        let start = Instant::now();
        loop {
            if let Some(frame) = worker.take_frame() {
                return frame;
            }
            assert!(
                start.elapsed() < timeout,
                "sin fotograma tras {timeout:?}"
            );
            sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn serves_requested_frame() {
        let worker = VideoWorker::spawn(mock_engine()).unwrap();
        worker.request_frame(Time(100_000)).unwrap();
        let frame = wait_frame(&worker, Duration::from_secs(2));
        assert_eq!(frame.number, 2, "24 fps → 100 ms es el fotograma 2");
        assert_eq!(worker.take_error(), None);
    }

    #[test]
    fn latest_request_wins() {
        let worker = VideoWorker::spawn(mock_engine()).unwrap();
        worker.request_frame(Time(0)).unwrap();
        worker.request_frame(Time(416_666)).unwrap();
        worker.request_frame(Time(1_000_000)).unwrap();
        let start = Instant::now();
        loop {
            if let Some(frame) = worker.take_frame() {
                if frame.number == 24 {
                    break; // 24 fps → 1.0 s is frame 24.
                }
            }
            assert!(start.elapsed() < Duration::from_secs(2), "no llegó el 24");
            sleep(Duration::from_millis(5));
        }
    }

    struct OverlayProbe;
    impl snapcue_contracts::SubtitleRenderer for OverlayProbe {
        fn render(&mut self, frame: &VideoFrame, _ass: &str, _time: Time) -> Result<VideoFrame> {
            Ok(frame.clone())
        }
        fn render_overlay(&mut self, width: u32, height: u32, _ass: &str, _time: Time) -> Result<Overlay> {
            Ok(Overlay::Image(snapcue_contracts::OverlayImage {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
                rgba: vec![0u8; 3 * 4 * 4].into(),
                frame_width: width,
                frame_height: height,
            }))
        }
    }

    #[test]
    fn overlay_mode_serves_the_subtitle_layer_instead_of_frames() {
        let mut engine = mock_engine();
        engine.set_renderer(Some(Box::new(OverlayProbe)));
        let worker = VideoWorker::spawn(engine).unwrap();
        worker.set_overlay_mode(Some((320, 180))).unwrap();
        worker.request_frame(Time(500_000)).unwrap();
        let start = Instant::now();
        let (time, overlay) = loop {
            if let Some(found) = worker.take_overlay() {
                break found;
            }
            assert!(start.elapsed() < Duration::from_secs(2), "sin capa");
            sleep(Duration::from_millis(5));
        };
        assert_eq!(time, Time(500_000));
        match overlay {
            Overlay::Image(image) => assert_eq!((image.frame_width, image.frame_height), (320, 180)),
            other => panic!("se esperaba una imagen: {other:?}"),
        }
        assert!(worker.take_frame().is_none(), "en modo capa no se decodifican fotogramas");
    }

    #[test]
    fn preview_width_changes_the_size_of_the_next_frame() {
        let worker = VideoWorker::spawn(mock_engine()).unwrap();
        worker.set_preview_max_width(160).unwrap();
        worker.request_frame(Time(100_000)).unwrap();
        let scaled = wait_frame(&worker, Duration::from_secs(2));
        assert_eq!((scaled.width, scaled.height), (160, 90), "640x360 reducido a 160 de ancho");

        worker.set_preview_max_width(0).unwrap();
        worker.request_frame(Time(100_000)).unwrap();
        let full = wait_frame(&worker, Duration::from_secs(2));
        assert_eq!((full.width, full.height), (640, 360));
        assert_eq!(full.number, 2);
    }

    struct FailingFrameMedia;

    impl MediaService for FailingFrameMedia {
        fn open(&mut self, path: &Path, _: &Path, cancel: &Cancellation) -> Result<MediaInfo> {
            cancel.check()?;
            Ok(MediaInfo {
                path: path.into(),
                width: 4,
                height: 4,
                frames: 2,
                timecodes: vec![Time(0), Time(40_000)],
                keyframes: vec![0],
                audio_tracks: vec![],
                duration: Time(80_000),
                color: Default::default(),
            })
        }

        fn frame(&mut self, _: usize) -> Result<VideoFrame> {
            Err(error("fallo de prueba"))
        }

        fn audio(&mut self, _: i32, _: u32, _: &Cancellation) -> Result<AudioBuffer> {
            Err(error("sin audio"))
        }
    }

    #[test]
    fn decode_errors_are_published() {
        let engine = PlaybackEngine::open(
            Box::new(FailingFrameMedia),
            None,
            Path::new("memoria"),
            Path::new("cache"),
            &Cancellation::default(),
        )
        .unwrap();
        let worker = VideoWorker::spawn(engine).unwrap();
        worker.request_frame(Time(0)).unwrap();
        let start = Instant::now();
        loop {
            if let Some(message) = worker.take_error() {
                assert!(message.contains("fallo de prueba"), "mensaje: {message}");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(2), "sin error");
            sleep(Duration::from_millis(5));
        }
    }
}
