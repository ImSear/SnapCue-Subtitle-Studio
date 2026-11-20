//! sherpa-onnx speech-recognition engines (Parakeet TDT, SenseVoice,
//! Moonshine and Qwen3-ASR).
//!
//! The module is deliberately self-contained: [`SherpaEngine`] implements
//! [`crate::speech::SpeechEngine`] and can be driven with
//! [`crate::speech::transcribe_chunked`]. The shared libraries and models are
//! discovered at run time, so a missing install only makes the engine
//! unavailable; it never prevents the application from starting.
//!
//! ```no_run
//! use searsub_ai::sherpa::{availability, SherpaEngine};
//! use searsub_ai::speech::{transcribe_chunked, SpeechEngine, SpeechOptions};
//! use searsub_contracts::Cancellation;
//!
//! # let audio_16k: Vec<f32> = Vec::new();
//! let state = availability("parakeet-tdt-0.6b-v3");
//! if state.ready {
//!     let mut engine = SherpaEngine::for_model("parakeet-tdt-0.6b-v3")?;
//!     engine.load()?;
//!     let segments = transcribe_chunked(
//!         &mut engine,
//!         &audio_16k,
//!         &SpeechOptions::default(),
//!         &|_| {},
//!         &Cancellation::default(),
//!     )?;
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod engine;
pub mod ffi;
pub mod models;

pub use engine::{EngineInfo, Provider, SherpaEngine, SherpaError, SherpaResult, preload};
pub use models::{
    Availability, SherpaFamily, availability, dll_dir, family_for_id, model_dir_for,
    model_is_complete,
};
