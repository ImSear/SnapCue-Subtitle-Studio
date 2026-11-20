//! Intermediate "Automatic" mode: picks Qwen3-ASR 0.6B or Parakeet TDT 0.6B v3
//! based on language, audio duration and RAM. It is a pure function.
//!
//! Rules (provisional: the thresholds are not measured and will be revised
//! once they are):
//!
//! 1. Explicit language within the 25 European languages of Parakeet (including
//!    Spanish): Parakeet TDT 0.6B v3.
//! 2. Explicit language outside that list (Chinese, Japanese, etc.): Qwen3-ASR 0.6B,
//!    which covers more languages.
//! 3. No language (automatic detection): Parakeet if RAM is low or if the audio
//!    is short; Qwen3-ASR 0.6B if the audio is long and RAM is sufficient.

use super::ModelId;
use crate::speech::LanguageCode;
use searsub_contracts::Time;

/// European languages covered by Parakeet TDT 0.6B v3 (to be confirmed in the spike).
pub const IDIOMAS_PARAKEET: &[&str] = &[
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt",
    "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
];

const GIB: u64 = 1024 * 1024 * 1024;
/// Below this RAM, automatic detection prefers Parakeet.
pub const RAM_MINIMA_QWEN_AUTOMATICO: u64 = 8 * GIB;
/// Audio longer than this uses Qwen in automatic detection (10 minutes).
const DURACION_LARGA: Time = Time(600_000_000);

/// Picks the Intermediate model for an audio clip.
///
/// `language` accepts `None`, an empty string or `"auto"` for automatic
/// detection. `ram_bytes` is the machine's available physical RAM.
pub fn choose_intermediate(language: Option<&str>, duration: Time, ram_bytes: u64) -> ModelId {
    let explicit = language
        .map(LanguageCode::new)
        .filter(|code| !matches!(code.as_str(), "" | "auto"));
    match explicit {
        Some(code) if IDIOMAS_PARAKEET.contains(&code.primary()) => ModelId::Parakeet06BV3,
        Some(_) => ModelId::Qwen3Asr06B,
        None => {
            if ram_bytes < RAM_MINIMA_QWEN_AUTOMATICO || duration <= DURACION_LARGA {
                ModelId::Parakeet06BV3
            } else {
                ModelId::Qwen3Asr06B
            }
        }
    }
}

