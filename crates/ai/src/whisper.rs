//! Local transcription with `whisper.cpp` loaded at runtime (phase 7).
//!
//! The DLL (`whisper.dll`, built from whisper.cpp with
//! `scripts/build-whisper-mingw.ps1`) is not a build-time link: it is loaded
//! with `libloading` (like ffms2/libass) and the symbols of the `whisper.h`
//! C API are bound.
//!
//! - **Verified layout**: `WhisperFullParams` mirrors the `struct
//!   whisper_full_params` of tag `b5454`, and `validate_layout` checks, against
//!   the default values returned by the DLL itself, that the offsets
//!   match (if the tag changes, the struct must be reviewed).
//! - **Progress and cancellation**: `progress_callback` (0..100) and
//!   `abort_callback` (checks the job's [`Cancellation`]) are installed, so
//!   Cancel stops inference without waiting for it to finish.
//! - **Logging**: `whisper_log_set` routes whisper.cpp messages to a
//!   readable buffer (`take_log`) instead of cluttering the console.
//! - **Models**: `ggml-*.bin` from ggml-org/whisper.cpp
//!   (`scripts/fetch-whisper-model.ps1`); found in
//!   `SNAPCUE_WHISPER_MODEL`, `%LOCALAPPDATA%/SnapCue/models/whisper`, next
//!   to the executable (`whisper-models/`) and in the development checkout.
//!
//! Whisper works with mono PCM at 16 kHz: [`to_mono_16k`] converts any
//! interleaved `AudioBuffer` (any rate and channel count) to that format
//! with mono mixing and linear resampling (the same rule as `resample.rs`
//! in `snapcue-media`).
//!
//! - **Models**: besides `tiny`, `base`, `small` and any other `ggml-*.bin`
//!   are supported; selection is by path (the panel lists the directory).
//! - **VAD**: [`TranscribeOptions::vad`] chooses between whisper.cpp's VAD with
//!   the Silero model (recommended) and the energy VAD from [`crate::vad`]
//!   (always available; fallback when the model is missing). The times
//!   returned by whisper are already on the original timeline.

use crate::vad::{detect_speech, EnergyVadParams, SpeechPlan, SpeechRegion};
use snapcue_contracts::{t, tf, Cancellation, Time};
use std::{
    ffi::{c_char, c_float, c_int, c_void, CStr, CString},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        Arc, Mutex, OnceLock,
    },
};

#[cfg(windows)]
use libloading::os::windows::{Library as OsLibrary, LOAD_WITH_ALTERED_SEARCH_PATH};
use libloading::Library;

/// whisper.cpp tag the DLL is built with and whose layout is mirrored.
pub const WHISPER_TAG: &str = "b5454";
/// Sample rate expected by the model.
pub const SAMPLE_RATE: u32 = 16_000;
/// Default thread count (0 = automatic: physical cores, at most 8).
pub const DEFAULT_THREADS: usize = 0;
/// Prefix of whisper.cpp's Silero VAD models (`ggml-silero-*.bin`).
pub const VAD_MODEL_PREFIX: &str = "ggml-silero";

/// Voice engine errors.
#[derive(Debug)]
pub enum WhisperError {
    DllMissing,
    DllLoad { path: PathBuf, message: String },
    MissingSymbol(String),
    ModelMissing,
    ModelLoad { path: PathBuf, message: String },
    Audio(String),
    Inference(i32),
    Cancelled,
    Message(String),
}

impl std::fmt::Display for WhisperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WhisperError::DllMissing => f.write_str(&t!(
                "whisper.dll no encontrada: defina SNAPCUE_WHISPER_DLL o coloque runtime/downloads/whisper-b5454-mingw/whisper.dll"
            )),
            WhisperError::DllLoad { path, message } => write!(
                f,
                "{}",
                tf!("no se pudo cargar whisper.dll ({path}): {message}", path = path.display(), message = message)
            ),
            WhisperError::MissingSymbol(name) => write!(
                f,
                "{}",
                tf!("whisper.dll no exporta {name} (¿otra compilación de whisper.cpp?)", name = name)
            ),
            WhisperError::ModelMissing => f.write_str(&t!(
                "modelo de voz no encontrado: descargue uno con scripts/fetch-whisper-model.ps1 (p. ej. ggml-tiny.bin)"
            )),
            WhisperError::ModelLoad { path, message } => write!(
                f,
                "{}",
                tf!("no se pudo cargar el modelo {path}: {message}", path = path.display(), message = message)
            ),
            WhisperError::Audio(detail) => write!(f, "{}: {detail}", t!("audio inválido")),
            WhisperError::Inference(code) => {
                write!(f, "{}", tf!("la inferencia falló con código {code}", code = code))
            }
            WhisperError::Cancelled => f.write_str(&t!("operación cancelada")),
            WhisperError::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for WhisperError {}

/// Short result type of the module.
pub type WhisperResult<T> = std::result::Result<T, WhisperError>;

/// Transcribed segment (times in the scale of the submitted audio).
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperSegment {
    pub start: Time,
    pub end: Time,
    pub text: String,
    /// Average probability of the text tokens (0..1; `1.0` without tokens).
    pub confidence: f32,
    /// Probability that the segment is not speech (0..1).
    pub no_speech_prob: f32,
}

/// Full transcription.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcription {
    /// Detected or forced language (`es`, `en`, …).
    pub language: Option<String>,
    pub segments: Vec<WhisperSegment>,
}

impl Transcription {
    /// Full text, one segment per line.
    pub fn text(&self) -> String {
        self.segments
            .iter()
            .map(|segment| segment.text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.segments.iter().all(|s| s.text.trim().is_empty())
    }
}

/// Transcription options.
#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    /// `None` or `"auto"` = automatic detection; `Some("es")` = force language.
    pub language: Option<String>,
    /// Translate to English (a Whisper capability) instead of transcribing.
    pub translate: bool,
    /// Compute threads (`0` = automatic: physical cores, at most 8).
    pub n_threads: usize,
    /// Optional initial text (context) for the decoder.
    pub initial_prompt: Option<String>,
    /// Audio offset in ms (`0` = from the start).
    pub offset_ms: i64,
    /// Duration to process in ms (`0` = everything submitted).
    pub duration_ms: i64,
    /// Voice activity detection (see [`VadOptions`]).
    pub vad: VadOptions,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            language: None,
            translate: false,
            n_threads: DEFAULT_THREADS,
            initial_prompt: None,
            offset_ms: 0,
            duration_ms: 0,
            vad: VadOptions::Off,
        }
    }
}

