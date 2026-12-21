//! Local voice activity detection (VAD) for transcription.
//!
//! Two complementary strategies:
//!
//! - **Energy (pure Rust, this module)**: always available and deterministic.
//!   It computes the RMS energy per frame, classifies each frame against a
//!   threshold (absolute or adapted to the background noise), drops short
//!   speech frames, merges short silences and pads the edges. It serves as a
//!   fallback when no Silero model is available and to trim silences without loading the DLL.
//! - **Silero (whisper.cpp)**: the official VAD of the pinned tag; it is integrated from
//!   [`crate::whisper`] when the `ggml-silero-*.bin` model is available.
//!
//! [`SpeechPlan`] concatenates the speech regions into a single block and keeps the
//! time map back to the original audio, so that the segments returned by whisper
//! are remapped onto the real timeline.

use crate::whisper::SAMPLE_RATE;
use snapcue_contracts::Time;

/// Detected continuous speech region (times in the original audio scale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechRegion {
    pub start: Time,
    pub end: Time,
}

impl SpeechRegion {
    /// Region duration.
    pub fn duration(&self) -> Time {
        Time((self.end.0 - self.start.0).max(0))
    }
}

/// Energy VAD parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnergyVadParams {
    /// Frame size in ms (temporal resolution).
    pub frame_ms: u32,
    /// Absolute threshold in dBFS: below it there is no speech (noise floor).
    pub threshold_db: f32,
    /// Adapts the threshold to the audio level (peak − dynamic range).
    pub adaptive: bool,
    /// Dynamic range in dB below the peak when `adaptive`.
    pub dynamic_range_db: f32,
    /// Minimum speech duration to keep a region.
    pub min_speech_ms: u32,
    /// Minimum silence duration to separate two regions.
    pub min_silence_ms: u32,
    /// Padding added to each side of a region.
    pub pad_ms: u32,
}

impl Default for EnergyVadParams {
    fn default() -> Self {
        Self {
            frame_ms: 20,
            threshold_db: -45.0,
            adaptive: true,
            dynamic_range_db: 25.0,
            min_speech_ms: 250,
            min_silence_ms: 100,
            pad_ms: 80,
        }
    }
}

/// Samples corresponding to a duration in ms at 16 kHz.
fn ms_to_samples(ms: u32) -> usize {
    (ms as u64 * SAMPLE_RATE as u64 / 1000) as usize
}

/// RMS energy in dBFS of a frame (digital silence → [`f32::NEG_INFINITY`]).
fn frame_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    let rms = (sum / samples.len() as f32).sqrt();
    if rms <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * rms.log10()
    }
}

/// Detects speech regions by energy. `samples` must be 16 kHz mono.
pub fn detect_speech(samples: &[f32], params: &EnergyVadParams) -> Vec<SpeechRegion> {
    if samples.is_empty() {
        return Vec::new();
    }
    let frame_len = ms_to_samples(params.frame_ms.max(1)).max(1);
    let frame_count = samples.len().div_ceil(frame_len);
    let mut energies = Vec::with_capacity(frame_count);
    for frame in 0..frame_count {
        let start = frame * frame_len;
        let end = (start + frame_len).min(samples.len());
        energies.push(frame_db(&samples[start..end]));
    }

    let peak = energies
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    // With no audible energy (digital silence) there is nothing to detect.
    if !peak.is_finite() || peak < params.threshold_db {
        return Vec::new();
    }
    let threshold = if params.adaptive {
        (peak - params.dynamic_range_db).max(params.threshold_db)
    } else {
        params.threshold_db
    };

    let speech: Vec<bool> = energies.iter().map(|db| *db >= threshold).collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index < speech.len() {
        if !speech[index] {
            index += 1;
            continue;
        }
        let start = index;
        while index < speech.len() && speech[index] {
            index += 1;
        }
        runs.push((start, index));
    }

    let min_speech_frames = ms_to_samples(params.min_speech_ms.max(1)).div_ceil(frame_len);
    let min_silence_frames = ms_to_samples(params.min_silence_ms.max(1)).div_ceil(frame_len);
    runs.retain(|(start, end)| end - start >= min_speech_frames);

    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in runs {
        match merged.last_mut() {
            Some(last) if start.saturating_sub(last.1) < min_silence_frames => {
                last.1 = end;
            }
            _ => merged.push((start, end)),
        }
    }

    let pad = ms_to_samples(params.pad_ms);
    merged
        .into_iter()
        .map(|(start, end)| {
            let first = start.saturating_mul(frame_len).saturating_sub(pad);
            let last = (end.saturating_mul(frame_len) + pad).min(samples.len());
            SpeechRegion {
                start: samples_to_time(first),
                end: samples_to_time(last),
            }
        })
        .collect()
}

