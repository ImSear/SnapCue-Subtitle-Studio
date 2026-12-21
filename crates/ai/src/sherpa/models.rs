//! Discovery of the sherpa-onnx shared libraries and model directories.
//!
//! The application owns two well-known locations:
//! - DLLs: `SNAPCUE_SHERPA_DLL` (file) / `SNAPCUE_SHERPA_DIR` (directory), next
//!   to the executable (`sherpa-onnx\`) and, in a development checkout,
//!   `runtime\downloads\sherpa-onnx\`.
//! - Models: `%LOCALAPPDATA%\SnapCue\models\<carpeta>` (what the in-app
//!   downloader writes) and, in development, `runtime\downloads\sherpa-models\`.

use super::ffi::find_dll_dir;
use crate::models::voice_modes::{self, VoiceModel};
use snapcue_contracts::{t, tf};
use std::path::{Path, PathBuf};

/// Model family understood by the sherpa-onnx offline recognizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SherpaFamily {
    /// NVIDIA Parakeet TDT (NeMo transducer).
    ParakeetTdt,
    /// FunASR SenseVoice (zh/en/ja/ko/yue).
    SenseVoice,
    /// Moonshine v2 (English and per-language multilingual variants).
    Moonshine,
    /// Qwen3-ASR (0.6B in sherpa-onnx).
    Qwen3Asr,
}

impl SherpaFamily {
    pub fn name(self) -> &'static str {
        match self {
            SherpaFamily::ParakeetTdt => "Parakeet TDT",
            SherpaFamily::SenseVoice => "SenseVoice",
            SherpaFamily::Moonshine => "Moonshine",
            SherpaFamily::Qwen3Asr => "Qwen3-ASR",
        }
    }

    /// Default thread count measured on the development machine (Intel Core
    /// Ultra 7 256V). More threads are not always faster for short audio.
    pub fn default_threads(self) -> usize {
        match self {
            SherpaFamily::ParakeetTdt => 4,
            SherpaFamily::SenseVoice => 4,
            SherpaFamily::Moonshine => 2,
            SherpaFamily::Qwen3Asr => 4,
        }
    }

    /// `true` if the family has an execution provider hint (only SenseVoice has
    /// a language field; Parakeet/Moonshine/Qwen detect it themselves).
    pub fn accepts_language(self) -> bool {
        matches!(self, SherpaFamily::SenseVoice)
    }
}

/// Family for a catalog identifier, or `None` when the model is not a
/// sherpa-onnx model.
pub fn family_for_id(id: &str) -> Option<SherpaFamily> {
    let model = voice_modes::by_id(id)?;
    if !matches!(model.runtime, voice_modes::Runtime::Sherpa(_)) {
        return None;
    }
    match model.family {
        "Parakeet TDT" => Some(SherpaFamily::ParakeetTdt),
        "SenseVoice" => Some(SherpaFamily::SenseVoice),
        "Moonshine" => Some(SherpaFamily::Moonshine),
        "Qwen3-ASR" => Some(SherpaFamily::Qwen3Asr),
        _ => None,
    }
}