/// Voice activity detection mode for a transcription.
///
/// whisper.cpp's VAD (Silero model) trims inference to the regions with
/// speech and is the most accurate, but it needs `ggml-silero-*.bin`; without it
/// it falls back transparently to the energy VAD from [`crate::vad`].
#[derive(Debug, Clone)]
pub enum VadOptions {
    /// No VAD: the full audio is submitted.
    Off,
    /// whisper.cpp's VAD with the Silero model. `model = None` uses the discovered
    /// model (`SNAPCUE_WHISPER_VAD_MODEL` or the models directory).
    Silero {
        model: Option<PathBuf>,
        params: WhisperVadParams,
    },
    /// Forces the energy VAD from [`crate::vad`] (no DLL needed).
    Energy(EnergyVadParams),
}

impl Default for VadOptions {
    fn default() -> Self {
        Self::Off
    }
}

impl VadOptions {
    /// Silero VAD with default parameters and automatic discovery.
    pub fn silero() -> Self {
        Self::Silero {
            model: None,
            params: WhisperVadParams::whisper_defaults(),
        }
    }

    /// Is any VAD enabled?
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Effective VAD after resolving the Silero model.
enum EffectiveVad {
    Off,
    Silero(PathBuf),
    Energy(EnergyVadParams),
}

/// Resolves the requested mode: if Silero is requested but the model is missing, it falls back to energy.
fn resolve_vad(options: &VadOptions) -> (EffectiveVad, Option<String>) {
    match options {
        VadOptions::Off => (EffectiveVad::Off, None),
        VadOptions::Energy(params) => (EffectiveVad::Energy(*params), None),
        VadOptions::Silero { model, .. } => {
            let resolved = model
                .clone()
                .filter(|path| path.is_file())
                .or_else(discover_vad_model)
                .filter(|path| path.is_file());
            match resolved {
                Some(path) => (EffectiveVad::Silero(path), None),
                None => (
                    EffectiveVad::Energy(EnergyVadParams::default()),
                    Some(
                        "modelo Silero no encontrado (scripts/fetch-whisper-model.ps1 -Vad); \
                         se usa VAD por energía"
                            .to_owned(),
                    ),
                ),
            }
        }
    }
}

// ------------------------------------------------------------------ FFI ----

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhisperAhead {
    pub n_text_layer: c_int,
    pub n_head: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhisperAheads {
    pub n_heads: usize,
    pub heads: *const WhisperAhead,
}

/// `struct whisper_context_params` of tag `b5454`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhisperContextParams {
    pub use_gpu: bool,
    pub flash_attn: bool,
    pub gpu_device: c_int,
    pub dtw_token_timestamps: bool,
    pub dtw_aheads_preset: c_int,
    pub dtw_n_top: c_int,
    pub dtw_aheads: WhisperAheads,
    pub dtw_mem_size: usize,
}

impl Default for WhisperContextParams {
    fn default() -> Self {
        Self {
            use_gpu: false,
            flash_attn: false,
            gpu_device: 0,
            dtw_token_timestamps: false,
            dtw_aheads_preset: 0,
            dtw_n_top: 0,
            dtw_aheads: WhisperAheads {
                n_heads: 0,
                heads: std::ptr::null(),
            },
            dtw_mem_size: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WhisperGreedy {
    pub best_of: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WhisperBeamSearch {
    pub beam_size: c_int,
    pub patience: c_float,
}

/// `whisper_vad_params` of tag `b5454`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct WhisperVadParams {
    pub threshold: c_float,
    pub min_speech_duration_ms: c_int,
    pub min_silence_duration_ms: c_int,
    pub max_speech_duration_s: c_float,
    pub speech_pad_ms: c_int,
    pub samples_overlap: c_float,
}

impl WhisperVadParams {
    /// Values of `whisper_vad_default_params()` in `b5454` (checked against
    /// the DLL in the tests; if the tag changes, [`WhisperApi::vad_default_params`]
    /// returns the DLL's own values at run time).
    pub fn whisper_defaults() -> Self {
        Self {
            threshold: 0.5,
            min_speech_duration_ms: 250,
            min_silence_duration_ms: 100,
            max_speech_duration_s: f32::MAX,
            speech_pad_ms: 30,
            samples_overlap: 0.1,
        }
    }
}

pub type ProgressCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut c_void);
pub type AbortCallback = unsafe extern "C" fn(*mut c_void) -> bool;
pub type SegmentCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut c_void);
pub type EncoderBeginCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool;
pub type LogitsFilterCallback = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    c_int,
    *mut c_float,
    *mut c_void,
);

/// `struct whisper_full_params` of tag `b5454` (same order and types as
/// `whisper.h`; `validate_layout` checks it against the DLL).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhisperFullParams {
    pub strategy: c_int,
    pub n_threads: c_int,
    pub n_max_text_ctx: c_int,
    pub offset_ms: c_int,
    pub duration_ms: c_int,
    pub translate: bool,
    pub no_context: bool,
    pub no_timestamps: bool,
    pub single_segment: bool,
    pub print_special: bool,
    pub print_progress: bool,
    pub print_realtime: bool,
    pub print_timestamps: bool,
    pub token_timestamps: bool,
    pub thold_pt: c_float,
    pub thold_ptsum: c_float,
    pub max_len: c_int,
    pub split_on_word: bool,
    pub max_tokens: c_int,
    pub debug_mode: bool,
    pub audio_ctx: c_int,
    pub tdrz_enable: bool,
    pub suppress_regex: *const c_char,
    pub initial_prompt: *const c_char,
    pub carry_initial_prompt: bool,
    pub prompt_tokens: *const c_void,
    pub prompt_n_tokens: c_int,
    pub language: *const c_char,
    pub detect_language: bool,
    pub suppress_blank: bool,
    pub suppress_nst: bool,
    pub temperature: c_float,
    pub max_initial_ts: c_float,
    pub length_penalty: c_float,
    pub temperature_inc: c_float,
    pub entropy_thold: c_float,
    pub logprob_thold: c_float,
    pub no_speech_thold: c_float,
    pub greedy: WhisperGreedy,
    pub beam_search: WhisperBeamSearch,
    pub new_segment_callback: Option<SegmentCallback>,
    pub new_segment_callback_user_data: *mut c_void,
    pub progress_callback: Option<ProgressCallback>,
    pub progress_callback_user_data: *mut c_void,
    pub encoder_begin_callback: Option<EncoderBeginCallback>,
    pub encoder_begin_callback_user_data: *mut c_void,
    pub abort_callback: Option<AbortCallback>,
    pub abort_callback_user_data: *mut c_void,
    pub logits_filter_callback: Option<LogitsFilterCallback>,
    pub logits_filter_callback_user_data: *mut c_void,
    pub grammar_rules: *const c_void,
    pub n_grammar_rules: usize,
    pub i_start_rule: usize,
    pub grammar_penalty: c_float,
    pub vad: bool,
    pub vad_model_path: *const c_char,
    pub vad_params: WhisperVadParams,
}

