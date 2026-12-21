//! Speech recognition modes: model catalog per mode (Supreme,
//! Intermediate and Fast), Intermediate mode choice ("Automatic" or manual),
//! mode recommendation, tolerant persistence and on-disk install state.
//!
//! Data: only what the official sources cited in `source` confirm
//! (the sherpa-onnx models are documented in `docs/sherpa-models-report.md`).
//! Unconfirmed data stays as `None`, an empty list or [`Spanish::Desconocido`].
//! Speeds, RAM and quality are order-of-magnitude estimates,
//! not measurements; the spike will replace them with measured data.
//!
//! whisper.cpp and sherpa-onnx have a runtime (`available == true`). Qwen3-ASR
//! 1.7B and Moonshine (other variants) still have no engine.
//!
//! On-disk folders (under `%LOCALAPPDATA%\SnapCue\models`): Whisper models
//! live in `whisper\<file>` (the same convention as the `snapcue` downloader);
//! the rest live in `<model folder>\`. sherpa-onnx models are downloaded as a
//! `.tar.bz2` and extracted into that folder.

use crate::speech::LanguageCode;
use snapcue_contracts::{t, tf};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Stable catalog identifiers.
pub const ID_QWEN3_17B: &str = "qwen3-asr-1.7b";
pub const ID_QWEN3_06B: &str = "qwen3-asr-0.6b";
pub const ID_PARAKEET_V3: &str = "parakeet-tdt-0.6b-v3";
pub const ID_MOONSHINE_BASE: &str = "moonshine-base";
pub const ID_MOONSHINE_BASE_ES: &str = "moonshine-base-es";
pub const ID_MOONSHINE_TINY: &str = "moonshine-tiny";
pub const ID_MOONSHINE_OTRAS: &str = "moonshine-otras";
pub const ID_SENSEVOICE_SMALL: &str = "sensevoice-small";
pub const ID_WHISPER_BASE: &str = "whisper-base";

/// Fast model used by default when no better one is installed.
pub const RAPIDO_POR_OMISION: &str = ID_WHISPER_BASE;

/// Languages covered by Parakeet TDT 0.6B v3 (source: NVIDIA's official card on Hugging Face).
const IDIOMAS_PARAKEET_V3: &[&str] = &[
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt", "pl", "pt", "ro",
    "sk", "sl", "es", "sv", "ru", "uk",
];

/// Languages covered by Qwen3-ASR 0.6B and 1.7B (source: Qwen's official cards on Hugging Face; 30 listed).
const IDIOMAS_QWEN3: &[&str] = &[
    "zh", "en", "yue", "ar", "de", "fr", "es", "pt", "id", "it", "ko", "ru", "th", "vi", "ja", "tr", "hi", "ms", "nl",
    "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "hu", "mk", "ro",
];

/// Languages listed by the SenseVoice Small card (the card also claims "more than 50", without listing them).
const IDIOMAS_SENSEVOICE: &[&str] = &["zh", "en", "yue", "ja", "ko"];

const IDIOMAS_INGLES: &[&str] = &["en"];

/// Duration from which Automatic mode may use Qwen (10 minutes).
pub const DURACION_LARGA_S: f64 = 600.0;
/// Minimum RAM (MB) for Automatic to use Qwen with long audio.
pub const RAM_MINIMA_QWEN_MB: u64 = 8 * 1024;
/// Below this RAM (MB) the recommendation is Fast.
const RAM_BAJA_MB: u64 = 4 * 1024;
/// From this RAM (MB) the recommendation is Supreme.
const RAM_ALTA_MB: u64 = 16 * 1024;

/// Recognition mode chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    Supremo,
    Intermedio,
    Rapido,
}

impl VoiceMode {
    pub const TODOS: [VoiceMode; 3] = [VoiceMode::Supremo, VoiceMode::Intermedio, VoiceMode::Rapido];

    /// Visible name.
    pub fn nombre(self) -> String {
        match self {
            VoiceMode::Supremo => t!("Supremo"),
            VoiceMode::Intermedio => t!("Intermedio"),
            VoiceMode::Rapido => t!("Rápido"),
        }
    }

    /// Persistence identifier.
    pub fn id(self) -> &'static str {
        match self {
            VoiceMode::Supremo => "supremo",
            VoiceMode::Intermedio => "intermedio",
            VoiceMode::Rapido => "rapido",
        }
    }

    fn desde_id(text: &str) -> Option<VoiceMode> {
        VoiceMode::TODOS.into_iter().find(|mode| mode.id() == text)
    }
}

/// Whether the model recognizes Spanish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spanish {
    Si,
    No,
    /// Not confirmed by the sources.
    Desconocido,
}

