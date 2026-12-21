//! `SpeechEngine` implementation over the sherpa-onnx offline recognizers.
//!
//! Supported families: Parakeet TDT (NeMo transducer), SenseVoice, Moonshine
//! and Qwen3-ASR. The model is loaded once and reused; transcription runs on a
//! helper thread so cancellation can return within ~20 ms even when the native
//! decoder is still finishing (the engine waits for it before reusing or
//! destroying the recognizer).

use super::{
    ffi::{self, SherpaApi, c_string, float_slice, zeroed},
    models::{self, SherpaFamily},
};
use crate::{
    models::voice_modes::{self, VoiceModel},
    speech::{LanguageCode, SpeechEngine, SpeechOptions, SpeechSegment, WordTiming},
    vad::{EnergyVadParams, detect_speech},
    whisper::SAMPLE_RATE,
};
use snapcue_contracts::{t, tf, Cancellation, Error, Result, Time, error};
use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Execution provider for ONNX Runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Provider {
    /// CUDA if its provider DLLs are present, otherwise CPU.
    #[default]
    Auto,
    Cpu,
    Cuda,
    /// Reserved for a DirectML build; unavailable in the official v2.0.0
    /// Windows package.
    DirectMl,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Auto => "auto",
            Provider::Cpu => "cpu",
            Provider::Cuda => "cuda",
            Provider::DirectMl => "directml",
        }
    }

    /// Resolves `Auto` from the files present next to the DLLs.
    fn resolve(self, dll_dir: &Path) -> Provider {
        match self {
            Provider::Auto => {
                if dll_dir.join("onnxruntime_providers_cuda.dll").is_file() {
                    Provider::Cuda
                } else if dll_dir.join("onnxruntime_providers_dml.dll").is_file() {
                    Provider::DirectMl
                } else {
                    Provider::Cpu
                }
            }
            other => other,
        }
    }
}

/// Runtime information reported by a loaded engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub model_id: String,
    pub family: String,
    pub provider: String,
    pub threads: usize,
    pub dll_dir: PathBuf,
    pub model_dir: PathBuf,
    pub library_version: Option<String>,
    pub onnxruntime_version: Option<String>,
}

impl EngineInfo {
    /// Short sentence for logs and status bars.
    pub fn summary(&self) -> String {
        tf!(
            "{family} · {provider} · {threads} hilos · {model}",
            family = self.family,
            provider = self.provider,
            threads = self.threads,
            model = self.model_id
        )
    }
}

/// Errors of the sherpa-onnx module.
#[derive(Debug)]
pub enum SherpaError {
    DllMissing,
    Dll(String),
    UnknownModel { id: String },
    NotSherpa { id: String },
    ModelMissing { dir: PathBuf, missing: String },
    Recognizer,
    EmptyResult,
    Audio(String),
    Cancelled,
    Message(String),
}

impl std::fmt::Display for SherpaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SherpaError::DllMissing => f.write_str(&t!(
                "no se encontraron las DLL de sherpa-onnx: ejecute scripts/fetch-sherpa.ps1 o defina SNAPCUE_SHERPA_DIR"
            )),
            SherpaError::Dll(message) | SherpaError::Message(message) => f.write_str(message),
            SherpaError::UnknownModel { id } => {
                write!(f, "{}", tf!("el modelo «{id}» no está en el catálogo", id = id))
            }
            SherpaError::NotSherpa { id } => {
                write!(f, "{}", tf!("el modelo «{id}» no usa sherpa-onnx", id = id))
            }
            SherpaError::ModelMissing { dir, missing } => write!(
                f,
                "{}",
                tf!("faltan archivos del modelo en {dir}: {missing}", dir = dir.display(), missing = missing)
            ),
            SherpaError::Recognizer => f.write_str(&t!(
                "no se pudo crear el reconocedor de sherpa-onnx (modelo o DLL incompatible)"
            )),
            SherpaError::EmptyResult => {
                f.write_str(&t!("la inferencia de sherpa-onnx no devolvió resultado"))
            }
            SherpaError::Audio(detail) => write!(f, "{}: {detail}", t!("audio inválido")),
            SherpaError::Cancelled => f.write_str(&t!("operación cancelada")),
        }
    }
}

impl std::error::Error for SherpaError {}

pub type SherpaResult<T> = std::result::Result<T, SherpaError>;

/// Loaded once so the application can decide when `onnxruntime.dll` is
/// resolved (the `ort` crate used by OCR loads a DLL with the same base name).
static PRELOADED: OnceLock<std::result::Result<Arc<SherpaApi>, String>> = OnceLock::new();