impl Default for WhisperFullParams {
    /// Default values of `whisper_full_default_params(GREEDY)` in `b5454`
    /// (with `print_progress`/`print_realtime` off: progress arrives through
    /// the callback).
    fn default() -> Self {
        Self {
            strategy: WHISPER_SAMPLING_GREEDY,
            n_threads: 4,
            n_max_text_ctx: 16384,
            offset_ms: 0,
            duration_ms: 0,
            translate: false,
            no_context: true,
            no_timestamps: false,
            single_segment: false,
            print_special: false,
            print_progress: false,
            print_realtime: false,
            print_timestamps: false,
            token_timestamps: false,
            thold_pt: 0.01,
            thold_ptsum: 0.01,
            max_len: 0,
            split_on_word: false,
            max_tokens: 0,
            debug_mode: false,
            audio_ctx: 0,
            tdrz_enable: false,
            suppress_regex: std::ptr::null(),
            initial_prompt: std::ptr::null(),
            carry_initial_prompt: false,
            prompt_tokens: std::ptr::null(),
            prompt_n_tokens: 0,
            language: std::ptr::null(),
            detect_language: false,
            suppress_blank: true,
            suppress_nst: false,
            temperature: 0.0,
            max_initial_ts: 1.0,
            length_penalty: -1.0,
            temperature_inc: 0.2,
            entropy_thold: 2.4,
            logprob_thold: -1.0,
            no_speech_thold: 0.6,
            greedy: WhisperGreedy { best_of: 5 },
            beam_search: WhisperBeamSearch {
                beam_size: -1,
                patience: -1.0,
            },
            new_segment_callback: None,
            new_segment_callback_user_data: std::ptr::null_mut(),
            progress_callback: None,
            progress_callback_user_data: std::ptr::null_mut(),
            encoder_begin_callback: None,
            encoder_begin_callback_user_data: std::ptr::null_mut(),
            abort_callback: None,
            abort_callback_user_data: std::ptr::null_mut(),
            logits_filter_callback: None,
            logits_filter_callback_user_data: std::ptr::null_mut(),
            grammar_rules: std::ptr::null(),
            n_grammar_rules: 0,
            i_start_rule: 0,
            grammar_penalty: 0.0,
            vad: false,
            vad_model_path: std::ptr::null(),
            vad_params: WhisperVadParams::default(),
        }
    }
}

/// Sampling strategy from `whisper.h`.
pub const WHISPER_SAMPLING_GREEDY: c_int = 0;

type WhisperVersion = unsafe extern "C" fn() -> *const c_char;
type WhisperInitFromFile = unsafe extern "C" fn(*const c_char, WhisperContextParams) -> *mut c_void;
type WhisperFree = unsafe extern "C" fn(*mut c_void);
type WhisperFullDefaultParamsByRef =
    unsafe extern "C" fn(c_int) -> *mut WhisperFullParams;
type WhisperFull =
    unsafe extern "C" fn(*mut c_void, WhisperFullParams, *const c_float, c_int) -> c_int;
type WhisperFullNSegments = unsafe extern "C" fn(*mut c_void) -> c_int;
type WhisperFullGetSegmentT0 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type WhisperFullGetSegmentT1 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type WhisperFullGetSegmentText = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;
type WhisperFullGetSegmentNoSpeechProb = unsafe extern "C" fn(*mut c_void, c_int) -> c_float;
type WhisperFullNTokens = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type WhisperFullGetTokenText = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> *const c_char;
type WhisperFullGetTokenP = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_float;
type WhisperFullLangId = unsafe extern "C" fn(*mut c_void) -> c_int;
type WhisperLangStr = unsafe extern "C" fn(c_int) -> *const c_char;
type WhisperLogSet = unsafe extern "C" fn(Option<LogCallback>, *mut c_void);
type LogCallback = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);
type WhisperVadDefaultParams = unsafe extern "C" fn() -> WhisperVadParams;
type WhisperFullNVadSegments = unsafe extern "C" fn(*mut c_void) -> c_int;
type WhisperFullGetVadSegmentT0 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type WhisperFullGetVadSegmentT1 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;

/// Symbols bound from `whisper.dll`.
pub struct WhisperApi {
    _library: Library,
    pub version: WhisperVersion,
    pub init_from_file: WhisperInitFromFile,
    pub free: WhisperFree,
    pub full_default_params_by_ref: WhisperFullDefaultParamsByRef,
    pub full: WhisperFull,
    pub full_n_segments: WhisperFullNSegments,
    pub full_get_segment_t0: WhisperFullGetSegmentT0,
    pub full_get_segment_t1: WhisperFullGetSegmentT1,
    pub full_get_segment_text: WhisperFullGetSegmentText,
    pub full_get_segment_no_speech_prob: WhisperFullGetSegmentNoSpeechProb,
    pub full_n_tokens: WhisperFullNTokens,
    pub full_get_token_text: WhisperFullGetTokenText,
    pub full_get_token_p: WhisperFullGetTokenP,
    pub full_lang_id: WhisperFullLangId,
    pub lang_str: WhisperLangStr,
    pub log_set: Option<WhisperLogSet>,
    /// Optional VAD (present in tag `b5454`).
    pub vad_default_params: Option<WhisperVadDefaultParams>,
    pub full_n_vad_segments: Option<WhisperFullNVadSegments>,
    pub full_get_vad_segment_t0: Option<WhisperFullGetVadSegmentT0>,
    pub full_get_vad_segment_t1: Option<WhisperFullGetVadSegmentT1>,
}