/// Model inference runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    /// whisper.cpp, already integrated in the application.
    Whisper,
    /// sherpa-onnx (DLL loaded at runtime), already integrated.
    Sherpa(&'static str),
    /// Planned runtime, not integrated yet (descriptive text).
    Planned(&'static str),
}

impl Runtime {
    /// `true` for runtimes that are actually integrated.
    pub fn is_native(self) -> bool {
        matches!(self, Runtime::Whisper | Runtime::Sherpa(_))
    }
}

/// File that must exist for a folder model to be considered installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

/// Catalog model entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceModel {
    /// Stable identifier (does not change between versions).
    pub id: &'static str,
    /// Name the user sees.
    pub name: &'static str,
    pub mode: VoiceMode,
    pub family: &'static str,
    /// Confirmed language codes; empty = unconfirmed or not listed.
    pub languages: &'static [&'static str],
    /// `true` if it is a multilingual model (the list may be partial).
    pub multilingual: bool,
    pub spanish: Spanish,
    /// Approximate size of the main file in bytes; `None` = unconfirmed.
    pub size_bytes: Option<u64>,
    /// Estimate (not measured) of working RAM in MB.
    pub ram_mb: Option<u64>,
    /// Estimate (not measured) of speed: times real time on a desktop CPU.
    pub speed_x_realtime: Option<f32>,
    /// Relative quality from 1 (low) to 5 (high). Order estimate, not measured.
    pub quality: u8,
    pub runtime: Runtime,
    /// `true` if the model can run today (it has an integrated runtime).
    pub available: bool,
    pub license: &'static str,
    /// Official model page, when confirmed.
    pub source: Option<&'static str>,
    /// SHA-256 of the downloaded file (Whisper GGML or sherpa-onnx `.tar.bz2`).
    pub sha256: Option<&'static str>,
    /// Main file inside `folder` (Whisper models).
    pub file_name: Option<&'static str>,
    /// Folder under the models folder (`whisper` for Whisper models).
    pub folder: &'static str,
    /// URL of the sherpa-onnx `.tar.bz2` package, if downloaded from the app.
    pub download_url: Option<&'static str>,
    /// Files that must exist inside `folder` (empty for Whisper and for
    /// models not integrated yet).
    pub files: &'static [ModelFile],
}

impl VoiceModel {
    /// Model name translated into the current interface language.
    pub fn localized_name(&self) -> String {
        snapcue_contracts::i18n::tr(self.name)
    }
}

const PARAKEET_FILES: &[ModelFile] = &[
    ModelFile {
        name: "encoder.int8.onnx",
        size_bytes: 652_184_281,
        sha256: "acfc2b4456377e15d04f0243af540b7fe7c992f8d898d751cf134c3a55fd2247",
    },
    ModelFile {
        name: "decoder.int8.onnx",
        size_bytes: 11_845_275,
        sha256: "179e50c43d1a9de79c8a24149a2f9bac6eb5981823f2a2ed88d655b24248db4e",
    },
    ModelFile {
        name: "joiner.int8.onnx",
        size_bytes: 6_355_277,
        sha256: "3164c13fc2821009440d20fcb5fdc78bff28b4db2f8d0f0b329101719c0948b3",
    },
    ModelFile {
        name: "tokens.txt",
        size_bytes: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    },
];

const SENSEVOICE_FILES: &[ModelFile] = &[
    ModelFile {
        name: "model.int8.onnx",
        size_bytes: 237_115_547,
        sha256: "12ca1a2ae7ecf3e0019ef2822307ee0b5cadc9196569e379b4c4026f8205276d",
    },
    ModelFile {
        name: "tokens.txt",
        size_bytes: 315_894,
        sha256: "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
    },
];

const MOONSHINE_BASE_EN_FILES: &[ModelFile] = &[
    ModelFile {
        name: "encoder_model.ort",
        size_bytes: 31_326_816,
        sha256: "7c66495948d0d08ec1af454cd4b5514862ae6511e94712a60e6d83eaec8dc8cf",
    },
    ModelFile {
        name: "decoder_model_merged.ort",
        size_bytes: 109_424_400,
        sha256: "d9d7b333af34bc552580576ddcf248a1c6c839e0d3b43b09afb9376ed009899d",
    },
    ModelFile {
        name: "tokens.txt",
        size_bytes: 549_350,
        sha256: "2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049",
    },
];

const MOONSHINE_TINY_EN_FILES: &[ModelFile] = &[
    ModelFile {
        name: "encoder_model.ort",
        size_bytes: 13_281_600,
        sha256: "94e90a4654fc45cdfedb77c4c08e1739f48862998e58fada384b25118134f221",
    },
    ModelFile {
        name: "decoder_model_merged.ort",
        size_bytes: 30_412_256,
        sha256: "cf524c4862d36e9e5ab032eddc73637efd822d70e868ac575cf1a46e1e4708a0",
    },
    ModelFile {
        name: "tokens.txt",
        size_bytes: 549_350,
        sha256: "2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049",
    },
];

const MOONSHINE_BASE_ES_FILES: &[ModelFile] = &[
    ModelFile {
        name: "encoder_model.ort",
        size_bytes: 20_964_320,
        sha256: "331aafa2fc7f7e55ba28376eef08eaf919ae105bb719cd64ba6875505dca72b3",
    },
    ModelFile {
        name: "decoder_model_merged.ort",
        size_bytes: 43_612_200,
        sha256: "8e6513ad66a3a71ca86824746a09051eeb60468940eaf8201ce758e8919e2b5d",
    },
    ModelFile {
        name: "tokens.txt",
        size_bytes: 532_090,
        sha256: "c6e35883ba038f70ceea8b4a21cf79742adbda7e6730cbff27460857e0667a02",
    },
];