/// Directory containing `sherpa-onnx-c-api.dll`.
pub fn dll_dir() -> Option<PathBuf> {
    if let Some(file) = std::env::var_os("SNAPCUE_SHERPA_DLL") {
        let file = PathBuf::from(file);
        if let Some(parent) = file.parent() {
            if let Some(dir) = find_dll_dir(parent) {
                return Some(dir);
            }
        }
    }
    let candidates = [
        std::env::var_os("SNAPCUE_SHERPA_DIR").map(PathBuf::from),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("sherpa-onnx"))),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        Some(
            dev_root()
                .join("runtime")
                .join("downloads")
                .join("sherpa-onnx"),
        ),
        Some(
            PathBuf::from("runtime")
                .join("downloads")
                .join("sherpa-onnx"),
        ),
        snapcue_platform::paths::data_dir()
            .ok()
            .map(|dir| dir.join("runtime").join("sherpa-onnx")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(dir) = find_dll_dir(&candidate) {
            return Some(dir);
        }
        // In `runtime/downloads/sherpa-onnx` the release archives are extracted
        // into one subdirectory each.
        if let Ok(entries) = std::fs::read_dir(&candidate) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
            dirs.sort();
            for dir in dirs {
                if let Some(found) = find_dll_dir(&dir) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn dev_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."))
}

/// Installed model directory for a catalog identifier.
pub fn model_dir_for(id: &str) -> Option<PathBuf> {
    let model = voice_modes::by_id(id)?;
    let roots = [
        std::env::var_os("SNAPCUE_SHERPA_MODELS").map(PathBuf::from),
        voice_modes::models_root(),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("models"))),
        Some(
            dev_root()
                .join("runtime")
                .join("downloads")
                .join("sherpa-models"),
        ),
        Some(
            PathBuf::from("runtime")
                .join("downloads")
                .join("sherpa-models"),
        ),
    ];
    for root in roots.into_iter().flatten() {
        let dir = root.join(model.folder);
        if model_is_complete(model, &dir) {
            return Some(dir);
        }
    }
    None
}

/// `true` when every file declared by the catalog exists (non-empty).
pub fn model_is_complete(model: &VoiceModel, dir: &Path) -> bool {
    if model.files.is_empty() {
        return model.file_name.is_some_and(|name| {
            dir.join(name)
                .metadata()
                .map(|meta| meta.is_file() && meta.len() > 0)
                .unwrap_or(false)
        });
    }
    model.files.iter().all(|file| {
        dir.join(file.name)
            .metadata()
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false)
    })
}

/// Human-readable availability state, ready for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Availability {
    pub ready: bool,
    pub dll_dir: Option<PathBuf>,
    pub model_dir: Option<PathBuf>,
    pub reason: String,
}

/// Checks whether the DLLs and the model files for `id` are present.
pub fn availability(id: &str) -> Availability {
    let dll = dll_dir();
    let model = model_dir_for(id);
    let model_known = voice_modes::by_id(id).is_some();
    let family = family_for_id(id);
    let ready = dll.is_some() && model.is_some() && family.is_some();
    let reason = if !model_known {
        tf!("El modelo «{id}» no está en el catálogo", id = id)
    } else if family.is_none() {
        t!("El modelo no usa el motor sherpa-onnx")
    } else if dll.is_none() {
        t!("Faltan las DLL de sherpa-onnx (scripts\\fetch-sherpa.ps1)")
    } else if model.is_none() {
        t!("Faltan los archivos del modelo (descárgalo desde la app)")
    } else {
        tf!(
            "Listo · {family}",
            family = family.map(SherpaFamily::name).unwrap_or("sherpa-onnx")
        )
    };
    Availability {
        ready,
        dll_dir: dll,
        model_dir: model,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_map_to_the_right_family() {
        assert_eq!(
            family_for_id("parakeet-tdt-0.6b-v3"),
            Some(SherpaFamily::ParakeetTdt)
        );
        assert_eq!(
            family_for_id("sensevoice-small"),
            Some(SherpaFamily::SenseVoice)
        );
        assert_eq!(
            family_for_id("moonshine-base-es"),
            Some(SherpaFamily::Moonshine)
        );
        assert_eq!(
            family_for_id("qwen3-asr-0.6b"),
            Some(SherpaFamily::Qwen3Asr)
        );
        assert_eq!(family_for_id("whisper-base"), None);
        assert_eq!(family_for_id("qwen3-asr-1.7b"), None);
        assert_eq!(family_for_id("no-existe"), None);
    }

    #[test]
    fn an_unknown_model_is_never_available() {
        let state = availability("no-existe");
        assert!(!state.ready);
        assert!(
            state.reason.contains("no está en el catálogo"),
            "{}",
            state.reason
        );
    }
}