/// Loads a DLL resolving its dependencies in its own directory
/// (the same rule as the libass renderer).
fn load_library(path: &Path) -> std::result::Result<Library, libloading::Error> {
    #[cfg(windows)]
    {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        unsafe { OsLibrary::load_with_flags(&absolute, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(|library| library.into())
    }
    #[cfg(not(windows))]
    {
        unsafe { Library::new(path) }
    }
}

impl WhisperApi {
    /// Loads `whisper.dll` from an explicit path and binds the symbols.
    pub fn load(path: &Path) -> WhisperResult<Self> {
        unsafe {
            let library = load_library(path).map_err(|e| WhisperError::DllLoad {
                path: path.to_path_buf(),
                message: e.to_string(),
            })?;
            let version: WhisperVersion = *library
                .get(b"whisper_version\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_version".into()))?;
            let init_from_file: WhisperInitFromFile = *library
                .get(b"whisper_init_from_file_with_params\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_init_from_file_with_params".into()))?;
            let free: WhisperFree = *library
                .get(b"whisper_free\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_free".into()))?;
            let full_default_params_by_ref: WhisperFullDefaultParamsByRef = *library
                .get(b"whisper_full_default_params_by_ref\0")
                .map_err(|_| {
                    WhisperError::MissingSymbol("whisper_full_default_params_by_ref".into())
                })?;
            let full: WhisperFull = *library
                .get(b"whisper_full\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full".into()))?;
            let full_n_segments: WhisperFullNSegments = *library
                .get(b"whisper_full_n_segments\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_n_segments".into()))?;
            let full_get_segment_t0: WhisperFullGetSegmentT0 = *library
                .get(b"whisper_full_get_segment_t0\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_get_segment_t0".into()))?;
            let full_get_segment_t1: WhisperFullGetSegmentT1 = *library
                .get(b"whisper_full_get_segment_t1\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_get_segment_t1".into()))?;
            let full_get_segment_text: WhisperFullGetSegmentText = *library
                .get(b"whisper_full_get_segment_text\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_get_segment_text".into()))?;
            let full_get_segment_no_speech_prob: WhisperFullGetSegmentNoSpeechProb = *library
                .get(b"whisper_full_get_segment_no_speech_prob\0")
                .map_err(|_| {
                    WhisperError::MissingSymbol("whisper_full_get_segment_no_speech_prob".into())
                })?;
            let full_n_tokens: WhisperFullNTokens = *library
                .get(b"whisper_full_n_tokens\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_n_tokens".into()))?;
            let full_get_token_text: WhisperFullGetTokenText = *library
                .get(b"whisper_full_get_token_text\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_get_token_text".into()))?;
            let full_get_token_p: WhisperFullGetTokenP = *library
                .get(b"whisper_full_get_token_p\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_get_token_p".into()))?;
            let full_lang_id: WhisperFullLangId = *library
                .get(b"whisper_full_lang_id\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_full_lang_id".into()))?;
            let lang_str: WhisperLangStr = *library
                .get(b"whisper_lang_str\0")
                .map_err(|_| WhisperError::MissingSymbol("whisper_lang_str".into()))?;
            let log_set: Option<WhisperLogSet> = library.get(b"whisper_log_set\0").ok().map(|s| *s);
            let vad_default_params: Option<WhisperVadDefaultParams> =
                library.get(b"whisper_vad_default_params\0").ok().map(|s| *s);
            let full_n_vad_segments: Option<WhisperFullNVadSegments> = library
                .get(b"whisper_full_n_vad_segments\0")
                .ok()
                .map(|s| *s);
            let full_get_vad_segment_t0: Option<WhisperFullGetVadSegmentT0> = library
                .get(b"whisper_full_get_vad_segment_t0\0")
                .ok()
                .map(|s| *s);
            let full_get_vad_segment_t1: Option<WhisperFullGetVadSegmentT1> = library
                .get(b"whisper_full_get_vad_segment_t1\0")
                .ok()
                .map(|s| *s);
            Ok(Self {
                version,
                init_from_file,
                free,
                full_default_params_by_ref,
                full,
                full_n_segments,
                full_get_segment_t0,
                full_get_segment_t1,
                full_get_segment_text,
                full_get_segment_no_speech_prob,
                full_n_tokens,
                full_get_token_text,
                full_get_token_p,
                full_lang_id,
                lang_str,
                log_set,
                vad_default_params,
                full_n_vad_segments,
                full_get_vad_segment_t0,
                full_get_vad_segment_t1,
                _library: library,
            })
        }
    }

    /// Loaded whisper.cpp version (for example `1.9.5-dev`).
    pub fn library_version(&self) -> String {
        unsafe {
            let raw = (self.version)();
            if raw.is_null() {
                return String::new();
            }
            CStr::from_ptr(raw).to_string_lossy().into_owned()
        }
    }

    /// Installs whisper.cpp logging into a readable buffer.
    pub fn install_log_sink(&self) {
        if let Some(log_set) = self.log_set {
            let _ = LOG_ENABLED.store(true, Ordering::Relaxed);
            unsafe { log_set(Some(log_trampoline), std::ptr::null_mut()) };
        }
    }

    /// The DLL's default VAD parameters, if it exports the function; otherwise,
    /// the tag values documented by [`WhisperVadParams::whisper_defaults`].
    pub fn vad_default_params(&self) -> WhisperVadParams {
        match self.vad_default_params {
            Some(defaults) => unsafe { defaults() },
            None => WhisperVadParams::whisper_defaults(),
        }
    }

    /// Validates the layout of [`WhisperFullParams`] against the default values
    /// returned by the DLL itself (if an offset does not match, the values are
    /// garbage and the function returns `Err` with the detail).
    pub fn validate_layout(&self) -> std::result::Result<(), String> {
        unsafe {
            let defaults = (self.full_default_params_by_ref)(WHISPER_SAMPLING_GREEDY);
            if defaults.is_null() {
                return Err(t!("whisper_full_default_params_by_ref devolvió NULL"));
            }
            let d = &*defaults;
            let checks: Vec<(&str, String, String)> = vec![
                ("n_max_text_ctx", d.n_max_text_ctx.to_string(), "16384".to_owned()),
                ("print_timestamps", d.print_timestamps.to_string(), "true".to_owned()),
                ("no_context", d.no_context.to_string(), "true".to_owned()),
                ("suppress_blank", d.suppress_blank.to_string(), "true".to_owned()),
                ("temperature_inc", format!("{:.2}", d.temperature_inc), "0.20".to_owned()),
                ("entropy_thold", format!("{:.2}", d.entropy_thold), "2.40".to_owned()),
                ("no_speech_thold", format!("{:.2}", d.no_speech_thold), "0.60".to_owned()),
                ("greedy.best_of", d.greedy.best_of.to_string(), "5".to_owned()),
                ("beam_search.beam_size", d.beam_search.beam_size.to_string(), "-1".to_owned()),
                ("detect_language", d.detect_language.to_string(), "false".to_owned()),
            ];
            let mut failures = Vec::new();
            for (name, got, want) in checks {
                if got != want {
                    failures.push(tf!("{name} = {got} (esperado {want})", name = name, got = got, want = want));
                }
            }
            let language = if d.language.is_null() {
                "null".to_owned()
            } else {
                CStr::from_ptr(d.language).to_string_lossy().into_owned()
            };
            if language != "en" {
                failures.push(tf!("language = {language} (esperado en)", language = language));
            }
            if failures.is_empty() {
                Ok(())
            } else {
                Err(tf!(
                    "layout de whisper_full_params no coincide con {tag}: {failures}",
                    tag = WHISPER_TAG,
                    failures = failures.join(", ")
                ))
            }
        }
    }
}