const QWEN3_06B_FILES: &[ModelFile] = &[
    ModelFile {
        name: "conv_frontend.onnx",
        size_bytes: 44_148_281,
        sha256: "d22dc4423e0940e49884e903d2ea2f7e5567c14fc1aed97e4e26d6b8f208ef9e",
    },
    ModelFile {
        name: "encoder.int8.onnx",
        size_bytes: 182_491_662,
        sha256: "60748d3e6744a57c9c91e1b17424a6c2990567e8adceb0783940c03ed98fa9d9",
    },
    ModelFile {
        name: "decoder.int8.onnx",
        size_bytes: 755_914_231,
        sha256: "4f6885be5959ae26af3089d38ee7972c5fafbeeb1cf8d5e76eab6d8b61ca5771",
    },
    ModelFile {
        name: "tokenizer/vocab.json",
        size_bytes: 2_776_833,
        sha256: "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910",
    },
    ModelFile {
        name: "tokenizer/merges.txt",
        size_bytes: 1_671_853,
        sha256: "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5",
    },
    ModelFile {
        name: "tokenizer/tokenizer_config.json",
        size_bytes: 12_487,
        sha256: "4942d005604266809309cabc9f4e9cb89ce855d59b14681fdc0e1cc62ea26c4c",
    },
];

static CATALOG: &[VoiceModel] = &[
    VoiceModel {
        id: ID_QWEN3_17B,
        name: "Qwen3-ASR 1.7B",
        mode: VoiceMode::Supremo,
        family: "Qwen3-ASR",
        languages: IDIOMAS_QWEN3,
        multilingual: true,
        spanish: Spanish::Si,
        // Approximate: the BF16 GGUF of the third-party conversion weighs 4.08 GB; the official safetensors size has not been measured.
        size_bytes: Some(4_080_000_000),
        ram_mb: Some(6 * 1024),
        speed_x_realtime: Some(2.0),
        quality: 5,
        runtime: Runtime::Planned("transcribe.cpp with GGUF (to be confirmed)"),
        available: false,
        license: "Apache-2.0",
        source: Some("https://huggingface.co/Qwen/Qwen3-ASR-1.7B"),
        sha256: None,
        file_name: None,
        folder: "qwen3-asr-1.7b",
        download_url: None,
        files: &[],
    },
    VoiceModel {
        id: ID_QWEN3_06B,
        name: "Qwen3-ASR 0.6B",
        mode: VoiceMode::Intermedio,
        family: "Qwen3-ASR",
        languages: IDIOMAS_QWEN3,
        multilingual: true,
        spanish: Spanish::Si,
        // Size of the sherpa-onnx int8 package (includes the three ONNX files and the tokenizer).
        size_bytes: Some(878_702_423),
        ram_mb: Some(2 * 1024 + 512),
        // Measured with this engine (CPU, 4 threads): 5.15 s of audio in 1.1–1.7 s.
        speed_x_realtime: Some(3.5),
        quality: 4,
        runtime: Runtime::Sherpa("sherpa-onnx · Qwen3-ASR"),
        available: true,
        license: "Apache-2.0 (base model; ONNX conversion to be confirmed)",
        source: Some("https://huggingface.co/Qwen/Qwen3-ASR-0.6B"),
        sha256: Some("393f8a14e2f5fb96746aaab342997a40641001fbd5bf9592a080a8329178ee96"),
        file_name: None,
        folder: "qwen3-asr-0.6b",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25.tar.bz2"),
        files: QWEN3_06B_FILES,
    },
    VoiceModel {
        id: ID_PARAKEET_V3,
        name: "Parakeet TDT 0.6B v3",
        mode: VoiceMode::Intermedio,
        family: "Parakeet TDT",
        languages: IDIOMAS_PARAKEET_V3,
        multilingual: true,
        spanish: Spanish::Si,
        // sherpa-onnx int8 package (encoder + decoder + joiner + tokens).
        size_bytes: Some(487_170_055),
        ram_mb: Some(2 * 1024),
        // Measured with this engine (CPU, 4 threads): 5.33 s of audio in 0.48–0.79 s.
        speed_x_realtime: Some(8.0),
        quality: 4,
        runtime: Runtime::Sherpa("sherpa-onnx · Parakeet TDT"),
        available: true,
        license: "CC-BY-4.0 (tarjeta HF; NVIDIA Open Model License en build.nvidia.com)",
        source: Some("https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3"),
        sha256: Some("5793d0fd397c5778d2cf2126994d58e9d56b1be7c04d13c7a15bb1b4eafb16bf"),
        file_name: None,
        folder: "parakeet-tdt-0.6b-v3",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2"),
        files: PARAKEET_FILES,
    },
    VoiceModel {
        id: ID_MOONSHINE_BASE,
        name: "Moonshine Base",
        mode: VoiceMode::Rapido,
        family: "Moonshine",
        languages: IDIOMAS_INGLES,
        multilingual: false,
        spanish: Spanish::No,
        size_bytes: Some(111_266_225),
        ram_mb: Some(500),
        // Measured with this engine (CPU, 2 threads): 3.85 s of audio in 0.10–0.29 s.
        speed_x_realtime: Some(18.0),
        quality: 2,
        runtime: Runtime::Sherpa("sherpa-onnx · Moonshine"),
        available: true,
        license: "MIT",
        source: Some("https://huggingface.co/UsefulSensors/moonshine-base"),
        sha256: Some("43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891"),
        file_name: None,
        folder: "moonshine-base",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2"),
        files: MOONSHINE_BASE_EN_FILES,
    },
    VoiceModel {
        id: ID_MOONSHINE_BASE_ES,
        name: "Moonshine Base ES",
        mode: VoiceMode::Rapido,
        family: "Moonshine",
        languages: &["es"],
        multilingual: false,
        spanish: Spanish::Si,
        size_bytes: Some(50_846_902),
        ram_mb: Some(500),
        // Measured with this engine (CPU, 2 threads): 5.33 s of audio in 1.312 s.
        speed_x_realtime: Some(4.1),
        quality: 2,
        runtime: Runtime::Sherpa("sherpa-onnx · Moonshine"),
        available: true,
        license: "Moonshine Community License (non-commercial; the English models are MIT)",
        source: Some("https://huggingface.co/UsefulSensors/moonshine"),
        sha256: Some("850c3dcc5dfccc8b1feb10bb221b11d6039b6f5c626241729f46863771016383"),
        file_name: None,
        folder: "moonshine-base-es",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-base-es-quantized-2026-02-27.tar.bz2"),
        files: MOONSHINE_BASE_ES_FILES,
    },
    VoiceModel {
        id: ID_MOONSHINE_TINY,
        name: "Moonshine Tiny",
        mode: VoiceMode::Rapido,
        family: "Moonshine",
        languages: IDIOMAS_INGLES,
        multilingual: false,
        spanish: Spanish::No,
        size_bytes: Some(29_858_559),
        ram_mb: Some(300),
        // Measured with this engine (CPU, 2 threads): 3.85 s of audio in 0.06–0.17 s.
        speed_x_realtime: Some(30.0),
        quality: 1,
        runtime: Runtime::Sherpa("sherpa-onnx · Moonshine"),
        available: true,
        license: "MIT",
        source: Some("https://huggingface.co/UsefulSensors/moonshine"),
        sha256: Some("9ec31b342d8fa3240c3b81b8f82e1cf7e3ac467c93ca5a999b741d5887164f8d"),
        file_name: None,
        folder: "moonshine-tiny",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-tiny-en-quantized-2026-02-27.tar.bz2"),
        files: MOONSHINE_TINY_EN_FILES,
    },
    VoiceModel {
        id: ID_MOONSHINE_OTRAS,
        name: "Moonshine (otras variantes)",
        mode: VoiceMode::Rapido,
        family: "Moonshine",
        languages: &[],
        multilingual: false,
        spanish: Spanish::Desconocido,
        size_bytes: None,
        ram_mb: None,
        speed_x_realtime: None,
        quality: 2,
        runtime: Runtime::Planned("Moonshine with ONNX (to be confirmed)"),
        available: false,
        license: "to be confirmed",
        source: Some("https://huggingface.co/UsefulSensors/moonshine"),
        sha256: None,
        file_name: None,
        folder: "moonshine-otras",
        download_url: None,
        files: &[],
    },
    VoiceModel {
        id: ID_SENSEVOICE_SMALL,
        name: "SenseVoice Small",
        mode: VoiceMode::Rapido,
        family: "SenseVoice",
        languages: IDIOMAS_SENSEVOICE,
        multilingual: true,
        spanish: Spanish::No,
        size_bytes: Some(165_783_878),
        ram_mb: Some(1024),
        // Measured with this engine (CPU, 4 threads): 7.15 s of audio in 0.15–0.47 s.
        speed_x_realtime: Some(25.0),
        quality: 3,
        runtime: Runtime::Sherpa("sherpa-onnx · SenseVoice"),
        available: true,
        license: "FunASR Model License (non-standard; check MODEL_LICENSE)",
        source: Some("https://huggingface.co/FunAudioLLM/SenseVoiceSmall"),
        sha256: Some("7305f7905bfcf77fa0b39388a313f3da35c68d971661a65475b56fb2162c8e63"),
        file_name: None,
        folder: "sensevoice-small",
        download_url: Some("https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2"),
        files: SENSEVOICE_FILES,
    },
    VoiceModel {
        id: ID_WHISPER_BASE,
        name: "Whisper base",
        mode: VoiceMode::Rapido,
        family: "Whisper",
        languages: &[],
        multilingual: true,
        spanish: Spanish::Si,
        // Approximate: 148 MB according to the whisper.cpp ggml repository.
        size_bytes: Some(148_000_000),
        ram_mb: Some(500),
        speed_x_realtime: Some(10.0),
        quality: 2,
        runtime: Runtime::Whisper,
        available: true,
        license: "MIT",
        source: Some("https://huggingface.co/ggerganov/whisper.cpp"),
        // Fingerprint of `whisper_spec("base")` in crates/snapcue/src/model_download.rs.
        sha256: Some("60ED5BC3DD14EEA856493D334349B405782DDCAF0028D4B5DF4088345FBA2EFE"),
        file_name: Some("ggml-base.bin"),
        folder: "whisper",
        download_url: None,
        files: &[],
    },
];

