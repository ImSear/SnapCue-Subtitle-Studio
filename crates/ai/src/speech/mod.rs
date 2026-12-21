//! Shared voice recognition contract (three modes: Supreme, Intermediate and
//! Fast). This module only defines the trait, the data types and the shared
//! chunking; the concrete engines (whisper.cpp, Qwen3-ASR, Parakeet,
//! Moonshine, SenseVoice) implement [`SpeechEngine`] in their own module.
//!
//! - [`SpeechEngine`] receives mono 16 kHz audio and returns segments with
//!   times on that audio's scale. Cancellation is cooperative: the engine
//!   must check [`Cancellation`] often (see [`mock::MockSpeech`]).
//! - [`transcribe_chunked`] splits long audio with the shared VAD
//!   ([`crate::vad`]): spans of at most 35 s, 0.5 s overlap and cuts at
//!   silence, and merges the segments offsetting each span's time.
//! - [`SpeechSegment::words`] stays empty when the engine does not provide
//!   per-word timings; sentence alignment is handled by the VAD.

pub mod chunking;
pub mod mock;
pub mod whisper_speech;

use crate::vad::EnergyVadParams;
use snapcue_contracts::{Cancellation, Result, Time};

pub use chunking::{plan_chunks, transcribe_chunked, transcribe_chunked_streaming, Chunk};
pub use mock::MockSpeech;
pub use whisper_speech::WhisperSpeech;

/// Lowercase language code with a hyphen (`es`, `en`, `zh-cn`).
///
/// It is normalized when the value is created: no spaces, lowercase and `-`
/// instead of `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LanguageCode(String);

impl LanguageCode {
    pub fn new(code: impl AsRef<str>) -> Self {
        Self(code.as_ref().trim().to_lowercase().replace('_', "-"))
    }

    /// Full normalized code (`zh-cn`).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Primary subtag (`zh` for `zh-cn`).
    pub fn primary(&self) -> &str {
        self.0.split('-').next().unwrap_or("")
    }
}

impl std::fmt::Display for LanguageCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Word with its timings (only when the engine provides them).
#[derive(Debug, Clone, PartialEq)]
pub struct WordTiming {
    pub start: Time,
    pub end: Time,
    pub text: String,
}

/// Recognized text segment.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSegment {
    pub start: Time,
    pub end: Time,
    pub text: String,
    /// Per-word timings; empty if the model does not provide them.
    pub words: Vec<WordTiming>,
    /// Average confidence (0..1) if the engine computes it.
    pub confidence: Option<f32>,
    /// Language detected or forced for this segment, if known.
    pub language: Option<LanguageCode>,
}

/// Chunking and voice activity detection parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadOptions {
    /// Shared energy VAD parameters.
    pub params: EnergyVadParams,
    /// Maximum duration of each span sent to the engine (35 s by default).
    pub max_chunk: Time,
    /// Overlap between consecutive spans (0.5 s by default).
    pub overlap: Time,
}

impl Default for VadOptions {
    fn default() -> Self {
        Self {
            params: EnergyVadParams::default(),
            max_chunk: Time(35_000_000),
            overlap: Time(500_000),
        }
    }
}

/// Options for a transcription.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechOptions {
    /// `None` = automatic language.
    pub language: Option<LanguageCode>,
    /// Translate to English instead of transcribing (if the model supports it).
    pub translate: bool,
    /// Context text for the decoder (proper names, terms).
    pub initial_prompt: Option<String>,
    pub vad: VadOptions,
}

impl Default for SpeechOptions {
    fn default() -> Self {
        Self {
            language: None,
            translate: false,
            initial_prompt: None,
            vad: VadOptions::default(),
        }
    }
}

/// Voice recognition engine.
///
/// `audio` arrives as mono 16 kHz. `progress` receives a 0..1 fraction and
/// `cancel` must be checked during inference; cancelling returns
/// `Error::Cancelled`.
pub trait SpeechEngine {
    /// Stable identifier of the engine or model.
    fn id(&self) -> &str;
    /// Languages the engine declares to support.
    fn languages(&self) -> &[LanguageCode];
    /// Loads the model into memory.
    fn load(&mut self) -> Result<()>;
    /// Recognizes `audio` (one span, no more than `options.vad.max_chunk`).
    fn transcribe(
        &mut self,
        audio: &[f32],
        options: &SpeechOptions,
        progress: &dyn Fn(f32),
        cancel: &Cancellation,
    ) -> Result<Vec<SpeechSegment>>;
    /// Frees the model from memory.
    fn unload(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_code_is_normalized() {
        let code = LanguageCode::new("  ZH_cn ");
        assert_eq!(code.as_str(), "zh-cn");
        assert_eq!(code.primary(), "zh");
        assert_eq!(LanguageCode::new("es").primary(), "es");
    }

    #[test]
    fn default_vad_matches_the_contract() {
        let vad = VadOptions::default();
        assert_eq!(vad.max_chunk, Time::from_ms(35_000));
        assert_eq!(vad.overlap, Time::from_ms(500));
    }
}
