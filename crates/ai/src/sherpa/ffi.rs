//! Hand-written FFI over the sherpa-onnx C API (`c-api.h`, v2.0.0).
//!
//! The DLL is not a link-time dependency: it is discovered and loaded at run
//! time with `libloading`, so the application still starts (and reports the
//! engine as unavailable) when the files are missing. The C structs below are
//! `#[repr(C)]` copies of the header; the order and types must match
//! `include/sherpa-onnx/c-api/c-api.h` from the release in use.

#![allow(non_snake_case)]

use std::{
    ffi::{c_char, c_float, c_int},
    path::{Path, PathBuf},
};

use libloading::Library;
#[cfg(windows)]
use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library as OsLibrary};

/// Zero-initialised C struct (all pointers null, counters zero).
///
/// # Safety
/// Only valid for the plain C structs declared in this module.
pub(crate) fn zeroed<T>() -> T {
    unsafe { std::mem::zeroed() }
}

// ---------------------------------------------------------------------------
// C structs (c-api.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FeatureConfig {
    pub sample_rate: c_int,
    pub feature_dim: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TransducerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub joiner: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ParaformerModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NemoEncDecCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WhisperModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub language: *const c_char,
    pub task: *const c_char,
    pub tail_paddings: c_int,
    pub enable_token_timestamps: c_int,
    pub enable_segment_timestamps: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CanaryModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub src_lang: *const c_char,
    pub tgt_lang: *const c_char,
    pub use_pnc: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CohereTranscribeModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub language: *const c_char,
    pub use_punct: c_int,
    pub use_itn: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FireRedAsrModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FireRedAsrCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MoonshineModelConfig {
    pub preprocessor: *const c_char,
    pub encoder: *const c_char,
    pub uncached_decoder: *const c_char,
    pub cached_decoder: *const c_char,
    pub merged_decoder: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TdnnModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OfflineLmConfig {
    pub model: *const c_char,
    pub scale: c_float,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SenseVoiceModelConfig {
    pub model: *const c_char,
    pub language: *const c_char,
    pub use_itn: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DolphinModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ZipformerCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WenetCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OmnilingualAsrCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FunAsrNanoModelConfig {
    pub encoder_adaptor: *const c_char,
    pub llm: *const c_char,
    pub embedding: *const c_char,
    pub tokenizer: *const c_char,
    pub system_prompt: *const c_char,
    pub user_prompt: *const c_char,
    pub max_new_tokens: c_int,
    pub temperature: c_float,
    pub top_p: c_float,
    pub seed: c_int,
    pub language: *const c_char,
    pub itn: c_int,
    pub hotwords: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Qwen3AsrModelConfig {
    pub conv_frontend: *const c_char,
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub tokenizer: *const c_char,
    pub max_total_len: c_int,
    pub max_new_tokens: c_int,
    pub temperature: c_float,
    pub top_p: c_float,
    pub seed: c_int,
    pub hotwords: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MedAsrCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OfflineModelConfig {
    pub transducer: TransducerModelConfig,
    pub paraformer: ParaformerModelConfig,
    pub nemo_ctc: NemoEncDecCtcModelConfig,
    pub whisper: WhisperModelConfig,
    pub tdnn: TdnnModelConfig,
    pub tokens: *const c_char,
    pub num_threads: c_int,
    pub debug: c_int,
    pub provider: *const c_char,
    pub model_type: *const c_char,
    pub modeling_unit: *const c_char,
    pub bpe_vocab: *const c_char,
    pub telespeech_ctc: *const c_char,
    pub sense_voice: SenseVoiceModelConfig,
    pub moonshine: MoonshineModelConfig,
    pub fire_red_asr: FireRedAsrModelConfig,
    pub dolphin: DolphinModelConfig,
    pub zipformer_ctc: ZipformerCtcModelConfig,
    pub canary: CanaryModelConfig,
    pub wenet_ctc: WenetCtcModelConfig,
    pub omnilingual: OmnilingualAsrCtcModelConfig,
    pub medasr: MedAsrCtcModelConfig,
    pub funasr_nano: FunAsrNanoModelConfig,
    pub fire_red_asr_ctc: FireRedAsrCtcModelConfig,
    pub qwen3_asr: Qwen3AsrModelConfig,
    pub cohere_transcribe: CohereTranscribeModelConfig,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HomophoneReplacerConfig {
    pub dict_dir: *const c_char,
    pub lexicon: *const c_char,
    pub rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OfflineCtcFstDecoderConfig {
    pub graph: *const c_char,
    pub max_active: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OfflineRecognizerConfig {
    pub feat_config: FeatureConfig,
    pub model_config: OfflineModelConfig,
    pub lm_config: OfflineLmConfig,
    pub decoding_method: *const c_char,
    pub max_active_paths: c_int,
    pub hotwords_file: *const c_char,
    pub hotwords_score: c_float,
    pub rule_fsts: *const c_char,
    pub rule_fars: *const c_char,
    pub blank_penalty: c_float,
    pub hr: HomophoneReplacerConfig,
    pub ctc_fst_decoder_config: OfflineCtcFstDecoderConfig,
}

/// Opaque recognizer handle.
#[repr(C)]
pub struct OfflineRecognizer {
    _private: [u8; 0],
}

/// Opaque stream handle.
#[repr(C)]
pub struct OfflineStream {
    _private: [u8; 0],
}

#[repr(C)]
pub struct OfflineRecognizerResult {
    pub text: *const c_char,
    pub timestamps: *mut c_float,
    pub count: c_int,
    pub tokens: *const c_char,
    pub tokens_arr: *const *const c_char,
    pub json: *const c_char,
    pub lang: *const c_char,
    pub emotion: *const c_char,
    pub event: *const c_char,
    pub durations: *mut c_float,
    pub ys_log_probs: *mut c_float,
    pub segment_timestamps: *const c_float,
    pub segment_durations: *const c_float,
    pub segment_texts: *const c_char,
    pub segment_texts_arr: *const *const c_char,
    pub segment_count: c_int,
}

// ---------------------------------------------------------------------------
// Symbols
// ---------------------------------------------------------------------------

type VersionStr = unsafe extern "C" fn() -> *const c_char;
type CreateRecognizer =
    unsafe extern "C" fn(*const OfflineRecognizerConfig) -> *const OfflineRecognizer;
type DestroyRecognizer = unsafe extern "C" fn(*const OfflineRecognizer);
type CreateStream = unsafe extern "C" fn(*const OfflineRecognizer) -> *const OfflineStream;
type DestroyStream = unsafe extern "C" fn(*const OfflineStream);
type AcceptWaveform = unsafe extern "C" fn(*const OfflineStream, c_int, *const c_float, c_int);
type StreamSetOption = unsafe extern "C" fn(*const OfflineStream, *const c_char, *const c_char);
type DecodeStream = unsafe extern "C" fn(*const OfflineRecognizer, *const OfflineStream);
type GetResult = unsafe extern "C" fn(*const OfflineStream) -> *const OfflineRecognizerResult;
type DestroyResult = unsafe extern "C" fn(*const OfflineRecognizerResult);

/// Symbols bound from `sherpa-onnx-c-api.dll`.
pub struct SherpaApi {
    _onnxruntime: Option<Library>,
    _library: Library,
    pub create_recognizer: CreateRecognizer,
    pub destroy_recognizer: DestroyRecognizer,
    pub create_stream: CreateStream,
    pub destroy_stream: DestroyStream,
    pub accept_waveform: AcceptWaveform,
    pub stream_set_option: Option<StreamSetOption>,
    pub decode_stream: DecodeStream,
    pub get_result: GetResult,
    pub destroy_result: DestroyResult,
    version: Option<VersionStr>,
    onnxruntime_version: Option<VersionStr>,
}

// The library and its function pointers are immutable; the recognizer is the
// only stateful object and it is used from one thread at a time.
unsafe impl Send for SherpaApi {}
unsafe impl Sync for SherpaApi {}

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

/// Resolves the directory that contains the sherpa-onnx DLLs.
///
/// A caller-provided path may be either the directory with the DLLs or the
/// extracted release root (`.../sherpa-onnx-v2.0.0-win-x64-shared-MT-Release`),
/// in which case `lib/` is used.
pub fn find_dll_dir(path: &Path) -> Option<PathBuf> {
    if path.join("sherpa-onnx-c-api.dll").is_file() {
        return Some(path.to_path_buf());
    }
    let lib = path.join("lib");
    if lib.join("sherpa-onnx-c-api.dll").is_file() {
        return Some(lib);
    }
    let bin = path.join("bin");
    if bin.join("sherpa-onnx-c-api.dll").is_file() {
        return Some(bin);
    }
    None
}

impl SherpaApi {
    /// Loads the DLLs from `dir` (the directory that contains
    /// `sherpa-onnx-c-api.dll`). `onnxruntime.dll` is preloaded from the same
    /// directory so its dependencies resolve even when the process working
    /// directory is elsewhere.
    pub fn load(dir: &Path) -> std::result::Result<Self, String> {
        let dll = dir.join("sherpa-onnx-c-api.dll");
        if !dll.is_file() {
            return Err(format!("no se encontró {}", dll.display()));
        }
        let onnx = dir.join("onnxruntime.dll");
        let onnxruntime = if onnx.is_file() {
            match load_library(&onnx) {
                Ok(library) => Some(library),
                Err(error) => {
                    return Err(format!("no se pudo cargar {}: {error}", onnx.display()));
                }
            }
        } else {
            None
        };
        let library = load_library(&dll)
            .map_err(|error| format!("no se pudo cargar {}: {error}", dll.display()))?;
        unsafe {
            macro_rules! symbol {
                ($name:literal) => {
                    *library.get($name).map_err(|_| {
                        format!("sherpa-onnx-c-api.dll no exporta {}", stringify!($name))
                    })?
                };
            }
            let create_recognizer = symbol!(b"SherpaOnnxCreateOfflineRecognizer\0");
            let destroy_recognizer = symbol!(b"SherpaOnnxDestroyOfflineRecognizer\0");
            let create_stream = symbol!(b"SherpaOnnxCreateOfflineStream\0");
            let destroy_stream = symbol!(b"SherpaOnnxDestroyOfflineStream\0");
            let accept_waveform = symbol!(b"SherpaOnnxAcceptWaveformOffline\0");
            let stream_set_option = library
                .get::<StreamSetOption>(b"SherpaOnnxOfflineStreamSetOption\0")
                .ok()
                .map(|symbol| *symbol);
            let decode_stream = symbol!(b"SherpaOnnxDecodeOfflineStream\0");
            let get_result = symbol!(b"SherpaOnnxGetOfflineStreamResult\0");
            let destroy_result = symbol!(b"SherpaOnnxDestroyOfflineRecognizerResult\0");
            let version = library
                .get::<VersionStr>(b"SherpaOnnxGetVersionStr\0")
                .ok()
                .map(|symbol| *symbol);
            let onnxruntime_version = library
                .get::<VersionStr>(b"SherpaOnnxGetOnnxruntimeVersionStr\0")
                .ok()
                .map(|symbol| *symbol);
            Ok(Self {
                _onnxruntime: onnxruntime,
                _library: library,
                create_recognizer,
                destroy_recognizer,
                create_stream,
                destroy_stream,
                accept_waveform,
                stream_set_option,
                decode_stream,
                get_result,
                destroy_result,
                version,
                onnxruntime_version,
            })
        }
    }

    /// sherpa-onnx version reported by the DLL.
    pub fn version(&self) -> Option<String> {
        self.version.map(|function| unsafe { c_string(function()) })
    }

    /// ONNX Runtime version reported by the DLL.
    pub fn onnxruntime_version(&self) -> Option<String> {
        self.onnxruntime_version
            .map(|function| unsafe { c_string(function()) })
    }
}

/// Copies a NUL-terminated string from the C API, if the pointer is not null.
///
/// # Safety
/// `pointer` must be null or point to a valid NUL-terminated string.
pub(crate) unsafe fn c_string(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}

/// Reads `count` floats from `pointer`, if not null.
///
/// # Safety
/// `pointer` must be null or point to at least `count` valid floats.
pub(crate) unsafe fn float_slice(pointer: *const c_float, count: c_int) -> Vec<f32> {
    if pointer.is_null() || count <= 0 {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(pointer, count as usize) }.to_vec()
}