// ------------------------------------------------------------- registro ----

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LOG_ENABLED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn log_trampoline(_level: c_int, text: *const c_char, _user_data: *mut c_void) {
    if !LOG_ENABLED.load(Ordering::Relaxed) || text.is_null() {
        return;
    }
    let message = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .trim_end()
        .to_owned();
    if message.is_empty() {
        return;
    }
    if let Ok(mut log) = LOG.lock() {
        if log.len() < 2000 {
            log.push(message);
        }
    }
}

/// whisper.cpp messages collected since the last call (diagnostics).
pub fn take_log() -> Vec<String> {
    LOG.lock().map(|mut log| std::mem::take(&mut *log)).unwrap_or_default()
}

// --------------------------------------------------------------- motor ----

/// State shared with the `whisper_full` callbacks.
struct Callbacks {
    progress: AtomicI32,
    cancel: Cancellation,
}

unsafe extern "C" fn progress_trampoline(
    _ctx: *mut c_void,
    _state: *mut c_void,
    progress: c_int,
    user_data: *mut c_void,
) {
    if let Some(state) = unsafe { (user_data as *const Callbacks).as_ref() } {
        state.progress.store(progress, Ordering::Relaxed);
    }
}

unsafe extern "C" fn abort_trampoline(user_data: *mut c_void) -> bool {
    match unsafe { (user_data as *const Callbacks).as_ref() } {
        Some(state) => state.cancel.0.load(Ordering::Relaxed),
        None => false,
    }
}

/// Transcription engine with a loaded model.
pub struct WhisperEngine {
    api: WhisperApi,
    context: *mut c_void,
    model: PathBuf,
    last_vad_segments: Vec<SpeechRegion>,
    last_vad_note: Option<String>,
}

// The whisper.cpp context is used exclusively from one thread at a time.
unsafe impl Send for WhisperEngine {}

impl Drop for WhisperEngine {
    fn drop(&mut self) {
        if !self.context.is_null() {
            unsafe { (self.api.free)(self.context) };
            self.context = std::ptr::null_mut();
        }
    }
}

impl WhisperEngine {
    /// Loads `whisper.dll` (discovered or explicit) and a GGML model.
    pub fn load(model: &Path) -> WhisperResult<Self> {
        let dll = discover_whisper_dll().ok_or(WhisperError::DllMissing)?;
        Self::load_with_dll(&dll, model)
    }

    /// Loads with an explicit DLL.
    pub fn load_with_dll(dll: &Path, model: &Path) -> WhisperResult<Self> {
        if !model.is_file() {
            return Err(WhisperError::ModelMissing);
        }
        let api = WhisperApi::load(dll)?;
        api.install_log_sink();
        let model_c = CString::new(model.to_string_lossy().as_bytes())
            .map_err(|_| WhisperError::Message(t!("ruta de modelo con byte NUL")))?;
        let params = WhisperContextParams::default();
        let context = unsafe { (api.init_from_file)(model_c.as_ptr(), params) };
        if context.is_null() {
            return Err(WhisperError::ModelLoad {
                path: model.to_path_buf(),
                message: take_log()
                    .last()
                    .cloned()
                    .unwrap_or_else(|| t!("whisper_init_from_file_with_params devolvió NULL")),
            });
        }
        Ok(Self {
            api,
            context,
            model: model.to_path_buf(),
            last_vad_segments: Vec::new(),
            last_vad_note: None,
        })
    }

    /// Path of the loaded model.
    pub fn model_path(&self) -> &Path {
        &self.model
    }

    /// Version of the DLL in use.
    pub fn library_version(&self) -> String {
        self.api.library_version()
    }

    /// Speech regions of the last transcription (empty without VAD).
    pub fn last_vad_segments(&self) -> &[SpeechRegion] {
        &self.last_vad_segments
    }

    /// Note from the last transcription (for example, fallback to the energy VAD).
    pub fn last_vad_note(&self) -> Option<&str> {
        self.last_vad_note.as_deref()
    }

    /// Regions reported by whisper.cpp's internal VAD (centiseconds → µs).
    fn read_vad_segments(&self) -> Vec<SpeechRegion> {
        let (Some(count_fn), Some(t0_fn), Some(t1_fn)) = (
            self.api.full_n_vad_segments,
            self.api.full_get_vad_segment_t0,
            self.api.full_get_vad_segment_t1,
        ) else {
            return Vec::new();
        };
        let count = unsafe { count_fn(self.context) }.max(0);
        let mut regions = Vec::with_capacity(count as usize);
        for index in 0..count {
            let t0 = unsafe { t0_fn(self.context, index) };
            let t1 = unsafe { t1_fn(self.context, index) };
            regions.push(SpeechRegion {
                start: Time::from_ms(t0.saturating_mul(10)),
                end: Time::from_ms(t1.saturating_mul(10)),
            });
        }
        regions
    }