/// Full catalog, in stable order.
pub fn catalog() -> &'static [VoiceModel] {
    CATALOG
}

/// Models of a mode, in catalog order.
pub fn models_for(mode: VoiceMode) -> Vec<&'static VoiceModel> {
    CATALOG.iter().filter(|model| model.mode == mode).collect()
}

/// Looks up a model by its stable identifier.
pub fn by_id(id: &str) -> Option<&'static VoiceModel> {
    CATALOG.iter().find(|model| model.id == id)
}

/// Intermediate mode choice: automatic or a specific model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntermedioChoice {
    Auto,
    /// Identifier of `Qwen3-ASR 0.6B` or `Parakeet TDT 0.6B v3`.
    Manual(String),
}

impl Default for IntermedioChoice {
    fn default() -> Self {
        IntermedioChoice::Auto
    }
}

/// Result of the automatic choice with its reason, ready to display.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoPick {
    pub model: &'static VoiceModel,
    pub reason: String,
}

/// Chooses the Intermediate model in Automatic mode. Deterministic: same
/// data, same result. Rules (provisional until measured in the spike):
///
/// 1. Explicit language inside Parakeet's list (including Spanish,
///    using the primary language subtag: a regional variant counts as its base language): Parakeet.
/// 2. Explicit language outside that list: Qwen3-ASR 0.6B.
/// 3. No language (empty, `auto`): Qwen3-ASR 0.6B only with audio longer than
///    10 minutes, at least 8 GB of RAM and a GPU; otherwise, Parakeet.
///
/// If the chosen model has no runtime, the other Intermediate model is used;
/// if neither has one, it falls back to the best available Fast model. The
/// reason is given in `reason`.
pub fn pick_auto(language: &str, audio_seconds: f64, ram_mb: u64, has_gpu: bool) -> &'static VoiceModel {
    pick_auto_explained(language, audio_seconds, ram_mb, has_gpu).model
}