/// Loads and caches the sherpa-onnx DLLs from the discovered directory.
///
/// Call this once at startup, before the OCR `ort` runtime, so sherpa-onnx gets
/// its own ONNX Runtime version. It returns the DLL directory.
pub fn preload() -> std::result::Result<PathBuf, String> {
    let dir = models::dll_dir().ok_or_else(|| {
        t!("no se encontraron las DLL de sherpa-onnx: ejecute scripts/fetch-sherpa.ps1 o defina SNAPCUE_SHERPA_DIR")
    })?;
    match PRELOADED.get_or_init(|| SherpaApi::load(&dir).map(Arc::new)) {
        Ok(_) => Ok(dir),
        Err(message) => Err(message.clone()),
    }
}

/// Result copied out of the C result object before it is destroyed.
struct ResultData {
    text: String,
    tokens: Vec<String>,
    timestamps: Vec<f32>,
    durations: Vec<f32>,
    log_probs: Vec<f32>,
    lang: Option<String>,
    segments: Vec<(f32, f32, String)>,
}

struct Pending {
    handle: JoinHandle<()>,
    _rx: Receiver<SherpaResult<ResultData>>,
}

/// sherpa-onnx speech engine.
pub struct SherpaEngine {
    api: Arc<SherpaApi>,
    recognizer: *const ffi::OfflineRecognizer,
    model_id: String,
    family: SherpaFamily,
    model_dir: PathBuf,
    dll_dir: PathBuf,
    languages: Vec<LanguageCode>,
    provider: Provider,
    threads: usize,
    info: EngineInfo,
    pending: Option<Pending>,
    loaded: bool,
}

// The recognizer is created and destroyed by this object and used by one
// helper thread at a time (`decode_cancellable` waits for it).
unsafe impl Send for SherpaEngine {}

impl Drop for SherpaEngine {
    fn drop(&mut self) {
        self.wait_pending();
        self.destroy_recognizer();
    }
}

impl SherpaEngine {
    /// Builds an engine for a catalog identifier, finding the model under the
    /// standard model folders.
    pub fn for_model(id: &str) -> SherpaResult<Self> {
        let dir = models::model_dir_for(id).ok_or_else(|| SherpaError::ModelMissing {
            dir: voice_modes::models_root()
                .unwrap_or_else(|| PathBuf::from("%LOCALAPPDATA%\\SnapCue\\models"))
                .join(
                    voice_modes::by_id(id)
                        .map(|model| model.folder)
                        .unwrap_or(""),
                ),
            missing: t!("modelo no instalado"),
        })?;
        Self::from_dir(id, &dir)
    }

    /// Builds an engine with an explicit model directory (development/test).
    pub fn from_dir(id: &str, model_dir: &Path) -> SherpaResult<Self> {
        let model = voice_modes::by_id(id)
            .ok_or_else(|| SherpaError::UnknownModel { id: id.to_owned() })?;
        let family = models::family_for_id(id)
            .ok_or_else(|| SherpaError::NotSherpa { id: id.to_owned() })?;
        let missing = missing_files(model, model_dir);
        if !missing.is_empty() {
            return Err(SherpaError::ModelMissing {
                dir: model_dir.to_path_buf(),
                missing: missing.join(", "),
            });
        }
        let dll_dir = models::dll_dir().ok_or(SherpaError::DllMissing)?;
        let api = match PRELOADED.get() {
            Some(Ok(api)) => api.clone(),
            Some(Err(message)) => return Err(SherpaError::Dll(message.clone())),
            None => Arc::new(SherpaApi::load(&dll_dir).map_err(SherpaError::Dll)?),
        };
        let languages = model
            .languages
            .iter()
            .map(|code| LanguageCode::new(code))
            .collect();
        let threads = family.default_threads();
        let info = EngineInfo {
            model_id: id.to_owned(),
            family: family.name().to_owned(),
            provider: Provider::default().as_str().to_owned(),
            threads,
            dll_dir: dll_dir.clone(),
            model_dir: model_dir.to_path_buf(),
            library_version: api.version(),
            onnxruntime_version: api.onnxruntime_version(),
        };
        Ok(Self {
            api,
            recognizer: std::ptr::null(),
            model_id: id.to_owned(),
            family,
            model_dir: model_dir.to_path_buf(),
            dll_dir,
            languages,
            provider: Provider::default(),
            threads,
            info,
            pending: None,
            loaded: false,
        })
    }

    /// Selects the execution provider (`Auto` by default).
    pub fn with_provider(mut self, provider: Provider) -> Self {
        self.provider = provider;
        self
    }

