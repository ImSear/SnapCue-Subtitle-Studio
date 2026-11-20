//! Audio analysis provider for the open media (`AudioService`).
//!
//! The UI consumes `AudioService` through the contract; this implementation works
//! on the already decoded audio (once per media) and caches waveform peaks
//! by number of blocks. The spectrum is computed per call
//! (cheap: a 1024/4096 FFT).
//!
//! Audio is decoded to [`ANALYSIS_SAMPLE_RATE`] (48 kHz) so that the UI
//! does not depend on the container's rate; the player uses the real
//! device rate on its side.

use crate::PlaybackEngine;
use searsub_contracts::{
    AudioBuffer, AudioService, Cancellation, Result, WaveformPeaks,
};

/// Fixed analysis rate (Hz).
pub const ANALYSIS_SAMPLE_RATE: u32 = 48_000;

/// Cached analysis of a track's audio from the open media.
pub struct AppAudioAnalysis {
    buffer: AudioBuffer,
    peaks: Option<(usize, WaveformPeaks)>,
}

impl AppAudioAnalysis {
    pub fn new(buffer: AudioBuffer) -> Self {
        Self {
            buffer,
            peaks: None,
        }
    }

    /// Decodes track `track` from the engine and prepares the analysis.
    pub fn from_engine(
        engine: &mut PlaybackEngine,
        track: i32,
        cancel: &Cancellation,
    ) -> Result<Self> {
        let buffer = engine.audio(track, ANALYSIS_SAMPLE_RATE, cancel)?;
        Ok(Self::new(buffer))
    }

    /// Analyzed audio (rate, channels and samples) for the UI labels.
    pub fn buffer(&self) -> &AudioBuffer {
        &self.buffer
    }
}

impl AudioService for AppAudioAnalysis {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformPeaks> {
        if let Some((cached, peaks)) = &self.peaks {
            if *cached == buckets {
                return Ok(peaks.clone());
            }
        }
        let peaks = searsub_media::waveform_peaks(&self.buffer, buckets)?;
        self.peaks = Some((buckets, peaks.clone()));
        Ok(peaks)
    }

    fn spectrum(&mut self, center_frame: usize, fft_size: usize) -> Result<Vec<f32>> {
        searsub_media::spectrum_column(&self.buffer, center_frame, fft_size)
    }
}

