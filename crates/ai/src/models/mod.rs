//! Voice model catalog and management of its on-disk state.
//!
//! The catalog lists the models of the three modes (Supreme, Intermediate and
//! Fast). Only data the plan already confirms is written: sizes, hashes, URLs
//! and runtimes that are not known stay as `None`, as an empty list or as
//! [`Runtime::PorConfirmar`] until the spike verifies them. No data is invented.
//!
//! - [`store`]: `%LOCALAPPDATA%\SnapCue\models\<id>\` folder, per-model
//!   state, occupied space and deletion. Downloading does not live here: the
//!   `snapcue` downloader does it (with confirmation, resume and hash
//!   verification), used as is.
//! - [`choose_intermediate`]: pure function for the Intermediate Automatic mode.
//! - [`voice_modes`]: per-mode catalog (Supreme, Intermediate, Fast), Intermediate
//!   choice, mode recommendation, persistence and on-disk state.

pub mod choice;
pub mod store;
pub mod voice_modes;

pub use choice::{choose_intermediate, IDIOMAS_PARAKEET};
pub use store::{estado_en_carpeta, EstadoModelo, ModelStore};

/// Recognition mode the user picks with a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modo {
    /// Maximum accuracy; more RAM/VRAM and slower.
    Supremo,
    /// Balance between accuracy and speed (with "Automatic").
    Intermedio,
    /// Drafts and modest machines.
    Rapido,
}

impl Modo {
    pub fn nombre(self) -> &'static str {
        match self {
            Modo::Supremo => "Supremo",
            Modo::Intermedio => "Intermedio",
            Modo::Rapido => "Rápido",
        }
    }
}

/// Whether the model recognizes Spanish. `PorConfirmar` until the spike measures it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Soporte {
    Si,
    No,
    PorConfirmar,
}

/// Inference runtime without Python. `PorConfirmar` until the spike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    PorConfirmar,
    /// whisper.cpp loaded at runtime (already present in the application).
    WhisperCpp,
    /// ONNX Runtime (the same one the OCR uses).
    OnnxRuntime,
}

/// Stable identifier for each model in the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelId {
    Qwen3Asr17B,
    Qwen3Asr06B,
    Parakeet06BV3,
    MoonshineBase,
    MoonshineTiny,
    MoonshineOtras,
    SenseVoiceSmall,
    WhisperBase,
}

impl ModelId {
    /// All models, in catalog order.
    pub const TODOS: [ModelId; 8] = [
        ModelId::Qwen3Asr17B,
        ModelId::Qwen3Asr06B,
        ModelId::Parakeet06BV3,
        ModelId::MoonshineBase,
        ModelId::MoonshineTiny,
        ModelId::MoonshineOtras,
        ModelId::SenseVoiceSmall,
        ModelId::WhisperBase,
    ];

    /// Model folder name inside `models\`.
    pub fn como_str(self) -> &'static str {
        self.spec().id_carpeta
    }

    /// Catalog data for this model.
    pub fn spec(self) -> &'static ModelSpec {
        CATALOGO
            .iter()
            .find(|spec| spec.id == self)
            .expect("todo ModelId tiene entrada en CATALOGO")
    }
}

/// Entry for a model. Fields "to be confirmed" go to `None`, an empty list
/// or to `Soporte::PorConfirmar` / `Runtime::PorConfirmar`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelSpec {
    pub id: ModelId,
    /// Name the user sees.
    pub nombre: &'static str,
    pub modo: Modo,
    pub familia: &'static str,
    /// Confirmed language codes (partial list; empty = to be confirmed).
    pub idiomas: &'static [&'static str],
    /// Spanish support (data measured by the spike).
    pub espanol: Soporte,
    /// Total size on disk in bytes; `None` = to be confirmed.
    pub tamaño_en_disco: Option<u64>,
    /// Estimated RAM in bytes; `None` = to be confirmed.
    pub ram_estimada: Option<u64>,
    pub licencia: &'static str,
    /// Download URLs; empty = to be confirmed.
    pub urls: &'static [&'static str],
    /// Expected SHA-256; `None` = to be confirmed.
    pub sha256: Option<&'static str>,
    pub runtime: Runtime,
    /// Main file inside the model folder, if known.
    pub archivo: Option<&'static str>,
    /// Folder name inside `models\` (stable across versions).
    pub id_carpeta: &'static str,
}