/// Same as [`pick_auto`], also returning the reason.
pub fn pick_auto_explained(language: &str, audio_seconds: f64, ram_mb: u64, has_gpu: bool) -> AutoPick {
    decide_auto(language, audio_seconds, ram_mb, has_gpu, &|model: &VoiceModel| model.available)
}

/// Same as [`pick_auto_explained`], but `is_available` decides which models can run now (integrated engine,
/// installed and with its libraries).
pub fn pick_auto_with(
    language: &str,
    audio_seconds: f64,
    ram_mb: u64,
    has_gpu: bool,
    is_available: &dyn Fn(&VoiceModel) -> bool,
) -> AutoPick {
    decide_auto(language, audio_seconds, ram_mb, has_gpu, is_available)
}

fn decide_auto(
    language: &str,
    audio_seconds: f64,
    ram_mb: u64,
    has_gpu: bool,
    is_available: &dyn Fn(&VoiceModel) -> bool,
) -> AutoPick {
    let parakeet = by_id(ID_PARAKEET_V3).expect("el catálogo incluye Parakeet");
    let qwen = by_id(ID_QWEN3_06B).expect("el catálogo incluye Qwen3-ASR 0.6B");
    let code = language.trim().to_lowercase();
    let explicit = if code.is_empty() || code == "auto" {
        None
    } else {
        Some(LanguageCode::new(code.as_str()).primary().to_owned())
    };
    let (preferred, base_reason) = match explicit {
        Some(lang) if IDIOMAS_PARAKEET_V3.contains(&lang.as_str()) => {
            (parakeet, tf!("idioma «{lang}» dentro de los idiomas de Parakeet TDT 0.6B v3", lang = lang))
        }
        Some(lang) => (
            qwen,
            tf!(
                "idioma «{lang}» fuera de la lista de Parakeet; Qwen3-ASR 0.6B cubre más idiomas",
                lang = lang
            ),
        ),
        None if ram_mb >= RAM_MINIMA_QWEN_MB && audio_seconds > DURACION_LARGA_S && has_gpu => {
            (qwen, t!("detección automática con audio largo, RAM suficiente y GPU"))
        }
        None => (parakeet, t!("detección automática: audio corto, poca RAM o sin GPU")),
    };
    let other = if preferred.id == ID_PARAKEET_V3 { qwen } else { parakeet };
    let prefix = t!("Intermedio · Automático");
    if is_available(preferred) {
        return AutoPick { model: preferred, reason: tf!("{prefix}: {reason}.", prefix = prefix, reason = base_reason) };
    }
    if is_available(other) {
        return AutoPick {
            model: other,
            reason: tf!(
                "{prefix}: {reason}, pero {preferred} aún no tiene motor; se usa {other}.",
                prefix = prefix,
                reason = base_reason,
                preferred = preferred.localized_name(),
                other = other.localized_name()
            ),
        };
    }
    let fallback = best_rapido(is_available);
    AutoPick {
        model: fallback,
        reason: tf!(
            "{prefix}: ningún modelo de Intermedio tiene motor todavía; se usa {fallback} (Rápido), el mejor disponible.",
            prefix = prefix,
            fallback = fallback.localized_name()
        ),
    }
}

/// Best available Fast model (highest quality; on a tie, the first in the catalog).
fn best_rapido(is_available: &dyn Fn(&VoiceModel) -> bool) -> &'static VoiceModel {
    let mut best: Option<&'static VoiceModel> = None;
    for model in CATALOG.iter().filter(|model| model.mode == VoiceMode::Rapido && is_available(*model)) {
        if best.map_or(true, |current| model.quality > current.quality) {
            best = Some(model);
        }
    }
    best.unwrap_or_else(|| by_id(RAPIDO_POR_OMISION).expect("el catálogo incluye el Rápido por omisión"))
}

/// Recommended mode for a machine and audio, without considering the user's choice.
///
/// RAM under 4 GB: Fast; 4 to 16 GB: Intermediate; from 16 GB: Supreme.
/// If the RAM tier has no model with a runtime, it drops to the
/// next available one. The reason is obtained with [`recommend_mode_reason`].
pub fn recommend_mode(ram_mb: u64, audio_seconds: f64) -> VoiceMode {
    decide_mode(ram_mb, audio_seconds, &|model: &VoiceModel| model.available).0
}

/// Text to show next to [`recommend_mode`].
pub fn recommend_mode_reason(ram_mb: u64, audio_seconds: f64) -> String {
    decide_mode(ram_mb, audio_seconds, &|model: &VoiceModel| model.available).1
}