    /// Overrides the number of ONNX Runtime threads.
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads.clamp(1, 64);
        self.info.threads = self.threads;
        self
    }

    /// Runtime information of the last load (provider actually used included).
    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    pub fn family(&self) -> SherpaFamily {
        self.family
    }

    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }

    pub fn dll_dir(&self) -> &Path {
        &self.dll_dir
    }

    fn wait_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            let _ = pending.handle.join();
        }
    }

    fn destroy_recognizer(&mut self) {
        if !self.recognizer.is_null() {
            unsafe { (self.api.destroy_recognizer)(self.recognizer) };
            self.recognizer = std::ptr::null();
        }
        self.loaded = false;
    }

    fn build_paths(&self) -> SherpaResult<ModelPaths> {
        let dir = &self.model_dir;
        let mut paths = ModelPaths {
            tokens: file_if_exists(&dir.join("tokens.txt")),
            ..ModelPaths::default()
        };
        match self.family {
            SherpaFamily::ParakeetTdt => {
                paths.encoder = Some(dir.join("encoder.int8.onnx"));
                paths.decoder = Some(dir.join("decoder.int8.onnx"));
                paths.joiner = Some(dir.join("joiner.int8.onnx"));
            }
            SherpaFamily::SenseVoice => {
                paths.model = Some(if dir.join("model.int8.onnx").is_file() {
                    dir.join("model.int8.onnx")
                } else {
                    dir.join("model.onnx")
                });
            }
            SherpaFamily::Moonshine => {
                paths.encoder = first_existing(
                    dir,
                    &[
                        "encoder_model.ort",
                        "encoder_model.onnx",
                        "encode.int8.onnx",
                    ],
                );
                paths.merged_decoder = first_existing(
                    dir,
                    &[
                        "decoder_model_merged.ort",
                        "decoder_model_merged.onnx",
                        "decoder_model_merged.int8.onnx",
                    ],
                );
                if paths.merged_decoder.is_none() {
                    paths.preprocessor =
                        first_existing(dir, &["preprocessor.onnx", "preprocess.onnx"]);
                    paths.uncached_decoder =
                        first_existing(dir, &["uncached_decoder.onnx", "uncached_decode.onnx"]);
                    paths.cached_decoder =
                        first_existing(dir, &["cached_decoder.onnx", "cached_decode.onnx"]);
                }
            }
            SherpaFamily::Qwen3Asr => {
                paths.conv_frontend = Some(dir.join("conv_frontend.onnx"));
                paths.encoder = Some(dir.join("encoder.int8.onnx"));
                paths.decoder = Some(dir.join("decoder.int8.onnx"));
                paths.tokenizer = Some(dir.join("tokenizer"));
            }
        }
        Ok(paths)
    }

    fn create_recognizer(&mut self, provider: Provider) -> SherpaResult<()> {
        let paths = self.build_paths()?;
        let provider = provider.resolve(&self.dll_dir);
        let provider_c = CString::new(provider.as_str()).unwrap_or_default();
        let model_type_c = if self.family == SherpaFamily::ParakeetTdt {
            Some(CString::new("nemo_transducer").unwrap())
        } else {
            None
        };
        let tokens_c = paths.tokens.as_ref().and_then(path_cstring);
        let encoder_c = paths.encoder.as_ref().and_then(path_cstring);
        let decoder_c = paths.decoder.as_ref().and_then(path_cstring);
        let joiner_c = paths.joiner.as_ref().and_then(path_cstring);
        let model_c = paths.model.as_ref().and_then(path_cstring);
        let preprocessor_c = paths.preprocessor.as_ref().and_then(path_cstring);
        let uncached_c = paths.uncached_decoder.as_ref().and_then(path_cstring);
        let cached_c = paths.cached_decoder.as_ref().and_then(path_cstring);
        let merged_c = paths.merged_decoder.as_ref().and_then(path_cstring);
        let conv_c = paths.conv_frontend.as_ref().and_then(path_cstring);
        let tokenizer_c = paths.tokenizer.as_ref().and_then(path_cstring);
        let language_c = CString::new("auto").unwrap();

        let mut config: ffi::OfflineRecognizerConfig = zeroed();
        config.feat_config.sample_rate = SAMPLE_RATE as i32;
        config.feat_config.feature_dim = 80;
        config.model_config.tokens = tokens_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        config.model_config.num_threads = self.threads as i32;
        config.model_config.provider = provider_c.as_ptr();
        config.model_config.model_type = model_type_c
            .as_ref()
            .map_or(std::ptr::null(), |c| c.as_ptr());
        match self.family {
            SherpaFamily::ParakeetTdt => {
                config.model_config.transducer.encoder =
                    encoder_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.transducer.decoder =
                    decoder_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.transducer.joiner =
                    joiner_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            }
            SherpaFamily::SenseVoice => {
                config.model_config.sense_voice.model =
                    model_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.sense_voice.language = language_c.as_ptr();
                config.model_config.sense_voice.use_itn = 1;
            }
            SherpaFamily::Moonshine => {
                config.model_config.moonshine.preprocessor = preprocessor_c
                    .as_ref()
                    .map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.moonshine.encoder =
                    encoder_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.moonshine.uncached_decoder =
                    uncached_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.moonshine.cached_decoder =
                    cached_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.moonshine.merged_decoder =
                    merged_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            }
            SherpaFamily::Qwen3Asr => {
                config.model_config.qwen3_asr.conv_frontend =
                    conv_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.qwen3_asr.encoder =
                    encoder_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.qwen3_asr.decoder =
                    decoder_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                config.model_config.qwen3_asr.tokenizer = tokenizer_c
                    .as_ref()
                    .map_or(std::ptr::null(), |c| c.as_ptr());
                // Chunks may be up to 35 s; leave room for ~10 tokens/s.
                config.model_config.qwen3_asr.max_total_len = 1024;
                config.model_config.qwen3_asr.max_new_tokens = 512;
                config.model_config.qwen3_asr.temperature = 1e-6;
                config.model_config.qwen3_asr.top_p = 0.8;
                config.model_config.qwen3_asr.seed = 42;
            }
        }
        let decoding = CString::new("greedy_search").unwrap();
        config.decoding_method = decoding.as_ptr();
        config.max_active_paths = 4;
        config.model_config.modeling_unit = std::ptr::null();

        let recognizer = unsafe { (self.api.create_recognizer)(&config) };
        if recognizer.is_null() {
            return Err(SherpaError::Recognizer);
        }
        self.recognizer = recognizer;
        self.loaded = true;
        self.info.provider = provider.as_str().to_owned();
        Ok(())
    }

    fn decode_cancellable(
        &mut self,
        audio: &[f32],
        language: Option<&str>,
        cancel: &Cancellation,
    ) -> SherpaResult<ResultData> {
        self.wait_pending();
        if self.recognizer.is_null() {
            return Err(SherpaError::Message(t!("el motor no está cargado")));
        }
        let (tx, rx) = mpsc::channel();
        let api = self.api.clone();
        // `usize` keeps the raw pointer Send without exposing it to the closure
        // as a field (Rust 2024 captures the field, not the wrapper).
        let recognizer = self.recognizer as usize;
        let samples = audio.to_vec();
        let language = language.map(str::to_owned);
        let handle = thread::Builder::new()
            .name("snapcue-sherpa".to_owned())
            .spawn(move || {
                let outcome = unsafe {
                    decode_once(
                        &api,
                        recognizer as *const ffi::OfflineRecognizer,
                        &samples,
                        language.as_deref(),
                    )
                };
                let _ = tx.send(outcome);
            })
            .map_err(|e| {
                SherpaError::Message(tf!("no se pudo crear el hilo de sherpa-onnx: {e}", e = e))
            })?;
        loop {
            if cancel.check().is_err() {
                self.pending = Some(Pending { handle, _rx: rx });
                return Err(SherpaError::Cancelled);
            }
            match rx.try_recv() {
                Ok(result) => {
                    let _ = handle.join();
                    return result;
                }
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
                Err(TryRecvError::Disconnected) => {
                    let _ = handle.join();
                    return Err(SherpaError::Message(
                        t!("el hilo de sherpa-onnx terminó sin resultado")
                    ));
                }
            }
        }
    }
}

