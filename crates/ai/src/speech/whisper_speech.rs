//! Adapter from [`WhisperEngine`] to the [`SpeechEngine`] contract.
//!
//! Translates [`SpeechOptions`] (language, translation, context) to
//! [`TranscribeOptions`] and converts whisper.cpp segments to
//! [`SpeechSegment`]. Engine-dependent configuration (whisper.cpp threads
//! and VAD) lives in the adapter, not in each call.

use super::{LanguageCode, SpeechEngine, SpeechOptions, SpeechSegment};
use crate::whisper::{
    TranscribeOptions, VadOptions as WhisperVad, WhisperEngine, WhisperError, DEFAULT_THREADS,
};
use searsub_contracts::{error, t, Cancellation, Error, Result, Time};
use std::path::{Path, PathBuf};

/// Recommended span for [`transcribe_chunked`](super::transcribe_chunked):
/// whisper.cpp's 30 s window. A 35 s span forces the encoder to
/// process two windows (the second almost empty), so 30 s is the
/// cost-optimal point.
pub const WHISPER_CHUNK: Time = Time(30_000_000);

/// Whisper (ggml) engine for the common voice contract.
pub struct WhisperSpeech {
    id: String,
    model: PathBuf,
    languages: Vec<LanguageCode>,
    threads: usize,
    vad: WhisperVad,
    engine: Option<WhisperEngine>,
}

impl WhisperSpeech {
    /// Engine for `model` (a `ggml-*.bin`). Not loaded until [`SpeechEngine::load`].
    pub fn new(model: impl Into<PathBuf>) -> Self {
        let model = model.into();
        let name = model
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        // `.en` models only speak English; multilingual ones declare an empty
        // list ("any code Whisper accepts").
        let languages = if name.contains(".en.") || name.ends_with(".en.bin") {
            vec![LanguageCode::new("en")]
        } else {
            Vec::new()
        };
        Self {
            id: format!("whisper:{name}"),
            model,
            languages,
            threads: DEFAULT_THREADS,
            vad: WhisperVad::Off,
            engine: None,
        }
    }

    /// Compute threads (`0` = automatic: physical up to 8).
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    /// whisper.cpp internal VAD (Silero recommended). Off by default:
    /// chunking already discards silences with the energy VAD.
    pub fn with_whisper_vad(mut self, vad: WhisperVad) -> Self {
        self.vad = vad;
        self
    }

    /// Model path.
    pub fn model_path(&self) -> &Path {
        &self.model
    }
}

fn to_error(err: WhisperError) -> Error {
    match err {
        WhisperError::Cancelled => Error::Cancelled,
        other => error(other.to_string()),
    }
}

impl SpeechEngine for WhisperSpeech {
    fn id(&self) -> &str {
        &self.id
    }

    fn languages(&self) -> &[LanguageCode] {
        &self.languages
    }

    fn load(&mut self) -> Result<()> {
        self.engine = None;
        self.engine = Some(WhisperEngine::load(&self.model).map_err(to_error)?);
        Ok(())
    }

    fn transcribe(
        &mut self,
        audio: &[f32],
        options: &SpeechOptions,
        progress: &dyn Fn(f32),
        cancel: &Cancellation,
    ) -> Result<Vec<SpeechSegment>> {
        cancel.check()?;
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| error(t!("el modelo de Whisper no está cargado")))?;
        let whisper_options = TranscribeOptions {
            language: options.language.as_ref().map(|code| code.as_str().to_owned()),
            translate: options.translate,
            n_threads: self.threads,
            initial_prompt: options.initial_prompt.clone(),
            offset_ms: 0,
            duration_ms: 0,
            vad: self.vad.clone(),
        };
        let report = |percent: i32| progress(percent as f32 / 100.0);
        let transcription = engine
            .transcribe(audio, &whisper_options, &report, cancel)
            .map_err(to_error)?;
        let language = transcription.language.as_deref().map(LanguageCode::new);
        Ok(transcription
            .segments
            .into_iter()
            .map(|segment| SpeechSegment {
                start: segment.start,
                end: segment.end,
                text: segment.text,
                words: Vec::new(),
                confidence: Some(segment.confidence),
                language: language.clone(),
            })
            .collect())
    }

    fn unload(&mut self) {
        self.engine = None;
    }
}