/// Converts a sample index to [`Time`] (µs) at 16 kHz.
fn samples_to_time(sample: usize) -> Time {
    Time((sample as i64).saturating_mul(1_000_000) / SAMPLE_RATE as i64)
}

/// Converts a [`Time`] (µs) to a sample index at 16 kHz.
fn time_to_samples(time: Time) -> usize {
    ((time.0.max(0) as i128) * SAMPLE_RATE as i128 / 1_000_000) as usize
}

/// Concatenated speech block with the time map back to the original audio.
///
/// Only the detected regions are kept (without silences); when transcribing,
/// whisper's times (relative to the block) are translated with
/// [`SpeechPlan::original_time`].
pub struct SpeechPlan {
    samples: Vec<f32>,
    spans: Vec<Span>,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    out_start: usize,
    orig_start: usize,
    orig_end: usize,
}

impl SpeechPlan {
    /// Concatenates `regions` of `samples` (empty or inverted regions are
    /// discarded and clamped to the audio bounds).
    pub fn from_regions(samples: &[f32], regions: &[SpeechRegion]) -> Self {
        let mut out = Vec::new();
        let mut spans = Vec::new();
        for region in regions {
            let start = time_to_samples(region.start).min(samples.len());
            let end = time_to_samples(region.end).min(samples.len());
            if end <= start {
                continue;
            }
            spans.push(Span {
                out_start: out.len(),
                orig_start: start,
                orig_end: end,
            });
            out.extend_from_slice(&samples[start..end]);
        }
        Self { samples: out, spans }
    }

    /// Concatenated speech audio (16 kHz mono).
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Number of concatenated regions.
    pub fn region_count(&self) -> usize {
        self.spans.len()
    }

    /// Maps a sample from the concatenated block to the original sample.
    pub fn original_sample(&self, out_sample: usize) -> usize {
        let Some(span) = self
            .spans
            .iter()
            .rev()
            .find(|span| span.out_start <= out_sample)
        else {
            return self.spans.first().map(|s| s.orig_start).unwrap_or(0);
        };
        let offset = out_sample.saturating_sub(span.out_start);
        (span.orig_start + offset).min(span.orig_end)
    }

    /// Maps a time from the concatenated block to the original timeline.
    pub fn original_time(&self, out_time: Time) -> Time {
        if self.spans.is_empty() {
            return out_time;
        }
        samples_to_time(self.original_sample(time_to_samples(out_time)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, frequency: f32, amplitude: f32) -> Vec<f32> {
        let count = (seconds * SAMPLE_RATE as f32) as usize;
        (0..count)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                (2.0 * std::f32::consts::PI * frequency * t).sin() * amplitude
            })
            .collect()
    }

    fn silence(seconds: f32) -> Vec<f32> {
        vec![0.0; (seconds * SAMPLE_RATE as f32) as usize]
    }

    fn params() -> EnergyVadParams {
        EnergyVadParams {
            pad_ms: 0,
            ..EnergyVadParams::default()
        }
    }

    #[test]
    fn silence_has_no_speech() {
        assert!(detect_speech(&silence(2.0), &params()).is_empty());
        assert!(detect_speech(&[], &params()).is_empty());
    }

