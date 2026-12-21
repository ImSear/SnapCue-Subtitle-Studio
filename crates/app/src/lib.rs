//! Assembly of services in the playback engine (phase 1).
//!
//! - [`PlaybackEngine`]: opens the media (real FFMS2) and delivers frames by
//!   time, with cache and optional libass subtitles.
//! - [`PlaybackSession`]: adds the audio clock (cpal/WASAPI) with
//!   play/pause/seek and delivers the current frame for the UI.
//! - [`VideoWorker`]: moves the engine to its own thread so the UI requests
//!   frames without blocking (coalesced requests + prefetch).
//! - [`ProjectFile`]/[`AutoSaver`]: ASS load/save with atomic writes
//!   and autosave that can be recovered after an unexpected shutdown.
//! - [`AppAudioAnalysis`]: waveforms and spectrum over the decoded audio,
//!   behind the `AudioService` contract (peaks cached per resolution).
//! - [`ScriptLibrary`]: Automation 4 script directory loaded for the
//!   UI's macro manager (entries, non-fatal errors, execution and
//!   `aegisub.log` messages).
//!
//! The UI must not call `frame_at` from the repaint loop without limits;
//! with [`VideoWorker`] the cost of decoding and drawing subtitles stays off
//! the UI thread.

mod analysis;
mod automation;
mod engine;
mod project;
mod scripts;
mod session;
mod worker;

pub use analysis::{AppAudioAnalysis, ANALYSIS_SAMPLE_RATE};
pub use automation::{AutomationQueue, RunOutcome, RunRequest, RunResult};
pub use engine::PlaybackEngine;
pub use project::{read_draft, write_draft, AutoSavePolicy, AutoSaver, FileProjectStore, ProjectFile};
pub use scripts::{Script, ScriptLibrary};
pub use snapcue_render::{FontProvider, RenderOptions};
pub use session::{slice_audio, PlaybackSession};
pub use worker::{VideoWorker, DEFAULT_PREFETCH_FRAMES};