/// Confirmed Moonshine languages (English variants).
const IDIOMAS_INGLES: &[&str] = &["en"];

/// Full catalog. See the module documentation for pending data.
pub static CATALOGO: &[ModelSpec] = &[
    ModelSpec {
        id: ModelId::Qwen3Asr17B,
        nombre: "Qwen3-ASR 1.7B",
        modo: Modo::Supremo,
        familia: "Qwen3-ASR",
        idiomas: &[],
        espanol: Soporte::Si,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "Apache-2.0",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "qwen3-asr-1.7b",
    },
    ModelSpec {
        id: ModelId::Qwen3Asr06B,
        nombre: "Qwen3-ASR 0.6B",
        modo: Modo::Intermedio,
        familia: "Qwen3-ASR",
        idiomas: &[],
        espanol: Soporte::Si,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "Apache-2.0",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "qwen3-asr-0.6b",
    },
    ModelSpec {
        id: ModelId::Parakeet06BV3,
        nombre: "Parakeet TDT 0.6B v3",
        modo: Modo::Intermedio,
        familia: "Parakeet TDT",
        idiomas: IDIOMAS_PARAKEET,
        espanol: Soporte::Si,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "parakeet-tdt-0.6b-v3",
    },
    ModelSpec {
        id: ModelId::MoonshineBase,
        nombre: "Moonshine Base",
        modo: Modo::Rapido,
        familia: "Moonshine",
        idiomas: IDIOMAS_INGLES,
        espanol: Soporte::PorConfirmar,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "moonshine-base",
    },
    ModelSpec {
        id: ModelId::MoonshineTiny,
        nombre: "Moonshine Tiny",
        modo: Modo::Rapido,
        familia: "Moonshine",
        idiomas: IDIOMAS_INGLES,
        espanol: Soporte::PorConfirmar,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "moonshine-tiny",
    },
    ModelSpec {
        id: ModelId::MoonshineOtras,
        nombre: "Moonshine (otras variantes)",
        modo: Modo::Rapido,
        familia: "Moonshine",
        idiomas: &[],
        espanol: Soporte::PorConfirmar,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "moonshine-otras",
    },
    ModelSpec {
        id: ModelId::SenseVoiceSmall,
        nombre: "SenseVoice Small",
        modo: Modo::Rapido,
        familia: "SenseVoice",
        idiomas: &[],
        espanol: Soporte::PorConfirmar,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::PorConfirmar,
        archivo: None,
        id_carpeta: "sensevoice-small",
    },
    ModelSpec {
        id: ModelId::WhisperBase,
        nombre: "Whisper base",
        modo: Modo::Rapido,
        familia: "Whisper",
        idiomas: &[],
        espanol: Soporte::PorConfirmar,
        tamaño_en_disco: None,
        ram_estimada: None,
        licencia: "to be confirmed",
        urls: &[],
        sha256: None,
        runtime: Runtime::WhisperCpp,
        archivo: Some("ggml-base.bin"),
        id_carpeta: "whisper-base",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_has_exactly_one_entry() {
        assert_eq!(CATALOGO.len(), ModelId::TODOS.len());
        for id in ModelId::TODOS {
            assert_eq!(CATALOGO.iter().filter(|spec| spec.id == id).count(), 1, "{id:?}");
        }
    }

    #[test]
    fn folder_names_are_unique() {
        let mut names: Vec<&str> = CATALOGO.iter().map(|spec| spec.id_carpeta).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CATALOGO.len());
    }
}
