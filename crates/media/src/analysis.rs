//! Audio analysis for the UI: waveform peaks and spectrum (rustfft).
//!
//! `docs/IMPLEMENTATION.md` (phase 3): "waveforms and spectrograms derived
//! by blocks". This module works on an already decoded `AudioBuffer`
//! (interleaved f32) and mixes to mono only for drawing; the playback audio
//! is not touched.
//!
//! - [`waveform_peaks`]: min/max/RMS per block, with empty blocks set to zero.
//! - [`spectrum_column`]: magnitude spectrum (positive half) of a Hann window centered on
//!   a frame (playback position).
//! - [`spectrogram`]: consecutive columns every `step_frames` for the full view
//!   (tests and thumbnails).
//!
//! Magnitudes are not normalized: the final scale (dB, vertical zoom) is
//! the UI's decision.

use rustfft::{num_complex::Complex32, FftPlanner};
use searsub_contracts::{error, t, tf, AudioBuffer, Result, WaveformPeaks};
use std::f32::consts::PI;

/// Computes min/max/RMS peaks in `buckets` blocks over the mono mix.
///
/// A block without samples (audio shorter than the number of blocks) is set to
/// zero, so the UI draws silence without special cases.
pub fn waveform_peaks(buffer: &AudioBuffer, buckets: usize) -> Result<WaveformPeaks> {
    if buckets == 0 {
        return Err(error(t!("análisis: el número de bloques debe ser > 0")));
    }
    let channels = buffer.channels as usize;
    if channels == 0 {
        return Err(error(t!("análisis: buffer sin canales")));
    }
    let frames = buffer.samples.len() / channels;
    if frames == 0 {
        return Ok(WaveformPeaks {
            samples_per_bucket: 0,
            min: vec![0.0; buckets],
            max: vec![0.0; buckets],
            rms: vec![0.0; buckets],
        });
    }

    let samples_per_bucket = frames.div_ceil(buckets);
    let mut min = Vec::with_capacity(buckets);
    let mut max = Vec::with_capacity(buckets);
    let mut rms = Vec::with_capacity(buckets);
    for bucket in 0..buckets {
        let start = bucket * samples_per_bucket;
        if start >= frames {
            min.push(0.0);
            max.push(0.0);
            rms.push(0.0);
            continue;
        }
        let end = (start + samples_per_bucket).min(frames);
        let mut low = f32::INFINITY;
        let mut high = f32::NEG_INFINITY;
        let mut sum_sq = 0.0_f64;
        for frame in start..end {
            let base = frame * channels;
            let mut sum = 0.0_f32;
            for channel in 0..channels {
                sum += buffer.samples[base + channel];
            }
            let mono = sum / channels as f32;
            low = low.min(mono);
            high = high.max(mono);
            sum_sq += (mono as f64) * (mono as f64);
        }
        min.push(low);
        max.push(high);
        rms.push((sum_sq / (end - start) as f64).sqrt() as f32);
    }

    Ok(WaveformPeaks {
        samples_per_bucket,
        min,
        max,
        rms,
    })
}

/// Magnitude spectrum (bins `0..=fft_size/2`) of the Hann window centered on
/// `center_frame`. If the window does not fit at the start or end, it is shifted
/// to stay inside the audio; if the audio is shorter than the window, it is
/// an error.
pub fn spectrum_column(
    buffer: &AudioBuffer,
    center_frame: usize,
    fft_size: usize,
) -> Result<Vec<f32>> {
    if !fft_size.is_power_of_two() || fft_size < 2 {
        return Err(error(tf!(
            "análisis: fft_size {fft_size} debe ser potencia de dos ≥ 2",
            fft_size = fft_size
        )));
    }
    let channels = buffer.channels as usize;
    if channels == 0 {
        return Err(error(t!("análisis: buffer sin canales")));
    }
    let frames = buffer.samples.len() / channels;
    if frames < fft_size {
        return Err(error(tf!(
            "análisis: el audio tiene {frames} fotogramas y la ventana {fft_size}",
            frames = frames,
            fft_size = fft_size
        )));
    }

    let start = center_frame
        .saturating_sub(fft_size / 2)
        .min(frames - fft_size);

    let mut fft_input: Vec<Complex32> = (0..fft_size)
        .map(|n| {
            let base = (start + n) * channels;
            let mut sum = 0.0_f32;
            for channel in 0..channels {
                sum += buffer.samples[base + channel];
            }
            let mono = sum / channels as f32;
            let window = 0.5 - 0.5 * (2.0 * PI * n as f32 / (fft_size - 1) as f32).cos();
            Complex32::new(mono * window, 0.0)
        })
        .collect();

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);
    fft.process(&mut fft_input);

    Ok(fft_input[..=fft_size / 2]
        .iter()
        .map(|bin| bin.norm())
        .collect())
}

/// Consecutive spectrum columns: windows starting at multiples of
/// `step_frames` (the last one complete). An empty `Vec` if the audio does not reach
/// a complete window.
pub fn spectrogram(
    buffer: &AudioBuffer,
    fft_size: usize,
    step_frames: usize,
) -> Result<Vec<Vec<f32>>> {
    if step_frames == 0 {
        return Err(error(t!("análisis: step_frames debe ser > 0")));
    }
    if !fft_size.is_power_of_two() || fft_size < 2 {
        return Err(error(tf!(
            "análisis: fft_size {fft_size} debe ser potencia de dos ≥ 2",
            fft_size = fft_size
        )));
    }
    let channels = buffer.channels as usize;
    if channels == 0 {
        return Err(error(t!("análisis: buffer sin canales")));
    }
    let frames = buffer.samples.len() / channels;
    if frames < fft_size {
        return Ok(Vec::new());
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);

    let mut columns = Vec::new();
    let mut start = 0;
    while start + fft_size <= frames {
        let mut fft_input: Vec<Complex32> = (0..fft_size)
            .map(|n| {
                let base = (start + n) * channels;
                let mut sum = 0.0_f32;
                for channel in 0..channels {
                    sum += buffer.samples[base + channel];
                }
                let mono = sum / channels as f32;
                let window = 0.5 - 0.5 * (2.0 * PI * n as f32 / (fft_size - 1) as f32).cos();
                Complex32::new(mono * window, 0.0)
            })
            .collect();
        fft.process(&mut fft_input);
        columns.push(fft_input[..=fft_size / 2].iter().map(|bin| bin.norm()).collect());
        start += step_frames;
    }
    Ok(columns)
}
