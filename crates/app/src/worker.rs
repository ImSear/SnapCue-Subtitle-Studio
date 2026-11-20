//! Video worker: decodes outside the UI thread.
//!
//! The UI must never block while decoding (`docs/IMPLEMENTATION.md`, line
//! 33). [`VideoWorker`] moves the [`PlaybackEngine`] to its own thread:
//!
//! - The UI requests the frame for a time (`request_frame`) and collects the
//!   latest ready one (`take_frame`) without blocking (requests are coalesced:
//!   the most recent always wins).
//! - After serving a request, the thread decodes up to `prefetch` frames
//!   ahead only to warm the media cache; if a new request arrives,
//!   the prefetch is interrupted to serve it.
//! - `set_subtitles` replaces the current ASS text; frames served from then on
//!   already carry the updated render.
//! - When it is dropped, `Shutdown` is sent and the thread is joined (no leaks).
//!
//! `take_frame`/`take_error` use `try_lock`: if the thread is publishing at
//! that instant they return `None` and the UI retries on the next repaint.

use crate::PlaybackEngine;
use searsub_contracts::{error, t, Overlay, Result, Time, VideoFrame};
use std::{
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
};

/// Frames decoded ahead when prefetching (by default).
pub const DEFAULT_PREFETCH_FRAMES: usize = 8;

enum Command {
    Request(Time),
    SetSubtitles(String),
    SetFontProvider(searsub_render::FontProvider, Option<std::path::PathBuf>),
    SetToneMapping(bool, f32),
    SetPreviewWidth(u32),
    SetOverlayMode(Option<(u32, u32)>),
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
    }

    fn publish_error(&self, message: String) {
        if let Ok(mut data) = self.data.lock() {
            data.error = Some(message);
        }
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
    }

    fn take_overlay(&self) -> Option<(Time, Overlay)> {
        self.data.try_lock().ok().and_then(|mut data| data.overlay.take())
    }

    fn take_frame(&self) -> Option<VideoFrame> {
        self.data.try_lock().ok().and_then(|mut data| data.frame.take())
    }

    fn take_error(&self) -> Option<String> {
        self.data.try_lock().ok().and_then(|mut data| data.error.take())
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
            .name("searsub-video".to_owned())
            .spawn(move || run(engine, prefetch, rx, worker_slot))
            .map_err(|e| error(format!("no se pudo lanzar el hilo de vídeo: {e}")))?;
        Ok(Self {
            commands,
            slot,
            join: Some(join),
        })
    }

    /// Requests the frame at time `time` (does not block; the most recent wins).
    pub fn request_frame(&self, time: Time) -> Result<()> {
        self.commands
            .send(Command::Request(time))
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
        provider: searsub_render::FontProvider,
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
    pending: &mut Option<Time>,
    slot: &Slot,
) -> bool {
    match cmd {
        Command::Request(time) => {
            *pending = Some(time);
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
        Command::SetOverlayMode(size) => {
            engine.set_overlay_mode(size);
            true
        }
        Command::Shutdown => false,
    }
}

/// Handles commands without blocking. `false` = the thread must finish.
fn drain(
    rx: &mpsc::Receiver<Command>,
    engine: &mut PlaybackEngine,
    pending: &mut Option<Time>,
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

fn run(mut engine: PlaybackEngine, prefetch: usize, rx: mpsc::Receiver<Command>, slot: Arc<Slot>) {
    let mut pending: Option<Time> = None;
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
        let Some(time) = pending.take() else {
            continue;
        };
        if engine.overlay_mode().is_some() {
            // Layer mode: the GPU draws the video; here only the subtitles are computed.
            match engine.overlay_at(time) {
                Ok(overlay) => slot.publish_overlay(time, overlay),
                Err(e) => slot.publish_error(e.to_string()),
            }
            continue;
        }
        match engine.frame_at(time) {
            Ok(frame) => slot.publish_frame(frame),
            Err(e) => slot.publish_error(e.to_string()),
        }
        if prefetch == 0 {
            continue;
        }
        let base = engine.frame_number_at(time);
        let frames = engine.info().frames;
        for offset in 1..=prefetch {
            if !drain(&rx, &mut engine, &mut pending, &slot) {
                return;
            }
            if pending.is_some() {
                break; // A new request is pending: it is served before continuing.
            }
            let number = base + offset;
            if number >= frames {
                break;
            }
            let _ = engine.prefetch(number);
        }
    }
}