    /// Transcribes mono 16 kHz PCM (see [`to_mono_16k`]).
    ///
    /// `progress` receives the percentage (0..100) reported by whisper.cpp and
    /// `cancel` aborts the running inference (the result is
    /// [`WhisperError::Cancelled`]).
    pub fn transcribe(
        &mut self,
        samples: &[f32],
        options: &TranscribeOptions,
        progress: &dyn Fn(i32),
        cancel: &Cancellation,
    ) -> WhisperResult<Transcription> {
        if self.context.is_null() {
            return Err(WhisperError::Message(t!("motor sin contexto cargado")));
        }
        if samples.is_empty() {
            return Err(WhisperError::Audio(t!("sin muestras para transcribir")));
        }
        if samples.len() > c_int::MAX as usize {
            return Err(WhisperError::Audio(t!("demasiadas muestras de una vez")));
        }

        self.last_vad_segments.clear();
        self.last_vad_note = None;
        let (vad, vad_note) = resolve_vad(&options.vad);
        self.last_vad_note = vad_note;

        // Energy VAD: the speech regions are concatenated and the block is
        // transcribed; the times are relocated with the plan at the end.
        let plan = match &vad {
            EffectiveVad::Energy(params) => {
                let regions = detect_speech(samples, params);
                let plan = SpeechPlan::from_regions(samples, &regions);
                if plan.is_empty() {
                    self.last_vad_note =
                        Some(t!("VAD por energía: no se detectó voz"));
                    progress(100);
                    return Ok(Transcription {
                        language: None,
                        segments: Vec::new(),
                    });
                }
                self.last_vad_segments = regions;
                Some(plan)
            }
            _ => None,
        };
        let input: &[f32] = plan.as_ref().map(SpeechPlan::samples).unwrap_or(samples);

        let mut params = WhisperFullParams::default();
        params.n_threads = if options.n_threads == 0 {
            default_threads()
        } else {
            options.n_threads.min(64) as c_int
        };
        params.translate = options.translate;
        params.offset_ms = options.offset_ms.max(0).min(c_int::MAX as i64) as c_int;
        params.duration_ms = options.duration_ms.max(0).min(c_int::MAX as i64) as c_int;
        // Single-pass greedy decoding. With `temperature_inc > 0`
        // whisper.cpp re-decodes each low-confidence run up to
        // five times at increasing temperatures, with `best_of` candidates
        // sampled each time: this is the main cost on difficult audio. With 0 there is
        // a single pass at temperature 0 (no sampling, `best_of` does not apply).
        params.temperature_inc = 0.0;
        params.greedy.best_of = 1;

        let language = options
            .language
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("auto"));
        let language_c = match language {
            Some(code) => Some(
                CString::new(code)
                    .map_err(|_| WhisperError::Message(t!("idioma con byte NUL")))?,
            ),
            None => None,
        };
        match &language_c {
            Some(code) => {
                params.language = code.as_ptr();
                params.detect_language = false;
            }
            None => {
                // `language = nullptr` makes whisper.cpp detect the language and
                // keep transcribing. `detect_language = true` would be *detection only*
                // (b5454: `if (params.detect_language) return 0;`).
                params.language = std::ptr::null();
                params.detect_language = false;
            }
        }
        let prompt_c = match options
            .initial_prompt
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(prompt) => Some(
                CString::new(prompt)
                    .map_err(|_| WhisperError::Message(t!("prompt con byte NUL")))?,
            ),
            None => None,
        };
        if let Some(prompt) = &prompt_c {
            params.initial_prompt = prompt.as_ptr();
        }

        // whisper.cpp VAD (Silero): the model lives until after `full`.
        let mut vad_path_c: Option<CString> = None;
        if let EffectiveVad::Silero(path) = &vad {
            let vad_params = match &options.vad {
                VadOptions::Silero { params, .. } => *params,
                _ => self.api.vad_default_params(),
            };
            match CString::new(path.to_string_lossy().as_bytes()) {
                Ok(code) => {
                    params.vad = true;
                    params.vad_params = vad_params;
                    vad_path_c = Some(code);
                }
                Err(_) => {
                    self.last_vad_note =
                        Some(t!("ruta de VAD con byte NUL; se desactiva el VAD"));
                }
            }
        }
        if let Some(code) = &vad_path_c {
            params.vad_model_path = code.as_ptr();
        }

        let shared = Callbacks {
            progress: AtomicI32::new(0),
            cancel: cancel.clone(),
        };
        params.progress_callback = Some(progress_trampoline);
        params.progress_callback_user_data =
            (&shared as *const Callbacks).cast_mut().cast::<c_void>();
        params.abort_callback = Some(abort_trampoline);
        params.abort_callback_user_data =
            (&shared as *const Callbacks).cast_mut().cast::<c_void>();

        let code = unsafe {
            (self.api.full)(
                self.context,
                params,
                input.as_ptr(),
                input.len() as c_int,
            )
        };
        if cancel.0.load(Ordering::Relaxed) {
            return Err(WhisperError::Cancelled);
        }
        if code != 0 {
            return Err(WhisperError::Inference(code));
        }
        progress(100);

        // whisper.cpp's VAD exposes its own regions on the original
        // timeline; they are kept as evidence/reference.
        if matches!(vad, EffectiveVad::Silero(_)) {
            self.last_vad_segments = self.read_vad_segments();
        }

        let language = unsafe {
            let id = (self.api.full_lang_id)(self.context);
            let raw = (self.api.lang_str)(id);
            if raw.is_null() {
                None
            } else {
                Some(CStr::from_ptr(raw).to_string_lossy().into_owned())
            }
        };

        let count = unsafe { (self.api.full_n_segments)(self.context) }.max(0);
        let mut segments = Vec::with_capacity(count as usize);
        for index in 0..count {
            let t0 = unsafe { (self.api.full_get_segment_t0)(self.context, index) };
            let t1 = unsafe { (self.api.full_get_segment_t1)(self.context, index) };
            let raw = unsafe { (self.api.full_get_segment_text)(self.context, index) };
            let text = if raw.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned()
            };
            let no_speech_prob =
                unsafe { (self.api.full_get_segment_no_speech_prob)(self.context, index) };
            let confidence = self.segment_confidence(index);
            // whisper.cpp reports centiseconds; with the energy VAD the
            // time is relative to the speech block and is relocated to the original.
            let start = Time::from_ms(t0.saturating_mul(10));
            let end = Time::from_ms(t1.saturating_mul(10));
            let (start, end) = match &plan {
                Some(plan) => (plan.original_time(start), plan.original_time(end)),
                None => (start, end),
            };
            segments.push(WhisperSegment {
                start,
                end,
                text,
                confidence,
                no_speech_prob,
            });
        }
        Ok(Transcription { language, segments })
    }

    /// Average probability of the segment's text tokens (special tokens
    /// such as `[...]` are skipped).
    fn segment_confidence(&self, index: c_int) -> f32 {
        let tokens = unsafe { (self.api.full_n_tokens)(self.context, index) }.max(0);
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for token in 0..tokens {
            let raw = unsafe { (self.api.full_get_token_text)(self.context, index, token) };
            if raw.is_null() {
                continue;
            }
            let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy();
            if text.starts_with('[') {
                continue;
            }
            let p = unsafe { (self.api.full_get_token_p)(self.context, index, token) };
            if p.is_finite() && p >= 0.0 {
                sum += p;
                count += 1;
            }
        }
        if count == 0 {
            1.0
        } else {
            sum / count as f32
        }
    }

    /// Validates the struct layout against the loaded DLL.
    pub fn validate_layout(&self) -> std::result::Result<(), String> {
        self.api.validate_layout()
    }
}

/// Default threads: physical cores, at most [`MAX_DEFAULT_THREADS`].
/// SMT threads barely help inference and compete for cache.
fn default_threads() -> c_int {
    physical_cores()
        .filter(|&cores| cores > 0)
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(4)
        .clamp(1, MAX_DEFAULT_THREADS) as c_int
}

/// Default thread limit.
const MAX_DEFAULT_THREADS: usize = 8;

