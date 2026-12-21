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
use snapcue_contracts::{
    AudioBuffer, AudioService, Cancellation, Result, WaveformPeaks,
};

/// Fixed analysis rate (Hz).
pub const ANALYSIS_SAMPLE_RATE: u32 = 48_000;

/// Cached analysis of a track's audio from the open media.
pub struct AppAudioAnalysis {
    buffer: AudioBuffer,
    peaks: std::collections::VecDeque<(usize, WaveformPeaks)>,
}

impl AppAudioAnalysis {
    pub fn new(buffer: AudioBuffer) -> Self {
        Self {
            buffer,
            peaks: Default::default(),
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
    pub fn clear_waveforms(&mut self) {
        self.peaks.clear();
    }

    pub fn buffer(&self) -> &AudioBuffer {
        &self.buffer
    }
}

impl AudioService for AppAudioAnalysis {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformPeaks> {
        if let Some(i) = self.peaks.iter().position(|(n, _)| *n == buckets) {
            self.peaks.make_contiguous()[..=i].rotate_right(1);
            return Ok(self.peaks[0].1.clone());
        }
        let peaks = snapcue_media::waveform_peaks(&self.buffer, buckets)?;
        // Keep a small LRU of exact bucket counts. Never resample an older zoom level.
        const MAX_PEAKS: usize = (2 << 20) / (3 * size_of::<f32>());
        if peaks.min.len() <= MAX_PEAKS {
            self.peaks.push_front((buckets, peaks.clone()));
            while self.peaks.len() > 3 || self.peaks.iter().map(|(_, p)| p.min.len()).sum::<usize>() > MAX_PEAKS {
                self.peaks.pop_back();
            }
        }
        Ok(peaks)
    }

    fn spectrum(&mut self, center_frame: usize, fft_size: usize) -> Result<Vec<f32>> {
        snapcue_media::spectrum_column(&self.buffer, center_frame, fft_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::AudioService;
    use std::f32::consts::PI;

    fn sine_buffer(freq: f32, seconds: f32) -> AudioBuffer {
        let samples: Vec<f32> = (0..(ANALYSIS_SAMPLE_RATE as f32 * seconds) as usize)
            .map(|i| {
                (2.0 * PI * freq * i as f32 / ANALYSIS_SAMPLE_RATE as f32).sin()
            })
            .collect();
        AudioBuffer {
            sample_rate: ANALYSIS_SAMPLE_RATE,
            channels: 1,
            samples: samples.into(),
        }
    }

    #[test]
    fn waveform_peaks_are_cached_per_resolution() {
        let mut analysis: Box<dyn AudioService> =
            Box::new(AppAudioAnalysis::new(sine_buffer(1000.0, 1.0)));
        let first = analysis.waveform(50).unwrap();
        assert_eq!(first.buckets(), 50);
        for rms in &first.rms {
            assert!((rms - 0.7071).abs() < 0.01, "rms {rms}");
        }
        let second = analysis.waveform(50).unwrap();
        assert_eq!(first, second, "la caché devuelve lo mismo");
        let finer = analysis.waveform(200).unwrap();
        assert_eq!(finer.buckets(), 200, "otra resolución recalcula");
        assert!(analysis.waveform(0).is_err());
    }

    #[test]
    fn spectrum_finds_tone_through_the_trait() {
        let mut analysis = AppAudioAnalysis::new(sine_buffer(1000.0, 1.0));
        let column = analysis.spectrum(24_000, 1024).unwrap();
        assert_eq!(column.len(), 513);
        let peak = column
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert!((20..=23).contains(&peak), "bin {peak}");
    }
}
