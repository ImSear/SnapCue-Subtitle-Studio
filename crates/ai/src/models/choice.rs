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
use snapcue_contracts::Time;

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

#[cfg(test)]
mod tests {
    use super::*;

    const RAM_ALTA: u64 = 16 * GIB;
    const RAM_BAJA: u64 = 4 * GIB;
    const CORTO: Time = Time(30_000_000);
    const LARGO: Time = Time(3_600_000_000);

    #[test]
    fn spanish_goes_to_parakeet() {
        assert_eq!(choose_intermediate(Some("es"), LARGO, RAM_ALTA), ModelId::Parakeet06BV3);
        assert_eq!(choose_intermediate(Some("es-ES"), CORTO, RAM_BAJA), ModelId::Parakeet06BV3);
    }

    #[test]
    fn languages_outside_parakeet_go_to_qwen() {
        assert_eq!(choose_intermediate(Some("zh"), CORTO, RAM_ALTA), ModelId::Qwen3Asr06B);
        assert_eq!(choose_intermediate(Some("ja"), LARGO, RAM_BAJA), ModelId::Qwen3Asr06B);
    }

    #[test]
    fn automatic_detection_prefers_parakeet_for_short_audio() {
        for language in [None, Some(""), Some("auto")] {
            assert_eq!(choose_intermediate(language, CORTO, RAM_ALTA), ModelId::Parakeet06BV3);
        }
    }

    #[test]
    fn automatic_detection_uses_qwen_only_for_long_audio_with_enough_ram() {
        assert_eq!(choose_intermediate(None, LARGO, RAM_ALTA), ModelId::Qwen3Asr06B);
        assert_eq!(choose_intermediate(None, LARGO, RAM_BAJA), ModelId::Parakeet06BV3);
    }

    #[test]
    fn the_result_is_always_an_intermediate_model() {
        for language in [None, Some("es"), Some("zh"), Some("de")] {
            for ram in [RAM_BAJA, RAM_ALTA] {
                for duration in [CORTO, LARGO] {
                    let chosen = choose_intermediate(language, duration, ram);
                    assert!(
                        matches!(chosen, ModelId::Parakeet06BV3 | ModelId::Qwen3Asr06B),
                        "{chosen:?}"
                    );
                }
            }
        }
    }
}
