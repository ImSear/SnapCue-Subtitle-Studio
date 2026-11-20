//! Long-audio chunking for speech recognition.
//!
//! Rules (criterion of assignment 316):
//!
//! - No span sent to the engine exceeds `max_chunk` (35 s by default).
//! - Consecutive spans overlap by `overlap` (0.5 s by default): span
//!   `k+1` starts 0.5 s before the cut and `k` ends 0.5 s after it.
//! - The cut falls in a silence gap of the shared VAD
//!   ([`crate::vad::detect_speech`]), the latest one that fits in the span. If
//!   there is no gap (continuous speech), the lowest-energy instant in the
//!   second half of the window is used, which is the best approximation to a
//!   word boundary without per-word alignment.
//! - Each segment stays with the span whose "own" range contains its
//!   start, so the overlap does not duplicate text. The span times are
//!   added to the span start in the original audio.

use super::{SpeechEngine, SpeechOptions, SpeechSegment, VadOptions};
use crate::vad::detect_speech;
use crate::whisper::SAMPLE_RATE;
use searsub_contracts::{Cancellation, Result, Time};

/// Energy frame used to choose the cut (20 ms at 16 kHz).
const FRAME_SAMPLES: usize = 320;
/// Minimum span duration, so chunking always advances.
const MIN_CHUNK_MS: i64 = 2_000;

/// Audio span sent to the engine and the time range it owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    /// First sample of the audio sent to the engine.
    pub audio_start: usize,
    /// End sample (exclusive) of the audio sent to the engine.
    pub audio_end: usize,
    /// Start of the range this span owns (without overlap).
    pub own_start: usize,
    /// End of the range this span owns (exclusive).
    pub own_end: usize,
}

/// 16 kHz samples corresponding to a [`Time`] (rounded down).
fn to_samples(time: Time) -> usize {
    (time.0.max(0) as i128 * SAMPLE_RATE as i128 / 1_000_000) as usize
}

/// [`Time`] of a 16 kHz sample.
fn to_time(samples: usize) -> Time {
    Time((samples as i64).saturating_mul(1_000_000) / SAMPLE_RATE as i64)
}

/// Splits `audio` into spans according to `vad`. Audio that fits in `max_chunk`
/// produces a single span; empty audio produces none.
pub fn plan_chunks(audio: &[f32], vad: &VadOptions) -> Vec<Chunk> {
    let total = audio.len();
    if total == 0 {
        return Vec::new();
    }
    let minimum = to_samples(Time::from_ms(MIN_CHUNK_MS));
    let max = to_samples(vad.max_chunk).max(minimum);
    if total <= max {
        return vec![Chunk {
            audio_start: 0,
            audio_end: total,
            own_start: 0,
            own_end: total,
        }];
    }
    // With max >= 2 s and overlap <= max/4, the useful window is always positive.
    let overlap = to_samples(vad.overlap).min(max / 4);
    let regions = detect_speech(audio, &vad.params);

    let mut owned_starts = vec![0usize];
    let mut own_start = 0usize;
    loop {
        let span_start = own_start.saturating_sub(overlap);
        if total - span_start <= max {
            break;
        }
        // The span ends at cut + overlap: cut <= own_start + max - 2·overlap.
        let limit = own_start + max - 2 * overlap;
        let low = own_start + (limit - own_start) / 2;
        let cut = pick_cut(audio, &regions, low, limit);
        owned_starts.push(cut);
        own_start = cut;
    }

    owned_starts
        .iter()
        .enumerate()
        .map(|(index, &own_start)| {
            let own_end = owned_starts.get(index + 1).copied().unwrap_or(total);
            Chunk {
                audio_start: own_start.saturating_sub(overlap),
                audio_end: (own_end + overlap).min(total),
                own_start,
                own_end,
            }
        })
        .collect()
}

/// Chooses the cut inside `[low, high]`: the center of the latest silence gap;
/// if there is no gap, the lowest-energy instant.
fn pick_cut(audio: &[f32], regions: &[crate::vad::SpeechRegion], low: usize, high: usize) -> usize {
    let total = audio.len();
    let mut best_gap: Option<usize> = None;
    let mut consider = |center: usize| {
        if (low..=high).contains(&center) && best_gap.is_none_or(|best| center > best) {
            best_gap = Some(center);
        }
    };
    let mut covered_until = 0usize;
    for region in regions {
        let start = to_samples(region.start).min(total);
        let end = to_samples(region.end).min(total);
        if start > covered_until {
            consider((covered_until + start) / 2);
        }
        covered_until = covered_until.max(end);
    }
    if covered_until < total {
        consider((covered_until + total) / 2);
    }
    if let Some(center) = best_gap {
        return center;
    }
    lowest_energy_frame(audio, low, high)
}