fn decide_mode(ram_mb: u64, audio_seconds: f64, is_available: &dyn Fn(&VoiceModel) -> bool) -> (VoiceMode, String) {
    let (tier, texto) = if ram_mb < RAM_BAJA_MB {
        (VoiceMode::Rapido, tf!("Poca RAM ({ram_mb} MB)", ram_mb = ram_mb))
    } else if ram_mb < RAM_ALTA_MB {
        (VoiceMode::Intermedio, tf!("RAM suficiente para Intermedio ({ram_mb} MB)", ram_mb = ram_mb))
    } else {
        (VoiceMode::Supremo, tf!("RAM alta ({ram_mb} MB)", ram_mb = ram_mb))
    };
    let order: &[VoiceMode] = match tier {
        VoiceMode::Supremo => &[VoiceMode::Supremo, VoiceMode::Intermedio, VoiceMode::Rapido],
        VoiceMode::Intermedio => &[VoiceMode::Intermedio, VoiceMode::Rapido],
        VoiceMode::Rapido => &[VoiceMode::Rapido],
    };
    let chosen = order
        .iter()
        .copied()
        .find(|mode| models_for(*mode).iter().any(|model| is_available(*model)))
        .unwrap_or(VoiceMode::Rapido);
    let mut reason = format!("{texto}.");
    if chosen != tier {
        reason.push_str(&tf!(
            " Todavía no hay motor para {tier}; se recomienda {chosen}.",
            tier = tier.nombre(),
            chosen = chosen.nombre()
        ));
    }
    if audio_seconds >= 3600.0 && chosen == VoiceMode::Supremo {
        reason.push_str(&t!(" El audio dura más de una hora y este modo tardará más."));
    }
    (chosen, reason)
}

/// Mode selection stored in the configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSelection {
    pub mode: VoiceMode,
    pub intermedio: IntermedioChoice,
    /// Identifier of the chosen Fast model.
    pub rapido_model: String,
}

impl Default for VoiceSelection {
    fn default() -> Self {
        Self {
            mode: VoiceMode::Intermedio,
            intermedio: IntermedioChoice::Auto,
            rapido_model: RAPIDO_POR_OMISION.to_owned(),
        }
    }
}

impl Default for VoiceMode {
    fn default() -> Self {
        VoiceMode::Intermedio
    }
}

impl VoiceSelection {
    /// Reads the selection from JSON text tolerating errors: every unknown or
    /// missing field falls back to its default, and broken JSON gives the default selection.
    pub fn from_json_tolerant(text: &str) -> Self {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return Self::default();
        };
        let defaults = Self::default();
        let mode = value
            .get("mode")
            .and_then(|raw| raw.as_str())
            .and_then(VoiceMode::desde_id)
            .unwrap_or(defaults.mode);
        let intermedio = value
            .get("intermedio")
            .and_then(|raw| serde_json::from_value::<IntermedioChoice>(raw.clone()).ok())
            .unwrap_or(defaults.intermedio);
        let rapido_model = value
            .get("rapido_model")
            .and_then(|raw| raw.as_str())
            .map(str::to_owned)
            .unwrap_or(defaults.rapido_model);
        Self { mode, intermedio, rapido_model }.sanitized()
    }

    /// Replaces with the default value every identifier that does not exist in
    /// the catalog or that does not belong to the corresponding mode.
    pub fn sanitized(self) -> Self {
        let intermedio = match self.intermedio {
            IntermedioChoice::Manual(id) if by_id(&id).is_some_and(|model| model.mode == VoiceMode::Intermedio) => {
                IntermedioChoice::Manual(id)
            }
            _ => IntermedioChoice::Auto,
        };
        let rapido_model = if by_id(&self.rapido_model).is_some_and(|model| model.mode == VoiceMode::Rapido) {
            self.rapido_model
        } else {
            RAPIDO_POR_OMISION.to_owned()
        };
        Self { mode: self.mode, intermedio, rapido_model }
    }
}

/// On-disk state of a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallState {
    pub installed: bool,
    /// Bytes occupied on disk by the model (0 if absent).
    pub size_bytes: u64,
    /// File (Whisper models) or folder (the rest) occupied by the model.
    pub location: PathBuf,
}

/// Application models folder (`%LOCALAPPDATA%\SnapCue\models`).
pub fn models_root() -> Option<PathBuf> {
    snapcue_platform::paths::models_dir().ok()
}

/// Install state of `model` under `models_root`.
///
/// A Whisper model is installed if its file exists and is not empty; `.part`
/// files (half-finished downloads) do not count. The other models are
/// installed if their folder contains any complete file.
pub fn install_state(models_root: &Path, model: &VoiceModel) -> InstallState {
    let dir = models_root.join(model.folder);
    match model.file_name {
        Some(name) => {
            let file = dir.join(name);
            let size = file_len(&file).unwrap_or(0);
            InstallState { installed: size > 0, size_bytes: size, location: file }
        }
        None => {
            let completo = if model.files.is_empty() {
                has_complete_file(&dir)
            } else {
                model
                    .files
                    .iter()
                    .all(|file| file_len(&dir.join(file.name)).is_some_and(|len| len > 0))
            };
            InstallState { installed: completo, size_bytes: dir_size(&dir), location: dir }
        }
    }
}

