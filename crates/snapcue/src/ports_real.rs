//! Real adapters of the `snapcue-ui` ports over [`AppCore`].
//!
//! The interface was first built against `MockPorts`; these adapters connect
//! `FramePort`/`PlaybackPort`/`WaveformPort` to the real services
//! (VideoWorker + audio clock + analysis) for the GUI walkthrough.
//!
//! [`RealPorts`] lends several [`PortHandle`]s that share a `RefCell`: the
//! loans are sequential because `GuiView::tick` calls the three ports
//! one at a time, so there are no overlapping loans that could lead to a
//! panic.

use crate::{t};
use crate::core::AppCore;
use snapcue_app::ANALYSIS_SAMPLE_RATE;
use snapcue_contracts::{error, Result, Time, VideoFrame};
use snapcue_ui::{FramePort, GuiFrameRequest, PlaybackPort, WaveformPort, WaveformView};
use std::cell::RefCell;

/// Container for the three real ports over an [`AppCore`].
pub struct RealPorts<'a> {
    core: RefCell<&'a mut AppCore>,
}

impl<'a> RealPorts<'a> {
    pub fn new(core: &'a mut AppCore) -> Self {
        Self {
            core: RefCell::new(core),
        }
    }

    /// A loan of the three ports (several can be held at once).
    pub fn handle(&self) -> PortHandle<'_, 'a> {
        PortHandle { core: &self.core }
    }
}

/// Loan of [`RealPorts`] that implements the three view ports.
pub struct PortHandle<'a, 'c> {
    core: &'a RefCell<&'c mut AppCore>,
}

impl FramePort for PortHandle<'_, '_> {
    fn request_frame(&mut self, request: GuiFrameRequest) {
        if let Some(video) = self.core.borrow_mut().video.as_mut() {
            let _ = video.request_frame_at(request.position);
        }
    }

    fn take_frame(&mut self) -> Option<VideoFrame> {
        self.core
            .borrow()
            .video
            .as_ref()
            .and_then(|v| v.take_frame())
    }

    fn take_error(&mut self) -> Option<String> {
        self.core
            .borrow()
            .video
            .as_ref()
            .and_then(|v| v.take_error())
    }

    fn set_subtitles(&mut self, ass: String) {
        if let Some(video) = self.core.borrow_mut().video.as_mut() {
            let _ = video.set_subtitles(ass);
            video.force_frame();
        }
    }
}

impl PlaybackPort for PortHandle<'_, '_> {
    fn play(&mut self) {
        if let Some(video) = self.core.borrow_mut().video.as_mut() {
            let _ = video.resume();
        }
    }

    fn pause(&mut self) {
        if let Some(video) = self.core.borrow_mut().video.as_mut() {
            video.pause();
        }
    }

    fn seek(&mut self, position: Time) {
        if let Some(video) = self.core.borrow_mut().video.as_mut() {
            let _ = video.seek(position);
        }
    }

    fn position(&self) -> Time {
        self.core
            .borrow()
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default()
    }

    fn frame_time(&self, number: usize) -> Time {
        self.core
            .borrow()
            .video
            .as_ref()
            .and_then(|v| v.frame_time(number))
            .unwrap_or_default()
    }
}

impl WaveformPort for PortHandle<'_, '_> {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformView> {
        if buckets == 0 {
            return Err(error(t!("waveform: 0 bloques")));
        }
        let peaks = self
            .core
            .borrow_mut()
            .waveform(buckets)
            .ok_or_else(|| error(t!("waveform: sin audio analizado")))?;
        Ok(WaveformView {
            buckets: peaks.min.len(),
            min: peaks.min,
            max: peaks.max,
            rms: peaks.rms,
        })
    }

    fn spectrum(&mut self, center_frame: usize, fft_size: usize) -> Result<Vec<f32>> {
        let time = Time(center_frame as i64 * 1_000_000 / ANALYSIS_SAMPLE_RATE as i64);
        self.core
            .borrow_mut()
            .spectrum(time, fft_size)
            .ok_or_else(|| error(t!("espectro: sin audio analizado")))
    }
}