impl SpeechEngine for SherpaEngine {
    fn id(&self) -> &str {
        &self.model_id
    }

    fn languages(&self) -> &[LanguageCode] {
        &self.languages
    }

    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        self.wait_pending();
        let configured = self.provider;
        match self.create_recognizer(configured) {
            Ok(()) => Ok(()),
            Err(SherpaError::Recognizer) if configured != Provider::Cpu => {
                // A GPU build without the right driver/DLLs: fall back to CPU.
                self.create_recognizer(Provider::Cpu)
                    .map_err(|e| error(tf!("{e} (también falló el respaldo CPU)", e = e)))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn transcribe(
        &mut self,
        audio: &[f32],
        options: &SpeechOptions,
        progress: &dyn Fn(f32),
        cancel: &Cancellation,
    ) -> Result<Vec<SpeechSegment>> {
        if !self.loaded {
            return Err(error(t!("el motor sherpa-onnx no está cargado")));
        }
        cancel.check()?;
        if audio.is_empty() {
            progress(1.0);
            return Ok(Vec::new());
        }
        if audio.len() > i32::MAX as usize {
            return Err(error(t!("demasiadas muestras para sherpa-onnx")));
        }
        let language = options
            .language
            .as_ref()
            .map(|code| code.as_str().to_owned())
            .filter(|code| !code.is_empty() && code != "auto");
        let hint = if self.family == SherpaFamily::SenseVoice {
            let code = language.as_deref().unwrap_or("auto");
            let primary = LanguageCode::new(code).primary().to_owned();
            if ["zh", "en", "ja", "ko", "yue"].contains(&primary.as_str()) {
                Some(primary)
            } else {
                Some("auto".to_owned())
            }
        } else {
            None
        };
        progress(0.02);
        let mut data = self
            .decode_cancellable(audio, hint.as_deref(), cancel)
            .map_err(contract_error)?;
        // SenseVoice reports a language label that is not reliable (it says
        // `<|yue|>` for English audio); only the requested hint is trusted.
        if self.family == SherpaFamily::SenseVoice {
            data.lang = None;
        }
        progress(0.98);
        let segments = build_segments(&data, audio, options.language.clone());
        progress(1.0);
        Ok(segments)
    }

    fn unload(&mut self) {
        self.wait_pending();
        self.destroy_recognizer();
    }
}

impl From<SherpaError> for Error {
    fn from(value: SherpaError) -> Self {
        match value {
            SherpaError::Cancelled => Error::Cancelled,
            other => Error::Message(other.to_string()),
        }
    }
}

fn contract_error(value: SherpaError) -> Error {
    value.into()
}

#[derive(Default)]
struct ModelPaths {
    tokens: Option<PathBuf>,
    encoder: Option<PathBuf>,
    decoder: Option<PathBuf>,
    joiner: Option<PathBuf>,
    model: Option<PathBuf>,
    preprocessor: Option<PathBuf>,
    uncached_decoder: Option<PathBuf>,
    cached_decoder: Option<PathBuf>,
    merged_decoder: Option<PathBuf>,
    conv_frontend: Option<PathBuf>,
    tokenizer: Option<PathBuf>,
}

fn file_if_exists(path: &Path) -> Option<PathBuf> {
    path.is_file().then(|| path.to_path_buf())
}

fn first_existing(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Path as a C string. The verbatim prefix of canonical paths is dropped: with it Windows stops treating `/` as a
/// separator and the library, which appends `/file` itself, cannot find the files of the model.
fn path_cstring(path: &PathBuf) -> Option<CString> {
    let text = path.to_string_lossy();
    let plain = text.strip_prefix(r"\\?\").filter(|rest| rest.as_bytes().get(1) == Some(&b':')).unwrap_or(&text);
    CString::new(plain.as_bytes()).ok()
}

fn missing_files(model: &VoiceModel, dir: &Path) -> Vec<String> {
    if model.files.is_empty() {
        return model
            .file_name
            .map(|name| dir.join(name))
            .filter(|path| !path.is_file())
            .map(|path| path.display().to_string())
            .into_iter()
            .collect();
    }
    model
        .files
        .iter()
        .map(|file| dir.join(file.name))
        .filter(|path| !path.is_file())
        .map(|path| path.display().to_string())
        .collect()
}

unsafe fn decode_once(
    api: &SherpaApi,
    recognizer: *const ffi::OfflineRecognizer,
    samples: &[f32],
    language: Option<&str>,
) -> SherpaResult<ResultData> {
    let stream = unsafe { (api.create_stream)(recognizer) };
    if stream.is_null() {
        return Err(SherpaError::Message(
            t!("no se pudo crear el flujo de audio")
        ));
    }
    let language_c = language.and_then(|code| CString::new(code).ok());
    if let (Some(set_option), Some(code)) = (api.stream_set_option, language_c.as_ref()) {
        unsafe { set_option(stream, b"language\0".as_ptr().cast(), code.as_ptr()) };
    }
    unsafe {
        (api.accept_waveform)(
            stream,
            SAMPLE_RATE as i32,
            samples.as_ptr(),
            samples.len() as i32,
        )
    };
    unsafe { (api.decode_stream)(recognizer, stream) };
    let result = unsafe { (api.get_result)(stream) };
    if result.is_null() {
        unsafe { (api.destroy_stream)(stream) };
        return Err(SherpaError::EmptyResult);
    }
    let data = read_result(result);
    unsafe {
        (api.destroy_result)(result);
        (api.destroy_stream)(stream);
    }
    Ok(data)
}

fn read_result(result: *const ffi::OfflineRecognizerResult) -> ResultData {
    unsafe {
        let text = c_string((*result).text).trim().to_owned();
        let count = (*result).count.max(0) as usize;
        let timestamps = float_slice((*result).timestamps, count as i32);
        let durations = float_slice((*result).durations, count as i32);
        let log_probs = float_slice((*result).ys_log_probs, count as i32);
        let mut tokens = Vec::with_capacity(count);
        if !(*result).tokens_arr.is_null() {
            for index in 0..count {
                tokens.push(c_string(*(*result).tokens_arr.add(index)));
            }
        } else if !(*result).tokens.is_null() && count > 0 {
            tokens = c_string((*result).tokens)
                .split('\0')
                .map(str::to_owned)
                .collect();
        }
        let segment_count = (*result).segment_count.max(0) as usize;
        let mut segments = Vec::new();
        if segment_count > 0 && !(*result).segment_texts_arr.is_null() {
            let starts = float_slice((*result).segment_timestamps, segment_count as i32);
            let lasts = float_slice((*result).segment_durations, segment_count as i32);
            for index in 0..segment_count {
                let start = starts.get(index).copied().unwrap_or(0.0);
                let duration = lasts.get(index).copied().unwrap_or(0.0);
                segments.push((
                    start,
                    start + duration,
                    c_string(*(*result).segment_texts_arr.add(index)),
                ));
            }
        }
        let lang = {
            let raw = c_string((*result).lang);
            let cleaned = raw
                .trim()
                .trim_matches('<')
                .trim_matches('>')
                .trim_matches('|');
            (!cleaned.is_empty() && cleaned.len() <= 8).then(|| cleaned.to_owned())
        };
        ResultData {
            text,
            tokens,
            timestamps,
            durations,
            log_probs,
            lang,
            segments,
        }
    }
}

fn build_segments(
    data: &ResultData,
    audio: &[f32],
    language: Option<LanguageCode>,
) -> Vec<SpeechSegment> {
    let audio_end = Time((audio.len() as i128 * 1_000_000 / SAMPLE_RATE as i128) as i64);
    let confidence = confidence(&data.log_probs);
    if !data.segments.is_empty() {
        return data
            .segments
            .iter()
            .filter(|(_, _, text)| !text.trim().is_empty())
            .map(|(start, end, text)| SpeechSegment {
                start: seconds_to_time(*start),
                end: seconds_to_time(*end).min(audio_end),
                text: text.trim().to_owned(),
                words: Vec::new(),
                confidence,
                language: language
                    .clone()
                    .or_else(|| data.lang.as_deref().and_then(parse_language)),
            })
            .collect();
    }
    if !data.tokens.is_empty() && !data.timestamps.is_empty() {
        let words = words_from_tokens(&data.tokens, &data.timestamps, &data.durations, audio_end);
        let grouped = group_words(words);
        if !grouped.is_empty() {
            return grouped
                .into_iter()
                .map(|words| {
                    let start = words.first().map(|word| word.start).unwrap_or_default();
                    let end = words
                        .last()
                        .map(|word| word.end)
                        .unwrap_or(start)
                        .max(start);
                    SpeechSegment {
                        start,
                        end,
                        text: words
                            .iter()
                            .map(|word| word.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                        words,
                        confidence,
                        language: language
                            .clone()
                            .or_else(|| data.lang.as_deref().and_then(parse_language)),
                    }
                })
                .collect();
        }
    }
    fallback_segments(data, audio, audio_end, language, confidence)
}

fn confidence(log_probs: &[f32]) -> Option<f32> {
    if log_probs.is_empty() {
        return None;
    }
    let mean = log_probs.iter().map(|value| value.exp()).sum::<f32>() / log_probs.len() as f32;
    Some(mean.clamp(0.0, 1.0))
}

fn words_from_tokens(
    tokens: &[String],
    timestamps: &[f32],
    durations: &[f32],
    audio_end: Time,
) -> Vec<WordTiming> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut start = 0.0f32;
    let mut end = 0.0f32;
    for (index, token) in tokens.iter().enumerate() {
        let piece = token.trim();
        if piece.is_empty() {
            continue;
        }
        let time = timestamps.get(index).copied().unwrap_or(end);
        let duration = durations.get(index).copied().unwrap_or_else(|| {
            timestamps
                .get(index + 1)
                .copied()
                .unwrap_or(audio_end.seconds() as f32)
                - time
        });
        if !current.is_empty() && token.starts_with(' ') {
            words.push(WordTiming {
                start: seconds_to_time(start),
                end: seconds_to_time(end).min(audio_end),
                text: std::mem::take(&mut current),
            });
        }
        if current.is_empty() {
            start = time;
        }
        current.push_str(piece);
        end = (time + duration.max(0.0)).max(time);
    }
    if !current.is_empty() {
        words.push(WordTiming {
            start: seconds_to_time(start),
            end: seconds_to_time(end).min(audio_end),
            text: current,
        });
    }
    words
}

fn group_words(words: Vec<WordTiming>) -> Vec<Vec<WordTiming>> {
    let mut groups: Vec<Vec<WordTiming>> = Vec::new();
    for word in words {
        let split = groups.last().is_none_or(|group| {
            let Some(previous) = group.last() else {
                return true;
            };
            let gap = word.start.0.saturating_sub(previous.end.0);
            let punctuation = previous.text.ends_with(['.', '?', '!', ';', ':']);
            let comma = previous.text.ends_with(',');
            let too_long = word.end.0.saturating_sub(group[0].start.0) > 12_000_000;
            let too_many = group.iter().map(|w| w.text.chars().count()).sum::<usize>() > 90;
            punctuation || (comma && gap > 250_000) || gap > 600_000 || too_long || too_many
        });
        if split {
            groups.push(vec![word]);
        } else {
            groups.last_mut().expect("grupo recién creado").push(word);
        }
    }
    groups
}

/// Segments for engines that return only text (Qwen3-ASR…): the sentences are placed over the speech found by the
/// energy detector, in proportion to their length, so the cuts fall inside speech and silences are skipped.
fn fallback_segments(
    data: &ResultData,
    audio: &[f32],
    audio_end: Time,
    language: Option<LanguageCode>,
    confidence: Option<f32>,
) -> Vec<SpeechSegment> {
    let sentences = split_sentences(&data.text);
    if sentences.is_empty() {
        return Vec::new();
    }
    let regions = detect_speech(audio, &EnergyVadParams::default());
    let spans = place_on_speech(&sentences, &regions, audio_end);
    sentences
        .into_iter()
        .zip(spans)
        .map(|(text, (start, end))| SpeechSegment {
            start,
            end,
            text,
            words: Vec::new(),
            confidence,
            language: language.clone(),
        })
        .collect()
}

/// `(start, end)` of every sentence. The speech regions are laid end to end, each sentence takes a share of that
/// speech proportional to its number of characters, and the share is mapped back to real time. Without regions the
/// whole audio is the speech. Spans never overlap and stay inside `0..audio_end`.
fn place_on_speech(sentences: &[String], regions: &[crate::vad::SpeechRegion], audio_end: Time) -> Vec<(Time, Time)> {
    let mut speech: Vec<(i64, i64)> = regions
        .iter()
        .map(|region| (region.start.0.clamp(0, audio_end.0), region.end.0.clamp(0, audio_end.0)))
        .filter(|(start, end)| end > start)
        .collect();
    if speech.is_empty() {
        speech.push((0, audio_end.0.max(0)));
    }
    let total: i64 = speech.iter().map(|(start, end)| end - start).sum();
    let weights: Vec<f64> = sentences
        .iter()
        .map(|sentence| sentence.chars().filter(|c| !c.is_whitespace()).count().max(1) as f64)
        .collect();
    let weight_total: f64 = weights.iter().sum::<f64>().max(1.0);
    // Position inside the concatenated speech -> real time. A start on a region boundary goes to the next region's
    // start, an end on a boundary stays at the end of the region it closes.
    let map = |offset: i64, as_end: bool| -> i64 {
        let mut before = 0i64;
        for (start, end) in &speech {
            let length = end - start;
            let inside = if as_end { offset <= before + length } else { offset < before + length };
            if inside {
                return start + (offset - before).clamp(0, length);
            }
            before += length;
        }
        speech.last().map(|(_, end)| *end).unwrap_or(0)
    };
    let mut cumulative = 0.0f64;
    weights
        .iter()
        .map(|weight| {
            let from = (total as f64 * cumulative / weight_total) as i64;
            cumulative += weight;
            let to = (total as f64 * cumulative / weight_total) as i64;
            let start = map(from, false);
            let end = map(to, true).max(start);
            (Time(start), Time(end))
        })
        .collect()
}

/// Longest sentence kept whole, in characters; longer ones are cut at commas (a subtitle of a hundred characters
/// is not readable).
const MAX_SENTENCE_CHARS: usize = 42;

/// Splits a transcription into sentences. The full-width marks of Chinese and Japanese (`。！？；`) end a sentence
/// even without a space after them (those scripts have none); the ASCII ones need a space or the end of the text,
/// so `3.5` or `a.m.` stay whole. Very long sentences are cut at commas.
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (index, character) in text.char_indices() {
        let end = index + character.len_utf8();
        let ends = match character {
            '。' | '！' | '？' | '；' | '…' => true,
            '.' | '?' | '!' | ';' | ':' => {
                let rest = &text[end..];
                rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
            }
            _ => false,
        };
        if ends {
            // Closing quotes and brackets stay with the sentence they close.
            let mut end = end;
            while let Some(next) = text[end..].chars().next().filter(|c| matches!(c, '」' | '』' | '”' | '’' | '）' | ')' | '"')) {
                end += next.len_utf8();
            }
            let sentence = text[start..end].trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            start = end;
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out.into_iter().flat_map(|sentence| cut_long_sentence(&sentence)).collect()
}

/// Cuts a sentence longer than [`MAX_SENTENCE_CHARS`] after its commas, keeping the pieces near the limit.
fn cut_long_sentence(sentence: &str) -> Vec<String> {
    if sentence.chars().filter(|c| !c.is_whitespace()).count() <= MAX_SENTENCE_CHARS {
        return vec![sentence.to_owned()];
    }
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    for character in sentence.chars() {
        current.push(character);
        let long_enough = current.chars().filter(|c| !c.is_whitespace()).count() >= MAX_SENTENCE_CHARS / 2;
        if matches!(character, '，' | '、' | ',') && long_enough {
            pieces.push(std::mem::take(&mut current).trim().to_owned());
        }
    }
    let tail = current.trim();
    if !tail.is_empty() {
        // A short tail joins the previous piece instead of becoming a fragment.
        match pieces.last_mut() {
            Some(last) if tail.chars().count() < MAX_SENTENCE_CHARS / 4 => {
                last.push_str(tail);
            }
            _ => pieces.push(tail.to_owned()),
        }
    }
    pieces.retain(|piece| !piece.is_empty());
    if pieces.is_empty() { vec![sentence.to_owned()] } else { pieces }
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    use crate::vad::SpeechRegion;

    fn region(start_ms: i64, end_ms: i64) -> SpeechRegion {
        SpeechRegion { start: Time::from_ms(start_ms), end: Time::from_ms(end_ms) }
    }

    #[test]
    fn chinese_text_without_spaces_is_split_at_the_full_width_marks() {
        let text = "当城市被笼罩在一片灰色，只有血液昭示生命还烘热。如肉长城都遵循这个规则：看谁比谁有资格。让宝宝被最后的视线定格。我用火焰。";
        let sentences = split_sentences(text);
        assert_eq!(sentences.len(), 4, "{sentences:?}");
        assert!(sentences[0].ends_with("还烘热。") && sentences[3] == "我用火焰。");
    }

    #[test]
    fn ascii_marks_need_a_space_and_quotes_stay_with_their_sentence() {
        assert_eq!(split_sentences("Mide 3.5 metros. ¿Qué dices? Nada"), vec!["Mide 3.5 metros.", "¿Qué dices?", "Nada"]);
        assert_eq!(split_sentences("他说：“走吧。”然后走了。"), vec!["他说：“走吧。”", "然后走了。"]);
        assert!(split_sentences("   ").is_empty());
    }

    #[test]
    fn a_very_long_sentence_is_cut_at_commas() {
        let long = "一二三四五六七八九十一二三四五六七八九十，一二三四五六七八九十一二三四五六七八九十，一二三四五六七八九十一二三四五六七八九十。";
        let pieces = split_sentences(long);
        assert!(pieces.len() >= 3, "{pieces:?}");
        assert_eq!(pieces.concat(), long, "nothing is lost");
        assert!(pieces.iter().all(|piece| piece.chars().count() <= 50), "{pieces:?}");
    }

    #[test]
    fn sentences_are_placed_over_the_speech_and_skip_the_silences() {
        // Speech from 1 s to 4 s and from 10 s to 13 s: six seconds of speech in a 15 s clip.
        let regions = [region(1_000, 4_000), region(10_000, 13_000)];
        let sentences: Vec<String> = ["aaaa", "bbbb"].iter().map(|s| s.to_string()).collect();
        let spans = place_on_speech(&sentences, &regions, Time::from_ms(15_000));
        assert_eq!(spans[0], (Time::from_ms(1_000), Time::from_ms(4_000)), "the first sentence is the first region");
        assert_eq!(spans[1], (Time::from_ms(10_000), Time::from_ms(13_000)), "the second one starts at the next speech");
    }

    #[test]
    fn a_sentence_can_straddle_two_regions_and_the_spans_never_overlap() {
        let regions = [region(0, 2_000), region(8_000, 10_000)];
        let sentences: Vec<String> = ["aa", "bbbb", "cc"].iter().map(|s| s.to_string()).collect();
        let spans = place_on_speech(&sentences, &regions, Time::from_ms(12_000));
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].0, Time::from_ms(0));
        assert_eq!(spans[2].1, Time::from_ms(10_000), "the last one ends with the speech");
        for pair in spans.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "{pair:?}");
        }
        assert!(spans.iter().all(|(s, e)| s <= e && e.0 <= 12_000_000));
        // The middle sentence starts in the first region and ends in the second one.
        assert!(spans[1].0 < Time::from_ms(2_000) && spans[1].1 > Time::from_ms(8_000));
    }

    #[test]
    fn without_regions_the_whole_audio_is_the_speech() {
        let sentences: Vec<String> = ["aaaa", "aaaa"].iter().map(|s| s.to_string()).collect();
        let spans = place_on_speech(&sentences, &[], Time::from_ms(8_000));
        assert_eq!(spans, vec![(Time::from_ms(0), Time::from_ms(4_000)), (Time::from_ms(4_000), Time::from_ms(8_000))]);
    }
}

fn seconds_to_time(seconds: f32) -> Time {
    if !seconds.is_finite() {
        return Time::default();
    }
    Time((seconds.max(0.0) as f64 * 1_000_000.0) as i64)
}

fn parse_language(raw: &str) -> Option<LanguageCode> {
    let code = LanguageCode::new(raw);
    let primary = code.primary();
    ((primary.len() == 2 || primary.len() == 3) && primary.chars().all(|c| c.is_ascii_alphabetic()))
        .then_some(code)
}