/// Physical cores of the machine (on Windows, the `RelationProcessorCore`
/// entries of `GetLogicalProcessorInformation`; on other platforms, `None`).
#[cfg(windows)]
fn physical_cores() -> Option<usize> {
    /// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION` on x64 (32 bytes).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessorInformation {
        _mask: usize,
        relationship: u32,
        _reserved: [u64; 2],
    }
    const RELATION_PROCESSOR_CORE: u32 = 0;
    unsafe extern "system" {
        fn GetLogicalProcessorInformation(
            buffer: *mut ProcessorInformation,
            returned_length: *mut u32,
        ) -> i32;
    }
    let item = std::mem::size_of::<ProcessorInformation>() as u32;
    let mut length: u32 = 0;
    // Without a buffer it fails with ERROR_INSUFFICIENT_BUFFER and leaves the required size in `length`.
    unsafe { GetLogicalProcessorInformation(std::ptr::null_mut(), &mut length) };
    if length < item {
        return None;
    }
    let mut buffer = vec![
        ProcessorInformation {
            _mask: 0,
            relationship: 0,
            _reserved: [0; 2],
        };
        (length / item) as usize
    ];
    if unsafe { GetLogicalProcessorInformation(buffer.as_mut_ptr(), &mut length) } == 0 {
        return None;
    }
    let returned = (length / item) as usize;
    Some(
        buffer[..returned]
            .iter()
            .filter(|info| info.relationship == RELATION_PROCESSOR_CORE)
            .count(),
    )
}

#[cfg(not(windows))]
fn physical_cores() -> Option<usize> {
    None
}

// --------------------------------------------------------- descubrimiento --

/// Finds `whisper.dll`: explicit variable, next to the executable and the
/// repository's development bundle.
pub fn discover_whisper_dll() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_WHISPER_DLL") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["whisper.dll", "runtime/whisper.dll"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("downloads")
        .join("whisper-b5454-mingw")
        .join("whisper.dll");
    if dev.is_file() {
        return Some(dev);
    }
    None
}

/// Directory with Whisper GGML models, if it exists. If `SNAPCUE_WHISPER_MODEL`
/// points to a file, its containing folder counts as the models directory.
pub fn discover_model_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_WHISPER_MODEL") {
        if let Some(parent) = Path::new(&explicit).parent() {
            if parent.is_dir() && Path::new(&explicit).is_file() {
                return Some(parent.to_path_buf());
            }
        }
    }
    if let Ok(models) = snapcue_platform::paths::models_dir() {
        let path = models.join("whisper");
        if path.is_dir() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["whisper-models", "models/whisper"] {
                let candidate = dir.join(name);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("downloads")
        .join("whisper-models");
    if dev.is_dir() {
        return Some(dev);
    }
    None
}

/// `ggml-*.bin` models in the models directory, sorted by name.
pub fn list_models(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut models: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("ggml-") && name.ends_with(".bin"))
        })
        .collect();
    models.sort();
    models
}

/// Default model: `SNAPCUE_WHISPER_MODEL` or the first `ggml-*.bin`
/// found (`ggml-tiny.bin`/`ggml-base.bin` are preferred by size).
pub fn discover_model() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_WHISPER_MODEL") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let dir = discover_model_dir()?;
    let models = list_models(&dir);
    for preferred in ["ggml-tiny.bin", "ggml-base.bin", "ggml-small.bin"] {
        if let Some(found) = models
            .iter()
            .find(|path| path.file_name().is_some_and(|name| name == preferred))
        {
            return Some(found.clone());
        }
    }
    models.into_iter().next()
}

/// Silero VAD model (`ggml-silero-*.bin`): `SNAPCUE_WHISPER_VAD_MODEL` or the
/// models directory.
pub fn discover_vad_model() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SNAPCUE_WHISPER_VAD_MODEL") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let dir = discover_model_dir()?;
    list_models(&dir).into_iter().find(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(VAD_MODEL_PREFIX))
    })
}

// -------------------------------------------------------------- audio ----

/// Converts interleaved samples (any rate and channels) to mono 16 kHz
/// f32, which is what the model expects: mono mix and linear resampling.
pub fn to_mono_16k(samples: &[f32], channels: u16, sample_rate: u32) -> WhisperResult<Vec<f32>> {
    if channels == 0 {
        return Err(WhisperError::Audio(t!("sin canales")));
    }
    if sample_rate == 0 {
        return Err(WhisperError::Audio(t!("tasa de muestreo inválida")));
    }
    let channels = channels as usize;
    if samples.len() % channels != 0 {
        return Err(WhisperError::Audio(tf!(
            "muestras no alineadas con {channels} canales",
            channels = channels
        )));
    }
    let frames = samples.len() / channels;
    if frames == 0 {
        return Ok(Vec::new());
    }
    // At integer ratios the existing linear interpolator samples exactly
    // the original frame. Mix just those frames, without a full-track buffer.
    if sample_rate % SAMPLE_RATE == 0 {
        let stride = (sample_rate / SAMPLE_RATE) as usize;
        let output = ((frames as f64) / stride as f64).round() as usize;
        return Ok(samples.chunks_exact(channels).step_by(stride).take(output)
            .map(|channels| channels.iter().sum::<f32>() / channels.len() as f32).collect());
    }
    // Mix to mono.
    let mono: Vec<f32> = if channels == 1 {
        samples.to_vec()
    } else {
        (0..frames)
            .map(|frame| {
                let base = frame * channels;
                samples[base..base + channels].iter().sum::<f32>() / channels as f32
            })
            .collect()
    };
    if sample_rate == SAMPLE_RATE {
        return Ok(mono);
    }
    // Linear resampling (same rule as `snapcue_media::resample`).
    let out_frames = ((frames as f64) * (SAMPLE_RATE as f64) / (sample_rate as f64)).round() as usize;
    if out_frames == 0 {
        return Ok(Vec::new());
    }
    let step = sample_rate as f64 / SAMPLE_RATE as f64;
    let mut out = Vec::with_capacity(out_frames);
    for frame in 0..out_frames {
        let position = frame as f64 * step;
        let lower = position.floor() as usize;
        let upper = (lower + 1).min(mono.len() - 1);
        let fraction = (position - lower as f64) as f32;
        let a = mono[lower.min(mono.len() - 1)];
        let b = mono[upper];
        out.push(a + (b - a) * fraction);
    }
    Ok(out)
}

/// Duration of a block of mono 16 kHz samples.
pub fn duration_of(samples: &[f32]) -> Time {
    Time((samples.len() as i64).saturating_mul(1_000_000) / SAMPLE_RATE as i64)
}

/// Once available, the loaded API for quick lookups (diagnostics).
static CACHED_API: OnceLock<Arc<Mutex<Option<WhisperApi>>>> = OnceLock::new();

