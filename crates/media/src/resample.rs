//! Provisional linear resampler for interleaved `f32` audio.
//!
//! FFMS2 refuses `FFMS_SetOutputFormatA` when the requested sample rate differs
//! from the source ("Sample rate changes are currently unsupported"), so rate
//! conversion is done here. Linear interpolation is deliberately simple and
//! measurable; a polyphase/FFT resampler is planned for the audio-quality
//! phase.

use snapcue_contracts::{error, t, tf, Result};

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Test helper: same computation as `resample_linear` used to do.
    fn resample_linear(input: &[f32], channels: u16, from_rate: u32, to_rate: u32) -> Result<Vec<f32>> {
        let len = resampled_len(input.len(), channels, from_rate, to_rate)?;
        let mut out = vec![0.0f32; len];
        resample_into(input, channels, from_rate, to_rate, &mut out)?;
        Ok(out)
    }

    #[test]
    fn same_rate_is_identity() {
        let input: Vec<f32> = (0..16).map(|v| v as f32).collect();
        let out = resample_linear(&input, 2, 48000, 48000).unwrap();
        assert_eq!(out, input);
    }

    #[test]
    fn into_rejects_size_mismatch() {
        let input: Vec<f32> = (0..100).map(|v| v as f32).collect();
        let mut out = vec![0.0f32; 10]; // expected 50
        let err = resample_into(&input, 1, 44100, 22050, &mut out).unwrap_err();
        assert!(err.to_string().contains("se esperaban 50"), "{err}");
    }

    #[test]
    fn resampled_len_matches_into() {
        let input: Vec<f32> = (0..200).map(|v| v as f32).collect();
        let len = resampled_len(input.len(), 2, 44100, 32000).unwrap();
        let mut out = vec![0.0f32; len];
        resample_into(&input, 2, 44100, 32000, &mut out).unwrap();
        assert_eq!(out.len(), len);
    }

    #[test]
    fn downsampling_halves_frame_count() {
        let input: Vec<f32> = (0..200).map(|v| (v as f32 / 100.0).sin()).collect();
        let out = resample_linear(&input, 1, 44100, 22050).unwrap();
        assert_eq!(out.len(), 100);
    }

    #[test]
    fn upsampling_doubles_frame_count() {
        let input: Vec<f32> = (0..100).map(|v| v as f32 * 0.01).collect();
        let out = resample_linear(&input, 1, 22050, 44100).unwrap();
        assert_eq!(out.len(), 200);
        // Linear signal stays linear under linear interpolation; the last
        // output frame clamps to the last input sample.
        for (index, value) in out.iter().enumerate() {
            let expected = (index as f32 * 0.005).min(0.99);
            assert!((value - expected).abs() < 1e-3, "{index}: {value} vs {expected}");
        }
    }

    #[test]
    fn constant_signal_is_preserved_per_channel() {
        let input = vec![0.25f32; 64 * 2];
        let out = resample_linear(&input, 2, 44100, 32000).unwrap();
        assert!(out.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        assert_eq!(out.len() % 2, 0);
    }

    #[test]
    fn empty_input_is_empty_output() {
        let out = resample_linear(&[], 2, 44100, 48000).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn invalid_alignment_errors() {
        assert!(resample_linear(&[0.0, 0.0, 0.0], 2, 44100, 48000).is_err());
    }
}