/// Deletes `model` from disk and returns the freed bytes. A model that is not
/// downloaded is not an error (returns 0). For Whisper models only its file
/// (and its `.part`) is deleted; the `whisper` folder is removed if it ends up empty.
pub fn remove_install(models_root: &Path, model: &VoiceModel) -> io::Result<u64> {
    let dir = models_root.join(model.folder);
    match model.file_name {
        Some(name) => {
            let file = dir.join(name);
            let part = dir.join(format!("{name}.part"));
            let freed = remove_file_counting(&file)? + remove_file_counting(&part)?;
            let _ = fs::remove_dir(&dir);
            Ok(freed)
        }
        None => {
            if fs::symlink_metadata(&dir).is_err() {
                return Ok(0);
            }
            let freed = dir_size(&dir);
            fs::remove_dir_all(&dir)?;
            Ok(freed)
        }
    }
}

/// `true` if there is any file that is not a half-finished download (`.part`), in any subfolder.
fn has_complete_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_file() {
        return !path.to_string_lossy().ends_with(".part");
    }
    if !meta.is_dir() {
        return false;
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| has_complete_file(&entry.path()))
}

fn file_len(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().filter(|meta| meta.is_file()).map(|meta| meta.len())
}

fn remove_file_counting(path: &Path) -> io::Result<u64> {
    match file_len(path) {
        Some(len) => {
            fs::remove_file(path)?;
            Ok(len)
        }
        None => Ok(0),
    }
}