/// Loads the DLL once and reuses the instance (diagnostics/UI).
pub fn with_api<T>(body: impl FnOnce(&WhisperApi) -> T) -> WhisperResult<T> {
    let cell = CACHED_API.get_or_init(|| Arc::new(Mutex::new(None)));
    let mut guard = cell
        .lock()
        .map_err(|_| WhisperError::Message(t!("lock de whisper envenenado")))?;
    if guard.is_none() {
        let dll = discover_whisper_dll().ok_or(WhisperError::DllMissing)?;
        *guard = Some(WhisperApi::load(&dll)?);
    }
    let api = guard.as_ref().expect("api cargada");
    Ok(body(api))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_16k_downmixes_and_resamples() {
        // 1 s stereo at 48 kHz with constant per-channel values: mix = 0.5.
        let mut stereo = Vec::with_capacity(48_000 * 2);
        for _ in 0..48_000 {
            stereo.push(1.0);
            stereo.push(0.0);
        }
        let mono = to_mono_16k(&stereo, 2, 48_000).unwrap();
        assert_eq!(mono.len(), 16_000);
        assert!(mono.iter().all(|sample| (*sample - 0.5).abs() < 1e-6));
    }

    #[test]
    fn mono_16k_passes_through_16k_mono() {
        let samples: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        let out = to_mono_16k(&samples, 1, 16_000).unwrap();
        assert_eq!(out, samples);
        assert_eq!(duration_of(&out), Time(62_500));
    }

    #[test]
    fn mono_16k_rejects_bad_input() {
        assert!(to_mono_16k(&[0.0, 0.1, 0.2], 2, 16_000).is_err());
        assert!(to_mono_16k(&[], 0, 16_000).is_err());
        assert!(to_mono_16k(&[0.0], 1, 0).is_err());
        assert!(to_mono_16k(&[], 1, 16_000).unwrap().is_empty());
    }

    #[test]
    fn resample_preserves_a_ramp() {
        // Ramp from 8 kHz → 16 kHz: twice the samples and the same slope.
        let ramp: Vec<f32> = (0..800).map(|i| i as f32 / 800.0).collect();
        let out = to_mono_16k(&ramp, 1, 8_000).unwrap();
        assert_eq!(out.len(), 1600);
        assert!((out[0] - 0.0).abs() < 1e-6);
        assert!((out[1599] - ramp[799]).abs() < 0.01);
    }

    #[test]
    fn params_defaults_match_whisper_cpp() {
        let params = WhisperFullParams::default();
        assert_eq!(params.n_max_text_ctx, 16384);
        assert_eq!(params.greedy.best_of, 5);
        assert_eq!(params.beam_search.beam_size, -1);
        assert!(params.suppress_blank);
        // `detect_language` means "detection only" in b5454: it is never enabled for
        // transcribing (automatic language is requested with `language = nullptr`).
        assert!(!params.detect_language);
        assert!((params.temperature_inc - 0.2).abs() < 1e-6);
        assert!((params.entropy_thold - 2.4).abs() < 1e-6);
        // Struct size as expected by b5454 on x86_64.
        assert_eq!(std::mem::size_of::<WhisperFullParams>(), 304);
        assert_eq!(std::mem::size_of::<WhisperContextParams>(), 48);
    }
    #[test]
    fn vad_options_resolve_and_defaults() {
        assert!(!VadOptions::default().is_enabled());
        assert!(!TranscribeOptions::default().vad.is_enabled());
        assert!(VadOptions::silero().is_enabled());
        assert!(matches!(
            resolve_vad(&VadOptions::Energy(EnergyVadParams::default())).0,
            EffectiveVad::Energy(_)
        ));
        assert!(matches!(resolve_vad(&VadOptions::Off).0, EffectiveVad::Off));
        // A nonexistent Silero model is never passed to the DLL: it falls back to energy.
        let bogus = VadOptions::Silero {
            model: Some(PathBuf::from("Z:/no/existe/ggml-silero.bin")),
            params: WhisperVadParams::whisper_defaults(),
        };
        let (effective, note) = resolve_vad(&bogus);
        if discover_vad_model().is_none() {
            assert!(matches!(effective, EffectiveVad::Energy(_)));
            assert!(note.is_some());
        }
        let defaults = WhisperVadParams::whisper_defaults();
        assert!((defaults.threshold - 0.5).abs() < 1e-6);
        assert_eq!(defaults.min_speech_duration_ms, 250);
        assert_eq!(defaults.min_silence_duration_ms, 100);
        assert_eq!(defaults.speech_pad_ms, 30);
        assert!((defaults.samples_overlap - 0.1).abs() < 1e-6);
        assert!(defaults.max_speech_duration_s.is_finite());
    }

    #[test]
    fn transcription_text_joins_segments() {
        let transcription = Transcription {
            language: Some("es".into()),
            segments: vec![
                WhisperSegment {
                    start: Time::from_ms(0),
                    end: Time::from_ms(1000),
                    text: "  hola ".into(),
                    confidence: 0.9,
                    no_speech_prob: 0.01,
                },
                WhisperSegment {
                    start: Time::from_ms(1000),
                    end: Time::from_ms(2000),
                    text: "mundo".into(),
                    confidence: 0.8,
                    no_speech_prob: 0.02,
                },
                WhisperSegment {
                    start: Time::from_ms(2000),
                    end: Time::from_ms(3000),
                    text: "   ".into(),
                    confidence: 1.0,
                    no_speech_prob: 0.0,
                },
            ],
        };
        assert_eq!(transcription.text(), "hola\nmundo");
        assert!(!transcription.is_empty());
    }

    #[test]
    fn missing_dll_reports_path_and_fails() {
        let err = WhisperApi::load(Path::new("Z:/no/existe/whisper.dll"))
            .err()
            .expect("no debe cargar una DLL inexistente");
        assert!(matches!(err, WhisperError::DllLoad { .. }), "{err}");
    }

    #[test]
    fn default_threads_are_physical_cores_capped_at_eight() {
        let threads = default_threads();
        assert!((1..=MAX_DEFAULT_THREADS as c_int).contains(&threads), "{threads}");
        if let Some(cores) = physical_cores() {
            assert!(cores >= 1);
            assert_eq!(threads, cores.min(MAX_DEFAULT_THREADS) as c_int);
        }
    }

    #[test]
    fn list_models_filters_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ggml-tiny.bin"), b"x").unwrap();
        std::fs::write(dir.path().join("ggml-base.bin"), b"x").unwrap();
        std::fs::write(dir.path().join("otro.bin"), b"x").unwrap();
        std::fs::write(dir.path().join("ggml-x.txt"), b"x").unwrap();
        let models = list_models(dir.path());
        let names: Vec<String> = models
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["ggml-base.bin", "ggml-tiny.bin"]);
        assert!(list_models(Path::new("Z:/no/existe")).is_empty());
    }
}
