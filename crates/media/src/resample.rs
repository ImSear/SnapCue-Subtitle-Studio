//! Provisional linear resampler for interleaved `f32` audio.
//!
//! FFMS2 refuses `FFMS_SetOutputFormatA` when the requested sample rate differs
//! from the source ("Sample rate changes are currently unsupported"), so rate
//! conversion is done here. Linear interpolation is deliberately simple and
//! measurable; a polyphase/FFT resampler is planned for the audio-quality
//! phase.

use searsub_contracts::{error, t, tf, Result};

/// Number of interleaved samples `resample_linear`/`resample_into` produce:
/// `channels * round(frames * to_rate / from_rate)`.
pub fn resampled_len(input_len: usize, channels: u16, from_rate: u32, to_rate: u32) -> Result<usize> {
    let channels = channels as usize;
    if channels == 0 || from_rate == 0 || to_rate == 0 {
        return Err(error(t!("Resampleo con parámetros inválidos")));
    }
    if input_len % channels != 0 {
        return Err(error(t!("Muestras no alineadas con los canales")));
    }
    let in_frames = input_len / channels;
    let out_frames = if from_rate == to_rate {
        in_frames
    } else {
        ((in_frames as f64) * (to_rate as f64) / (from_rate as f64)).round() as usize
    };
    Ok(out_frames * channels)
}

/// Resamples interleaved audio from `from_rate` to `to_rate` into an existing
/// buffer; `out.len()` must be exactly [`resampled_len`]. Needed to keep long
/// audio out of RAM (the target can be a memory-mapped region).
pub fn resample_into(
    input: &[f32],
    channels: u16,
    from_rate: u32,
    to_rate: u32,
    out: &mut [f32],
) -> Result<()> {
    let channels = channels as usize;
    let expected = resampled_len(input.len(), channels as u16, from_rate, to_rate)?;
    if out.len() != expected {
        return Err(error(tf!(
            "Resampleo con destino de {len} muestras (se esperaban {expected})",
            len = out.len(),
            expected = expected
        )));
    }
    if out.is_empty() {
        return Ok(());
    }
    let in_frames = input.len() / channels;
    let step = from_rate as f64 / to_rate as f64;
    for frame in 0..out.len() / channels {
        let position = frame as f64 * step;
        let lower = position.floor() as usize;
        let frac = (position - lower as f64) as f32;
        let lower = lower.min(in_frames - 1);
        let upper = (lower + 1).min(in_frames - 1);
        for channel in 0..channels {
            let a = input[lower * channels + channel];
            let b = input[upper * channels + channel];
            out[frame * channels + channel] = a + (b - a) * frac;
        }
    }
    Ok(())
}