/// Sum of the sizes of a path, without following symbolic links.
fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| dir_size(&entry.path()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const CORTO: f64 = 30.0;
    const LARGO: f64 = 3600.0;
    const RAM_BAJA: u64 = 4 * 1024 - 1;
    const RAM_MEDIA: u64 = 8 * 1024;
    const RAM_ALTA: u64 = 16 * 1024;

    fn todos_disponibles(_: &VoiceModel) -> bool {
        true
    }

    fn solo_qwen(model: &VoiceModel) -> bool {
        model.id == ID_QWEN3_06B
    }

    #[test]
    fn ids_del_catalogo_son_unicos() {
        let ids: HashSet<&str> = catalog().iter().map(|model| model.id).collect();
        assert_eq!(ids.len(), catalog().len());
    }

    #[test]
    fn cada_modo_tiene_al_menos_un_modelo() {
        for mode in VoiceMode::TODOS {
            assert!(!models_for(mode).is_empty(), "{mode:?} sin modelos");
        }
    }

    #[test]
    fn by_id_encuentra_y_rechaza() {
        assert_eq!(by_id(ID_WHISPER_BASE).map(|model| model.name), Some("Whisper base"));
        assert!(by_id("no-existe").is_none());
    }

    #[test]
    fn disponible_coincide_con_runtime_nativo() {
        for model in catalog() {
            assert_eq!(model.available, model.runtime.is_native(), "{}", model.id);
        }
    }

    #[test]
    fn los_modelos_sherpa_tienen_paquete_y_archivos() {
        for model in catalog().iter().filter(|model| matches!(model.runtime, Runtime::Sherpa(_))) {
            assert!(model.available, "{}", model.id);
            assert!(model.download_url.is_some(), "{}", model.id);
            assert!(!model.files.is_empty(), "{}", model.id);
            assert!(model.sha256.is_some_and(|hash| hash.len() == 64), "{}", model.id);
        }
    }

    #[test]
    fn el_intermedio_ofrece_los_dos_modelos_manuales() {
        let ids: Vec<&str> = models_for(VoiceMode::Intermedio).iter().map(|model| model.id).collect();
        assert_eq!(ids, vec![ID_QWEN3_06B, ID_PARAKEET_V3]);
    }

    #[test]
    fn el_sha256_solo_aparece_con_fuente_oficial() {
        for model in catalog() {
            if model.sha256.is_some() {
                assert!(model.source.is_some(), "{}", model.id);
            }
        }
    }

    #[test]
    fn parakeet_cubre_espanol_y_moonshine_base_no() {
        let parakeet = by_id(ID_PARAKEET_V3).unwrap();
        assert!(parakeet.languages.contains(&"es"));
        assert_eq!(parakeet.languages.len(), 25);
        assert_eq!(by_id(ID_MOONSHINE_BASE).unwrap().spanish, Spanish::No);
        assert_eq!(by_id(ID_MOONSHINE_BASE_ES).unwrap().spanish, Spanish::Si);
    }

    #[test]
    fn automatico_espanol_elige_parakeet_en_corto_y_largo() {
        assert_eq!(decide_auto("es", CORTO, RAM_ALTA, true, &todos_disponibles).model.id, ID_PARAKEET_V3);
        assert_eq!(decide_auto("es-ES", LARGO, RAM_ALTA, true, &todos_disponibles).model.id, ID_PARAKEET_V3);
    }

    #[test]
    fn automatico_ingles_elige_parakeet() {
        assert_eq!(decide_auto("en", LARGO, RAM_MEDIA, false, &todos_disponibles).model.id, ID_PARAKEET_V3);
    }

    #[test]
    fn automatico_idioma_fuera_de_parakeet_elige_qwen() {
        assert_eq!(decide_auto("zh", CORTO, RAM_BAJA, false, &todos_disponibles).model.id, ID_QWEN3_06B);
    }

    #[test]
    fn automatico_sin_idioma_usa_qwen_solo_con_audio_largo_ram_y_gpu() {
        for language in ["", "auto"] {
            assert_eq!(decide_auto(language, LARGO, RAM_ALTA, true, &todos_disponibles).model.id, ID_QWEN3_06B);
            assert_eq!(decide_auto(language, LARGO, RAM_ALTA, false, &todos_disponibles).model.id, ID_PARAKEET_V3);
            assert_eq!(decide_auto(language, LARGO, RAM_BAJA, true, &todos_disponibles).model.id, ID_PARAKEET_V3);
            assert_eq!(decide_auto(language, CORTO, RAM_ALTA, true, &todos_disponibles).model.id, ID_PARAKEET_V3);
        }
    }

    #[test]
    fn automatico_cae_al_otro_modelo_si_el_elegido_no_tiene_motor() {
        let pick = decide_auto("es", CORTO, RAM_ALTA, true, &solo_qwen);
        assert_eq!(pick.model.id, ID_QWEN3_06B);
        assert!(pick.reason.contains("aún no tiene motor"), "{}", pick.reason);
    }

    #[test]
    fn el_catalogo_real_ya_tiene_motor_en_intermedio() {
        let pick = pick_auto_explained("es", CORTO, RAM_ALTA, true);
        assert_eq!(pick.model.id, ID_PARAKEET_V3);
        assert!(!pick.reason.contains("no tiene motor"), "{}", pick.reason);
        assert_eq!(pick_auto("zh", LARGO, RAM_BAJA, false).id, ID_QWEN3_06B);
    }

    #[test]
    fn recomendacion_por_ram() {
        let todos = |mode_ram: u64| decide_mode(mode_ram, CORTO, &todos_disponibles).0;
        assert_eq!(todos(RAM_BAJA), VoiceMode::Rapido);
        assert_eq!(todos(RAM_MEDIA), VoiceMode::Intermedio);
        assert_eq!(todos(RAM_ALTA), VoiceMode::Supremo);
        // With the real engines, Supreme still has no engine and Intermediate is recommended.
        assert_eq!(recommend_mode(RAM_ALTA, LARGO), VoiceMode::Intermedio);
        assert!(recommend_mode_reason(RAM_ALTA, LARGO).contains("Todavía no hay motor para Supremo"));
        // With little RAM it stays on Fast, which already has several engines.
        assert_eq!(recommend_mode(RAM_BAJA, CORTO), VoiceMode::Rapido);
    }

    #[test]
    fn seleccion_por_omision() {
        let selection = VoiceSelection::default();
        assert_eq!(selection.mode, VoiceMode::Intermedio);
        assert_eq!(selection.intermedio, IntermedioChoice::Auto);
        assert_eq!(selection.rapido_model, ID_WHISPER_BASE);
    }

    #[test]
    fn seleccion_tolera_ids_desconocidos() {
        let selection = VoiceSelection::from_json_tolerant(
            r#"{"mode":"desconocido","intermedio":{"Manual":"id-raro"},"rapido_model":"xx"}"#,
        );
        assert_eq!(selection, VoiceSelection::default());
    }

    #[test]
    fn seleccion_rechaza_manual_de_otro_modo() {
        let selection = VoiceSelection::from_json_tolerant(r#"{"intermedio":{"Manual":"moonshine-base"}}"#);
        assert_eq!(selection.intermedio, IntermedioChoice::Auto);
    }

    #[test]
    fn seleccion_valida_se_conserva() {
        let selection = VoiceSelection {
            mode: VoiceMode::Rapido,
            intermedio: IntermedioChoice::Manual(ID_PARAKEET_V3.to_owned()),
            rapido_model: ID_MOONSHINE_TINY.to_owned(),
        };
        let text = serde_json::to_string(&selection).unwrap();
        assert_eq!(VoiceSelection::from_json_tolerant(&text), selection);
    }

    #[test]
    fn json_roto_da_la_seleccion_por_omision() {
        assert_eq!(VoiceSelection::from_json_tolerant("{no es json"), VoiceSelection::default());
    }

    #[test]
    fn estado_whisper_en_carpeta_temporal() {
        let root = tempfile::tempdir().unwrap();
        let model = by_id(ID_WHISPER_BASE).unwrap();
        assert!(!install_state(root.path(), model).installed);

        let dir = root.path().join("whisper");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ggml-base.bin.part"), vec![0u8; 3]).unwrap();
        assert!(!install_state(root.path(), model).installed, "un .part no cuenta");

        fs::write(dir.join("ggml-base.bin"), vec![0u8; 10]).unwrap();
        let state = install_state(root.path(), model);
        assert!(state.installed);
        assert_eq!(state.size_bytes, 10);

        // The file (10 bytes) and its `.part` (3 bytes) are deleted.
        assert_eq!(remove_install(root.path(), model).unwrap(), 13);
        assert!(!install_state(root.path(), model).installed);
        assert!(!dir.exists(), "la carpeta whisper vacía se quita");
        assert_eq!(remove_install(root.path(), model).unwrap(), 0);
    }

    #[test]
    fn estado_de_carpeta_de_otro_modelo_en_carpeta_temporal() {
        let root = tempfile::tempdir().unwrap();
        let model = by_id(ID_MOONSHINE_BASE).unwrap();
        let dir = root.path().join(model.folder);
        fs::create_dir_all(&dir).unwrap();
        // Required files are missing: it is not installed yet.
        fs::write(dir.join("encoder_model.ort"), vec![0u8; 5]).unwrap();
        assert!(!install_state(root.path(), model).installed);
        for file in model.files {
            fs::write(dir.join(file.name), vec![0u8; 5]).unwrap();
        }
        let state = install_state(root.path(), model);
        assert!(state.installed);
        assert_eq!(state.size_bytes, 15);

        assert_eq!(remove_install(root.path(), model).unwrap(), 15);
        assert!(!dir.exists());
        assert!(!install_state(root.path(), model).installed);
    }
}
