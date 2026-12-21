//! Media engine: decoding video/audio through FFMS2 (FFmpeg) loaded at runtime.
//!
//! This crate implements the `MediaService` contract with a real decoder.
//! FFMS2 (`ffms2.dll`) is loaded with `libloading` so the process starts even
//! when the DLL is absent; `open` then fails with a clear message.
//!
//! Key behaviours (verified with tests):
//! - Index files live in the caller-provided cache directory, named from
//!   CRC-like identity: path + size + modification time (blake3, not CRC32),
//!   following `ffms2cache` conventions.
//! - Timecodes use the real per-frame PTS (VFR safe): `pts * Num / Den`
//!   converted to microseconds with the track time base.
//! - Frames are delivered packed as RGBA (`stride == width * 4`) with the same
//!   flip/rotation post-processing.
//! - Audio is decoded as interleaved `f32` and, when the requested rate
//!   differs from the source, converted with the documented provisional
//!   linear resampler (see `resample`). Tracks that do not fit the RAM budget
//!   (`AUDIO_RAM_LIMIT_BYTES`) are kept in a memory-mapped temp file instead
//!   of RAM (see `pcm`), with the same `&[f32]` view for consumers.
//! - Indexing reports progress through `Cancellation` and aborts promptly.
//! - Waveform peaks and spectra are derived per block with `rustfft` (see
//!   `analysis`), on the decoded buffer, without touching playback audio.

mod analysis;
mod cache;
mod ffi;
pub mod fixtures;
mod ffms;
mod hdr;
pub mod pcm;
mod resample;
#[cfg(test)]
mod reference;
mod timecodes;
mod yuv;

pub use analysis::{spectrogram, spectrum_column, waveform_peaks};
pub use snapcue_contracts::WaveformPeaks;
pub use cache::FrameCache;
pub use ffms::{indexing_percent, FfmsMediaService, AUDIO_RAM_LIMIT_BYTES, DEFAULT_FRAME_CACHE_BYTES};
pub use ffi::discover_dll;
pub use pcm::MappedPcm;
pub use timecodes::{
    assume_fps, cfr_timecodes, parse_timecodes, parse_timecodes_for_frames, write_timecodes_v1_cfr,
    write_timecodes_v2,
};