/// Center of the lowest-RMS-energy frame inside `[low, high)`.
fn lowest_energy_frame(audio: &[f32], low: usize, high: usize) -> usize {
    let mut best = (f32::INFINITY, low);
    let mut start = low;
    while start < high {
        let end = (start + FRAME_SAMPLES).min(high).min(audio.len());
        if end <= start {
            break;
        }
        let energy: f32 = audio[start..end].iter().map(|s| s * s).sum::<f32>() / (end - start) as f32;
        // `<=` prefers the later frame on ties (longer spans).
        if energy <= best.0 {
            best = (energy, start + (end - start) / 2);
        }
        start += FRAME_SAMPLES;
    }
    best.1.clamp(low, high)
}

/// Transcribes `audio` in spans and returns all segments at the end.
///
/// It is [`transcribe_chunked_streaming`] without live delivery.
pub fn transcribe_chunked(
    engine: &mut dyn SpeechEngine,
    audio: &[f32],
    options: &SpeechOptions,
    progress: &dyn Fn(f32),
    cancel: &Cancellation,
) -> Result<Vec<SpeechSegment>> {
    let mut out = Vec::new();
    transcribe_chunked_streaming(engine, audio, options, progress, cancel, &mut |segments| {
        out.extend(segments.iter().cloned())
    })?;
    Ok(out)
}

/// Transcribes `audio` in spans: calls `engine.transcribe` per span, joins the
/// segments with their original time and checks cancellation between spans.
///
/// - `progress` receives the fraction of **processed audio** (0..1): the ranges
///   each span owns partition the audio, so the fraction is
///   `(span start + progress inside the span) / total`. It is monotonic if the
///   engine reports non-decreasing progress within each span.
/// - `on_segments` receives each span's segments as soon as it finishes, already
///   with the original time and without overlap duplicates (live delivery).
pub fn transcribe_chunked_streaming(
    engine: &mut dyn SpeechEngine,
    audio: &[f32],
    options: &SpeechOptions,
    progress: &dyn Fn(f32),
    cancel: &Cancellation,
    on_segments: &mut dyn FnMut(&[SpeechSegment]),
) -> Result<()> {
    cancel.check()?;
    let chunks = plan_chunks(audio, &options.vad);
    if chunks.is_empty() {
        progress(1.0);
        return Ok(());
    }
    let total = audio.len() as f32;
    let total_time = to_time(audio.len());
    for (index, chunk) in chunks.iter().enumerate() {
        cancel.check()?;
        let own_len = (chunk.own_end - chunk.own_start) as f32;
        let report = |fraction: f32| {
            let done = chunk.own_start as f32 + own_len * fraction.clamp(0.0, 1.0);
            progress((done / total).clamp(0.0, 1.0));
        };
        report(0.0);
        let segments = engine.transcribe(
            &audio[chunk.audio_start..chunk.audio_end],
            options,
            &report,
            cancel,
        )?;
        let offset = to_time(chunk.audio_start);
        let own_from = to_time(chunk.own_start);
        let own_to = to_time(chunk.own_end);
        let is_last = index + 1 == chunks.len();
        let mut owned = Vec::new();
        for segment in segments {
            let start = Time(offset.0.saturating_add(segment.start.0));
            if start < own_from || (!is_last && start >= own_to) {
                continue; // lo posee otro tramo (solape)
            }
            let end = Time(offset.0.saturating_add(segment.end.0).min(total_time.0).max(start.0));
            let words = segment
                .words
                .into_iter()
                .map(|mut word| {
                    word.start = Time(offset.0.saturating_add(word.start.0).min(total_time.0));
                    word.end = Time(offset.0.saturating_add(word.end.0).min(total_time.0).max(word.start.0));
                    word
                })
                .collect();
            owned.push(SpeechSegment {
                start,
                end,
                words,
                ..segment
            });
        }
        on_segments(&owned);
    }
    progress(1.0);
    Ok(())
}