    #[test]
    fn single_tone_is_one_region() {
        let mut audio = silence(0.5);
        audio.extend(tone(1.0, 440.0, 0.5));
        audio.extend(silence(0.5));
        let regions = detect_speech(&audio, &params());
        assert_eq!(regions.len(), 1, "{regions:?}");
        // The region must cover the tone (0.5 s to 1.5 s) within one frame.
        assert!(regions[0].start.ms() >= 450 && regions[0].start.ms() <= 600);
        assert!(regions[0].end.ms() >= 1400 && regions[0].end.ms() <= 1550);
    }

    #[test]
    fn two_tones_separated_by_long_silence_are_two_regions() {
        let mut audio = silence(0.3);
        audio.extend(tone(0.6, 300.0, 0.4));
        audio.extend(silence(0.8));
        audio.extend(tone(0.6, 300.0, 0.4));
        audio.extend(silence(0.3));
        let p = EnergyVadParams {
            min_silence_ms: 200,
            ..params()
        };
        let regions = detect_speech(&audio, &p);
        assert_eq!(regions.len(), 2, "{regions:?}");
        assert!(regions[0].end < regions[1].start);
    }

    #[test]
    fn short_blip_is_removed() {
        let mut audio = silence(0.5);
        audio.extend(tone(0.08, 500.0, 0.5)); // 80 ms < 250 ms minimum
        audio.extend(silence(0.5));
        assert!(detect_speech(&audio, &params()).is_empty());
    }

    #[test]
    fn close_tones_merge_into_one_region() {
        let mut audio = silence(0.3);
        audio.extend(tone(0.5, 300.0, 0.4));
        audio.extend(silence(0.05)); // 50 ms < 100 ms minimum silence
        audio.extend(tone(0.5, 300.0, 0.4));
        audio.extend(silence(0.3));
        let regions = detect_speech(&audio, &params());
        assert_eq!(regions.len(), 1, "{regions:?}");
    }

    #[test]
    fn padding_is_clamped_to_bounds() {
        let audio = tone(1.0, 440.0, 0.5);
        let p = EnergyVadParams {
            pad_ms: 500,
            min_speech_ms: 100,
            ..EnergyVadParams::default()
        };
        let regions = detect_speech(&audio, &p);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].start, Time(0));
        assert_eq!(regions[0].end, samples_to_time(audio.len()));
    }

    #[test]
    fn plan_concatenates_and_maps_times() {
        let mut audio = silence(0.5);
        audio.extend(tone(0.5, 300.0, 0.4)); // 0.5 s – 1.0 s
        audio.extend(silence(1.0)); // 1.0 s – 2.0 s
        audio.extend(tone(0.5, 300.0, 0.4)); // 2.0 s – 2.5 s
        let regions = detect_speech(
            &audio,
            &EnergyVadParams {
                min_silence_ms: 200,
                pad_ms: 0,
                ..EnergyVadParams::default()
            },
        );
        assert_eq!(regions.len(), 2);
        let plan = SpeechPlan::from_regions(&audio, &regions);
        assert_eq!(plan.region_count(), 2);
        // The concatenated block is ~1 s (two 0.5 s tones).
        assert!((plan.samples().len() as f32 / 16_000.0 - 1.0).abs() < 0.1);
        // The start of the block corresponds to the start of the first original tone.
        let mapped = plan.original_time(Time(0));
        assert!(mapped.ms() >= 400 && mapped.ms() <= 600, "{mapped:?}");
        // A sample at the beginning of the second span falls in the second tone.
        let second_out = time_to_samples(Time::from_ms(600));
        let original = plan.original_sample(second_out);
        assert!(
            samples_to_time(original).ms() >= 1900,
            "{} ms",
            samples_to_time(original).ms()
        );
    }

    #[test]
    fn plan_of_empty_regions_is_empty() {
        let audio = tone(0.2, 440.0, 0.5);
        let plan = SpeechPlan::from_regions(&audio, &[]);
        assert!(plan.is_empty());
        assert_eq!(plan.region_count(), 0);
        assert_eq!(plan.original_time(Time(1234)), Time(1234));
    }

    #[test]
    fn region_duration_is_non_negative() {
        let region = SpeechRegion {
            start: Time::from_ms(500),
            end: Time::from_ms(1500),
        };
        assert_eq!(region.duration(), Time::from_ms(1000));
    }
}
