//! "Voice" panel: local transcription of the video audio with whisper.cpp.
//!
//! The panel does not touch the core: it draws its state and returns [`VoiceAction`] so
//! the window runs the transcription (with the audio it passes) and the
//! insertion of segments into the document.
//!
//! The work runs on its own thread (`snapcue-voice`) that splits the audio
//! into 30 s chunks with cuts at silences (see `snapcue_ai::speech`) and
//! transcribes chunk by chunk. Each finished chunk reaches the panel as
//! [`VoiceEvent::Segments`], so the list fills up while it works; the
//! progress is the fraction of processed audio, delivered as
//! [`VoiceEvent::Progress`] (monotonic). Cancelling uses the job's [`Cancellation`]:
//! it is checked between chunks and passed to whisper.cpp (cooperative
//! abort inside the inference).
//!
//! The thread loads the engine when the model or the VAD changes and reuses it. Messages
//! carry identity (id + context) so that answers from another document or from a
//! job already replaced can be discarded.

use crate::theme;
use crate::widgets;
use crate::{t, tf};
use eframe::egui;
use egui_phosphor::regular as icon;
use snapcue_ai::speech::{
    transcribe_chunked_streaming, LanguageCode, SpeechEngine, SpeechOptions, SpeechSegment,
    VadOptions as ChunkVad, WhisperSpeech, whisper_speech::WHISPER_CHUNK,
};
use snapcue_ai::whisper::{TranscribeOptions, VadOptions as WhisperVad, WhisperSegment};
use snapcue_contracts::{Cancellation, Error as ContractError};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};

/// Stage shown while the model loads (the panel displays it as is).
const STAGE_LOADING: &str = "Cargando modelo…";
/// Stage of the transcription after the model has loaded.
const STAGE_TRANSCRIBING: &str = "Transcribiendo…";

/// Which part of the audio is transcribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceRangeMode {
    /// All the audio of the video.
    #[default]
    Whole,
    /// From the current position of the video to the end.
    FromCurrent,
    /// From the start of the earliest selected line to the end of the latest one.
    Selection,
    /// Between two times typed by the user (an empty end means the end of the audio).
    Custom,
}

/// The audio range chosen in the panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VoiceRange {
    pub mode: VoiceRangeMode,
    /// Start and end of [`VoiceRangeMode::Custom`], as typed (`h:mm:ss.cc`, `mm:ss` or seconds).
    pub custom_start: String,
    pub custom_end: String,
}

/// Turns a typed time into milliseconds: `h:mm:ss.cc`, `mm:ss`, `mm:ss.cc` or plain seconds (`83.5`).
fn parse_range_time(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut seconds = 0.0_f64;
    for part in text.split(':') {
        let value: f64 = part.trim().replace(',', ".").parse().ok()?;
        if value < 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    Some((seconds * 1000.0).round() as i64)
}

impl VoiceRange {
    /// `(start_ms, end_ms)` of the audio to transcribe, inside `0..total_ms`.
    /// `position_ms` is the current position of the video and `selection` the span of the selected lines.
    pub fn resolve(&self, position_ms: i64, selection: Option<(i64, i64)>, total_ms: i64) -> Result<(i64, i64), String> {
        let (start, end) = match self.mode {
            VoiceRangeMode::Whole => (0, total_ms),
            VoiceRangeMode::FromCurrent => (position_ms.max(0), total_ms),
            VoiceRangeMode::Selection => selection.ok_or_else(|| t!("voz: selecciona líneas en la tabla para usar su rango").to_owned())?,
            VoiceRangeMode::Custom => {
                let start = if self.custom_start.trim().is_empty() {
                    0
                } else {
                    parse_range_time(&self.custom_start).ok_or_else(|| t!("voz: el inicio del rango no es un tiempo válido").to_owned())?
                };
                let end = if self.custom_end.trim().is_empty() {
                    total_ms
                } else {
                    parse_range_time(&self.custom_end).ok_or_else(|| t!("voz: el fin del rango no es un tiempo válido").to_owned())?
                };
                (start, end)
            }
        };
        let start = start.clamp(0, total_ms);
        let end = end.clamp(0, total_ms);
        if end <= start {
            return Err(match self.mode {
                VoiceRangeMode::FromCurrent => t!("voz: no queda audio desde la posición actual").to_owned(),
                _ => t!("voz: el rango no contiene audio").to_owned(),
            });
        }
        Ok((start, end))
    }
}

/// Actions that the panel delegates to the window.
#[derive(Debug, Clone)]
pub enum VoiceAction {
    /// Transcribe the audio of the open video.
    Transcribe {
        /// Chosen Whisper model (path to the `ggml-*.bin`); empty when sherpa-onnx is used.
        model: PathBuf,
        /// sherpa-onnx model to run (`id` from the catalog); `None` = whisper.cpp.
        sherpa: Option<&'static str>,
        /// Language (`None` = automatic detection).
        language: Option<String>,
        /// Translate to English instead of transcribing.
        translate: bool,
        /// Part of the audio to transcribe.
        range: VoiceRange,
        /// Optional context text for the decoder.
        initial_prompt: Option<String>,
        /// Detect speech (VAD) and discard silences before transcribing.
        vad: bool,
    },
    /// Insert the segments marked as document lines.
    Insert {
        segments: Vec<WhisperSegment>,
        /// Adjust the times to the start point of the transcribed audio.
        offset_ms: i64,
    },
    /// Cancel the job in progress.
    Cancel,
    /// Download a model (`tiny`/`base`/`small`) or the Silero VAD (`vad`).
    DownloadModel(&'static str),
    /// Cancel the model download in progress.
    CancelDownload,
}

/// Key of the engine loaded on the thread: a change of model, threads or VAD
/// forces loading another one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EngineKey {
    model: PathBuf,
    /// Threads requested (`0` = automatic).
    threads: usize,
    /// whisper.cpp Silero VAD enabled.
    silero: bool,
    /// sherpa-onnx model (`id` from the catalog); `None` = whisper.cpp with `model`.
    sherpa: Option<&'static str>,
}

/// Creates and loads the engine of a key (called on the voice thread).
type EngineFactory =
    Box<dyn FnMut(&EngineKey) -> Result<Box<dyn SpeechEngine>, String> + Send>;

/// Job sent to the voice thread.
struct VoiceJob {
    id: u64,
    context: u64,
    key: EngineKey,
    /// Contract options (language, context, chunking).
    options: SpeechOptions,
    samples: Arc<Vec<f32>>,
    cancel: Cancellation,
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq)]
enum JobOutcome {
    Completed,
    Cancelled,
    Failed(String),
}

/// Messages from the voice thread to the panel; each one carries the job's id and context.
#[derive(Debug)]
enum VoiceEvent {
    /// New stage ("Loading model…", "Transcribing…").
    Stage {
        job: u64,
        context: u64,
        stage: &'static str,
    },
    /// Fraction of processed audio (0..1), non-decreasing within the job.
    Progress {
        job: u64,
        context: u64,
        fraction: f32,
    },
    /// Segments of a chunk that has just finished (times of the sent audio).
    Segments {
        job: u64,
        context: u64,
        segments: Vec<WhisperSegment>,
        language: Option<String>,
    },
    /// End of the job.
    Finished {
        job: u64,
        context: u64,
        elapsed_ms: u128,
        outcome: JobOutcome,
    },
}

impl VoiceEvent {
    /// Identity of the job the message belongs to: (id, context).
    fn ids(&self) -> (u64, u64) {
        match self {
            Self::Stage { job, context, .. }
            | Self::Progress { job, context, .. }
            | Self::Segments { job, context, .. }
            | Self::Finished { job, context, .. } => (*job, *context),
        }
    }
}

/// Panel state and channel with the transcription thread.
pub struct VoicePanel {
    open: bool,
    jobs: mpsc::Sender<VoiceJob>,
    events: mpsc::Receiver<VoiceEvent>,
    models: Vec<PathBuf>,
    model_choice: usize,
    language: String,
    translate: bool,
    range: VoiceRange,
    /// Current position of the video and span of the selected lines, handed over by the window.
    position_ms: i64,
    selection_span: Option<(i64, i64)>,
    initial_prompt: String,
    vad_enabled: bool,
    /// Recognition mode chosen (the window saves it in the preferences).
    selection: snapcue_ai::models::voice_modes::VoiceSelection,
    selection_changed: bool,
    ram_mb: u64,
    /// Catalog model whose file was last preselected.
    last_run: &'static str,
    /// Download of a model in progress (managed by the window).
    downloading: bool,
    /// Model being downloaded and its progress (`None` while connecting).
    download_progress: Option<(String, Option<crate::model_download::Progress>)>,
    /// Last download error, visible in the panel until the next attempt.
    download_error: Option<String>,
    segments: Vec<WhisperSegment>,
    selected: Vec<bool>,
    pub(crate) checks: crate::subtext::Checks,
    language_detected: Option<String>,
    elapsed_ms: Option<u128>,
    audio_seconds: Option<f64>,
    offset_ms: i64,
    busy: bool,
    /// Stage of the job in progress ("Loading model…", "Transcribing…").
    stage: Option<&'static str>,
    /// Fraction of processed audio (0..1) of the job in progress.
    progress_fraction: f32,
    /// Start of the job (includes loading the model).
    started: Option<Instant>,
    /// Start of the transcription (after loading the model); base of the ETA.
    transcribing_since: Option<Instant>,
    /// Non-critical notice (cancellation keeping the segments).
    notice: Option<String>,
    cancel: Option<Cancellation>,
    error: Option<String>,
    dll_available: bool,
    next_job: u64,
    current_job: u64,
    context: u64,
}

impl Default for VoicePanel {
    fn default() -> Self {
        Self::new()
    }
}

impl VoicePanel {
    /// Creates the panel and the `snapcue-voice` thread with whisper.cpp engines.
    pub fn new() -> Self {
        let models = snapcue_ai::whisper::discover_model_dir()
            .map(|dir| snapcue_ai::whisper::list_models(&dir))
            .unwrap_or_default();
        Self::with_factory(whisper_factory(), models)
    }

    /// Panel with a voice thread that creates its engines with `factory` (tests
    /// use a simulated engine; the application uses whisper.cpp).
    fn with_factory(factory: EngineFactory, models: Vec<PathBuf>) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<VoiceJob>();
        let (event_tx, event_rx) = mpsc::channel::<VoiceEvent>();
        std::thread::Builder::new()
            .name("snapcue-voice".to_owned())
            .spawn(move || worker(job_rx, event_tx, factory))
            .expect("voice thread");
        Self {
            open: false,
            jobs: job_tx,
            events: event_rx,
            models,
            model_choice: 0,
            language: String::new(),
            translate: false,
            range: VoiceRange::default(),
            position_ms: 0,
            selection_span: None,
            initial_prompt: String::new(),
            vad_enabled: true,
            selection: Default::default(),
            selection_changed: false,
            ram_mb: snapcue_platform::sysmem::total_ram_mb().unwrap_or(8 * 1024),
            last_run: "",
            downloading: false,
            download_progress: None,
            download_error: None,
            segments: Vec::new(),
            selected: Vec::new(),
            checks: Default::default(),
            language_detected: None,
            elapsed_ms: None,
            audio_seconds: None,
            offset_ms: 0,
            busy: false,
            stage: None,
            progress_fraction: 0.0,
            started: None,
            transcribing_since: None,
            notice: None,
            cancel: None,
            error: None,
            dll_available: snapcue_ai::whisper::discover_whisper_dll().is_some(),
            next_job: 0,
            current_job: 0,
            context: 0,
        }
    }

    pub fn vad_enabled(&self) -> bool {
        self.vad_enabled
    }

    pub fn set_downloading(&mut self, downloading: bool) {
        self.downloading = downloading;
    }

    pub fn set_download_progress(&mut self, progress: Option<(String, Option<crate::model_download::Progress>)>) {
        self.download_progress = progress;
    }

    pub fn set_download_error(&mut self, error: Option<String>) {
        self.download_error = error;
    }

    /// Sets the mode saved in the preferences.
    pub fn set_selection(&mut self, selection: snapcue_ai::models::voice_modes::VoiceSelection) {
        if selection != self.selection {
            self.selection = selection;
            self.last_run = "";
        }
    }

    /// The window tells the panel where the video is and which time span the selected lines cover.
    pub fn set_range_context(&mut self, position_ms: i64, selection_span: Option<(i64, i64)>) {
        self.position_ms = position_ms;
        self.selection_span = selection_span;
    }

    /// Choice of the audio to transcribe: all of it, from the current position, the selected lines or a typed range.
    fn range_ui(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let hint = |ui: &mut egui::Ui, text: String| {
            ui.label(egui::RichText::new(text).size(12.0).color(tokens.text_weak));
        };
        widgets::form_row(ui, t!("Audio a transcribir"), |ui| {
            ui.vertical(|ui| {
                ui.radio_value(&mut self.range.mode, VoiceRangeMode::Whole, t!("Todo el vídeo"));
                ui.radio_value(&mut self.range.mode, VoiceRangeMode::FromCurrent, t!("Desde la posición actual hasta el final"));
                if self.range.mode == VoiceRangeMode::FromCurrent {
                    hint(ui, tf!("Empieza en {time}", time = snapcue_contracts::Time::from_ms(self.position_ms).ass()));
                }
                ui.radio_value(&mut self.range.mode, VoiceRangeMode::Selection, t!("Las líneas seleccionadas"));
                if self.range.mode == VoiceRangeMode::Selection {
                    match self.selection_span {
                        Some((start, end)) => hint(
                            ui,
                            tf!(
                                "De {start} a {end}",
                                start = snapcue_contracts::Time::from_ms(start).ass(),
                                end = snapcue_contracts::Time::from_ms(end).ass()
                            ),
                        ),
                        None => hint(ui, t!("Selecciona líneas en la tabla: se transcribe el tramo que cubren").to_owned()),
                    }
                }
                ui.radio_value(&mut self.range.mode, VoiceRangeMode::Custom, t!("Un rango concreto"));
                if self.range.mode == VoiceRangeMode::Custom {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t!("Desde"));
                        ui.add(egui::TextEdit::singleline(&mut self.range.custom_start).desired_width(86.0).hint_text("0:00:00.00"));
                        if ui.small_button(t!("Ahora")).on_hover_text(t!("Usar la posición actual del vídeo")).clicked() {
                            self.range.custom_start = snapcue_contracts::Time::from_ms(self.position_ms).ass();
                        }
                        ui.label(t!("hasta"));
                        ui.add(egui::TextEdit::singleline(&mut self.range.custom_end).desired_width(86.0).hint_text(t!("el final")));
                        if ui.small_button(t!("Ahora")).on_hover_text(t!("Usar la posición actual del vídeo")).clicked() {
                            self.range.custom_end = snapcue_contracts::Time::from_ms(self.position_ms).ass();
                        }
                    });
                }
            });
        });
    }

    /// New selection if the user changed it since the last call.
    pub fn take_selection_change(&mut self) -> Option<snapcue_ai::models::voice_modes::VoiceSelection> {
        std::mem::take(&mut self.selection_changed).then(|| self.selection.clone())
    }

    pub fn set_vad_enabled(&mut self, enabled: bool) {
        self.vad_enabled = enabled;
    }

    /// Model download buttons (the script verifies the SHA-256 when downloading).
    fn download_buttons(&self, ui: &mut egui::Ui, actions: &mut Vec<VoiceAction>) {
        let tokens = theme::current(ui.ctx());
        // Stacked, centered buttons, all the same width: the recommended one stands out by color.
        ui.vertical_centered(|ui| {
            for (key, label) in [
                ("base", t!("base · 142 MiB (recomendado)")),
                ("small", t!("small · 466 MiB (más preciso)")),
                ("vad", "VAD Silero · 1 MiB"),
            ] {
                let recommended = key == "base";
                let text = egui::RichText::new(format!("{}  {label}", icon::DOWNLOAD_SIMPLE));
                let size = egui::vec2(270.0_f32.min(ui.available_width()), 30.0);
                let button = if recommended {
                    egui::Button::new(text.strong().color(tokens.on_accent))
                        .fill(tokens.accent)
                        .min_size(size)
                } else {
                    egui::Button::new(text).min_size(size)
                };
                if ui
                    .add_enabled(!self.downloading, button)
                    .on_hover_text(t!("Descarga el archivo desde Hugging Face y comprueba su SHA-256"))
                    .clicked()
                {
                    actions.push(VoiceAction::DownloadModel(key));
                }
            }
        });
    }

    /// Progress of the ongoing download, its cancellation and the last error (below the model cards).
    fn download_status(&self, ui: &mut egui::Ui, actions: &mut Vec<VoiceAction>) {
        let tokens = theme::current(ui.ctx());
        if self.downloading {
            ui.add_space(6.0);
            let (name, progress) = self.download_progress.clone().unwrap_or_default();
            match progress {
                Some(p) => {
                    let mut text = format!("{name} · {}", crate::model_download::human_bytes(p.downloaded));
                    if let Some(total) = p.total {
                        text.push_str(&format!(" {}", tf!("de {total}", total = crate::model_download::human_bytes(total))));
                    }
                    if p.bytes_per_second > 1.0 {
                        text.push_str(&format!(" · {}/s", crate::model_download::human_bytes(p.bytes_per_second as u64)));
                    }
                    if let Some(eta) = p.eta_seconds() {
                        let eta_text = if eta >= 60 { tf!("{m} min {s} s", m = eta / 60, s = eta % 60) } else { tf!("{s} s", s = eta) };
                        text.push_str(&format!(" · {}", tf!("faltan {eta}", eta = eta_text)));
                    }
                    ui.add(egui::ProgressBar::new(p.fraction().unwrap_or(0.0)).desired_width(270.0_f32.min(ui.available_width())).text(text));
                }
                None => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new(tf!("Conectando para descargar «{name}»…", name = name)).color(tokens.text_weak));
                    });
                }
            }
            if ui.button(format!("{}  {}", icon::X, t!("Cancelar descarga"))).clicked() {
                actions.push(VoiceAction::CancelDownload);
            }
        }
        if let Some(error) = &self.download_error {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(format!("{}  {error}", icon::WARNING)).size(12.0).color(tokens.error));
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.reload_models();
        }
    }

    /// Re-reads the available models (and the DLL).
    pub fn reload_models(&mut self) {
        self.models = snapcue_ai::whisper::discover_model_dir()
            .map(|dir| snapcue_ai::whisper::list_models(&dir))
            .unwrap_or_default();
        self.model_choice = self.model_choice.min(self.models.len().saturating_sub(1));
        self.dll_available = snapcue_ai::whisper::discover_whisper_dll().is_some();
    }

    /// Sets the project context: results in flight are discarded.
    pub fn set_context(&mut self, context: u64) {
        if context == self.context {
            return;
        }
        self.context = context;
        self.current_job = 0;
        self.busy = false;
        self.cancel = None;
        self.error = None;
        self.notice = None;
        self.stage = None;
        self.started = None;
        self.transcribing_since = None;
        self.segments.clear();
        self.selected.clear();
        self.language_detected = None;
        self.elapsed_ms = None;
        self.audio_seconds = None;
        self.progress_fraction = 0.0;
    }

    /// Queues a transcription with the audio already in mono 16 kHz.
    pub fn submit(
        &mut self,
        model: PathBuf,
        samples: Vec<f32>,
        options: TranscribeOptions,
        offset_ms: i64,
    ) {
        let key = EngineKey { model, threads: options.n_threads, silero: options.vad.is_enabled(), sherpa: None };
        self.submit_key(key, samples, options, offset_ms);
    }

    /// Transcribes with a sherpa-onnx model (`id` from the voice catalog).
    pub fn submit_sherpa(&mut self, model_id: &'static str, samples: Vec<f32>, options: TranscribeOptions, offset_ms: i64) {
        let key = EngineKey { model: PathBuf::new(), threads: options.n_threads, silero: false, sherpa: Some(model_id) };
        self.submit_key(key, samples, options, offset_ms);
    }

    fn submit_key(&mut self, key: EngineKey, samples: Vec<f32>, options: TranscribeOptions, offset_ms: i64) {
        if key.sherpa.is_none() && self.models.is_empty() {
            self.error = Some(
                t!("no hay modelos de voz: descárguelos con scripts/fetch-whisper-model.ps1")
                    .to_owned(),
            );
            self.open = true;
            return;
        }
        if self.busy {
            self.error = Some(t!("ya hay una transcripción en curso").to_owned());
            return;
        }
        let seconds = samples.len() as f64 / snapcue_ai::whisper::SAMPLE_RATE as f64;
        self.open = true;
        self.error = None;
        self.notice = None;
        self.segments.clear();
        self.selected.clear();
        self.language_detected = None;
        self.elapsed_ms = None;
        self.audio_seconds = Some(seconds);
        self.offset_ms = offset_ms;
        self.stage = Some(STAGE_LOADING);
        self.progress_fraction = 0.0;
        self.started = Some(Instant::now());
        self.transcribing_since = None;
        self.busy = true;
        self.next_job += 1;
        self.current_job = self.next_job;
        let cancel = Cancellation::default();
        self.cancel = Some(cancel.clone());
        let job = VoiceJob {
            id: self.current_job,
            context: self.context,
            key,
            options: speech_options(&options),
            samples: Arc::new(samples),
            cancel,
        };
        if self.jobs.send(job).is_err() {
            self.busy = false;
            self.cancel = None;
            self.stage = None;
            self.error = Some(t!("el hilo de voz terminó").to_owned());
        }
    }

    /// Is a transcription running?
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Progress (0-100) of the transcription: fraction of processed audio.
    pub fn progress_percent(&self) -> i32 {
        ((self.progress_fraction * 100.0).floor() as i32).clamp(0, 100)
    }

    /// Stage of the job in progress ("Loading model…", "Transcribing…").
    pub fn stage(&self) -> Option<&'static str> {
        self.stage
    }

    /// Seconds of audio already processed in the job in progress.
    pub fn processed_seconds(&self) -> f64 {
        self.progress_fraction as f64 * self.audio_seconds.unwrap_or(0.0)
    }

    /// Estimated time left (based on the transcription pace), if there is already
    /// some progress to measure.
    pub fn eta_seconds(&self) -> Option<f64> {
        let since = self.transcribing_since?;
        let fraction = self.progress_fraction as f64;
        if fraction <= 0.0 {
            return None;
        }
        Some(since.elapsed().as_secs_f64() * (1.0 - fraction) / fraction)
    }

    /// Non-critical notice of the last job (e.g. cancellation).
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Segments obtained by the last transcription.
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Segments received from the job in progress or the last finished one.
    pub fn segments(&self) -> &[WhisperSegment] {
        &self.segments
    }

    /// Last error of the panel, if any.
    pub fn last_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Cancels the job in progress (cooperative abort in whisper.cpp).
    pub fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
            self.notice = Some(t!("Cancelando…").to_owned());
        }
    }

    /// Collects messages from the thread; call once per UI frame.
    pub fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            let (job, context) = event.ids();
            if job != self.current_job || context != self.context {
                continue;
            }
            match event {
                VoiceEvent::Stage { stage, .. } => {
                    self.stage = Some(stage);
                    if stage == STAGE_TRANSCRIBING {
                        self.transcribing_since = Some(Instant::now());
                    }
                }
                VoiceEvent::Progress { fraction, .. } => {
                    self.progress_fraction = fraction.clamp(0.0, 1.0);
                }
                VoiceEvent::Segments {
                    segments, language, ..
                } => {
                    if self.language_detected.is_none() {
                        self.language_detected = language;
                    }
                    self.selected.extend(std::iter::repeat_n(true, segments.len()));
                    self.segments.extend(segments);
                }
                VoiceEvent::Finished {
                    elapsed_ms,
                    outcome,
                    ..
                } => {
                    self.current_job = 0;
                    self.busy = false;
                    self.cancel = None;
                    self.stage = None;
                    self.transcribing_since = None;
                    self.elapsed_ms = Some(elapsed_ms);
                    match outcome {
                        JobOutcome::Completed => {
                            self.progress_fraction = 1.0;
                            self.notice = None;
                            self.error = None;
                        }
                        JobOutcome::Cancelled => {
                            self.notice = Some(tf!(
                                "Transcripción cancelada: se conservan {n} segmento(s) ya transcritos",
                                n = self.segments.len()
                            ));
                            self.error = None;
                        }
                        // Segments received before the failure remain valid.
                        JobOutcome::Failed(message) => {
                            self.notice = None;
                            self.error = Some(message);
                        }
                    }
                }
            }
        }
    }

    /// Selected texts (to insert).
    pub fn selected_segments(&self) -> Vec<WhisperSegment> {
        self.segments
            .iter()
            .zip(&self.selected)
            .filter(|(_, selected)| **selected)
            .map(|(segment, _)| segment.clone())
            .collect()
    }

    /// Shows an error in the panel and opens it.
    pub fn set_error(&mut self, message: String) {
        self.error = Some(message);
        self.open = true;
    }

    /// Job status line: stage, processed audio, time and ETA.
    fn progress_details(&self) -> String {
        let total = self.audio_seconds.unwrap_or(0.0);
        let elapsed = self.started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
        let remaining = match self.eta_seconds() {
            // With very little progress the estimate is just noise, so wait a little.
            Some(eta) if elapsed >= 2.0 => tf!("faltan ~{time}", time = format_duration(eta)),
            _ => t!("calculando el tiempo restante…").to_owned(),
        };
        tf!(
            "{stage} · {done:.0} s de {total:.0} s de audio · {elapsed} transcurridos · {remaining}",
            stage = crate::i18n::tr(self.stage.unwrap_or(STAGE_LOADING)),
            done = self.processed_seconds(),
            total = total,
            elapsed = format_duration(elapsed),
            remaining = remaining,
        )
    }

    /// Draws the panel; returns the requested actions.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<VoiceAction> {
        let mut actions = Vec::new();
        if self.busy {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(150));
        }
        let tokens = theme::current(ui.ctx());
        let run = crate::voice_modes_ui::resolve(&self.selection, self.language.trim(), self.audio_seconds.unwrap_or(0.0), self.ram_mb).run;
        let sherpa: Option<&'static str> = matches!(run.runtime, snapcue_ai::models::voice_modes::Runtime::Sherpa(_)).then_some(run.id);
        // --- Engine ---
        ui.horizontal_wrapped(|ui| {
            if sherpa.is_some() {
                widgets::badge(ui, t!("Motor sherpa-onnx"), tokens.info);
            } else if !self.dll_available {
                widgets::badge(ui, t!("whisper.dll no encontrada"), tokens.warning);
                ui.label(
                    egui::RichText::new("scripts/build-whisper-mingw.ps1")
                        .monospace()
                        .size(12.0)
                        .color(tokens.text_weak),
                );
            } else {
                widgets::badge(ui, t!("Motor whisper.cpp"), tokens.info);
            }
            if ui
                .small_button(format!("{}  {}", icon::ARROWS_CLOCKWISE, t!("Recargar modelos")))
                .on_hover_text(t!("Vuelve a buscar modelos ggml-*.bin"))
                .clicked()
            {
                self.reload_models();
            }
        });
        // --- Recognition mode (Supreme / Intermediate / Fast) ---
        let outcome = crate::voice_modes_ui::modes_ui(
            ui,
            &mut self.selection,
            self.language.trim(),
            self.audio_seconds.unwrap_or(0.0),
            self.ram_mb,
            self.downloading,
        );
        if outcome.changed {
            self.selection_changed = true;
            self.last_run = "";
        }
        if let Some(key) = outcome.download {
            actions.push(VoiceAction::DownloadModel(key));
        }
        self.download_status(ui, &mut actions);
        // The Whisper file of the model that runs is preselected when the mode or the model changes.
        let resolved = crate::voice_modes_ui::resolve(&self.selection, self.language.trim(), self.audio_seconds.unwrap_or(0.0), self.ram_mb);
        if self.last_run != resolved.run.id {
            self.last_run = resolved.run.id;
            if let Some(file) = resolved.run.file_name {
                if let Some(index) = self.models.iter().position(|p| p.file_name().is_some_and(|n| n == file)) {
                    self.model_choice = index;
                }
            }
        }
        if sherpa.is_none() && self.models.is_empty() {
            widgets::empty_state(
                ui,
                icon::MICROPHONE,
                t!("Sin modelos de voz"),
                t!("Descarga un modelo de Whisper para empezar a transcribir."),
            );
            self.download_buttons(ui, &mut actions);
            return actions;
        }

        // --- Settings ---
        widgets::section_header(ui, t!("Transcripción"));
        widgets::card(ui, |ui| {
            if sherpa.is_none() {
            widgets::form_row(ui, t!("Archivo"), |ui| {
                let current = self
                    .models
                    .get(self.model_choice)
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "—".to_owned());
                egui::ComboBox::from_id_salt("voice_model")
                    .selected_text(current)
                    .width((ui.available_width() - 28.0).clamp(80.0, 200.0))
                    .show_ui(ui, |ui| {
                        for (index, path) in self.models.iter().enumerate() {
                            let label = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            ui.selectable_value(&mut self.model_choice, index, label);
                        }
                    });
            });
            if let Some(path)=self.models.get(self.model_choice) {
                ui.menu_button(t!("Archivo de Whisper"),|ui| crate::voice_modes_ui::whisper_details(ui,path));
            }
            }
            widgets::form_row(ui, t!("Idioma"), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.language)
                        .desired_width(64.0)
                        .hint_text("auto"),
                )
                .on_hover_text(t!("Código ISO («es», «en»…) o vacío para detectar solo"));
                if sherpa.is_none() {
                    ui.checkbox(&mut self.translate, t!("Traducir al inglés"));
                }
            });
            if sherpa.is_none() {
                widgets::form_row(ui, t!("Contexto"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.initial_prompt)
                            .desired_width(ui.available_width())
                            .hint_text(t!("nombres propios, términos fijos…")),
                    );
                });
            }
            self.range_ui(ui);
            ui.checkbox(&mut self.vad_enabled, t!("Detectar voz (VAD) y saltar silencios"))
                .on_hover_text(t!("Evita alucinaciones en los silencios y acelera la transcripción"));
            if self.vad_enabled && sherpa.is_none() {
                let silero = snapcue_ai::whisper::discover_vad_model().is_some();
                let (text, color) = if silero {
                    (t!("VAD Silero (modelo encontrado)"), tokens.success)
                } else {
                    (
                        t!("Sin modelo Silero: se usará el VAD por energía. Descárgalo con scripts\\fetch-whisper-model.ps1 -Vad"),
                        tokens.text_weak,
                    )
                };
                ui.label(egui::RichText::new(text).size(12.0).color(color));
            }
            ui.add_space(theme::space::SM);
            ui.horizontal_wrapped(|ui| {
                let ready = !self.busy && (sherpa.is_some() || self.dll_available);
                let button = ui.add_enabled(
                    ready,
                    egui::Button::new(
                        egui::RichText::new(format!("{}  {}", icon::MICROPHONE, t!("Transcribir")))
                            .strong()
                            .color(if ready {
                                tokens.on_accent
                            } else {
                                tokens.text_faint
                            }),
                    )
                    .fill(if ready {
                        tokens.accent
                    } else {
                        tokens.surface_high
                    })
                    .min_size(egui::vec2(0.0, 28.0)),
                );
                if button
                    .on_hover_text(t!("Transcribe el audio del vídeo abierto (mono 16 kHz)"))
                    .clicked()
                {
                    let model = self.models.get(self.model_choice).cloned().unwrap_or_default();
                    let language = {
                        let trimmed = self.language.trim().to_owned();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        }
                    };
                    let prompt = {
                        let trimmed = self.initial_prompt.trim().to_owned();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        }
                    };
                    actions.push(VoiceAction::Transcribe {
                        model,
                        sherpa,
                        language,
                        translate: self.translate,
                        range: self.range.clone(),
                        initial_prompt: prompt,
                        vad: self.vad_enabled,
                    });
                }
                if self.busy {
                    ui.spinner();
                    let progress = self.progress_percent();
                    ui.add(
                        egui::ProgressBar::new(progress as f32 / 100.0)
                            .desired_width(150.0)
                            .text(format!("{progress} %")),
                    );
                    if ui.button(format!("{}  {}", icon::STOP, t!("Cancelar"))).clicked() {
                        actions.push(VoiceAction::Cancel);
                    }
                } else if let Some(ms) = self.elapsed_ms {
                    widgets::badge(ui, &format!("{:.1} s", ms as f64 / 1000.0), tokens.success);
                }
            });
            if self.busy {
                ui.label(
                    egui::RichText::new(self.progress_details())
                        .size(12.5)
                        .color(tokens.text_weak),
                );
            }
        });
        widgets::collapsible(ui, "voice-models", icon::DOWNLOAD_SIMPLE, t!("Modelos"), false, |ui| {
            self.download_buttons(ui, &mut actions);
        });
        if let Some(seconds) = self.audio_seconds {
            ui.label(
                egui::RichText::new(tf!(
                    "Audio enviado: {seconds:.1} s desde {from}",
                    seconds = seconds,
                    from = snapcue_contracts::Time::from_ms(self.offset_ms).ass()
                ))
                .size(12.5)
                .color(tokens.text_weak),
            );
        }
        if let Some(language) = &self.language_detected {
            ui.horizontal_wrapped(|ui| {
                widgets::field_label(ui, t!("Idioma detectado"));
                widgets::badge(ui, language, tokens.info);
            });
        }
        if let Some(error) = &self.error {
            egui::Frame::new()
                .fill(widgets::blend(tokens.error, tokens.surface, 0.14))
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    widgets::blend(tokens.error, tokens.surface, 0.5),
                ))
                .corner_radius(tokens.radius)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(format!("{}  {error}", icon::WARNING))
                            .color(tokens.error),
                    );
                });
        }

        if let Some(notice) = &self.notice {
            ui.label(egui::RichText::new(notice.as_str()).size(12.5).color(tokens.text_weak));
        }

        // --- Segments ---
        widgets::section_header(ui, &tf!("Segmentos · {n}", n = self.segments.len()));
        let any_selected = self.selected.iter().any(|selected| *selected);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.segments.is_empty(), egui::Button::new(t!("Todos")))
                .clicked()
            {
                self.selected
                    .iter_mut()
                    .for_each(|selected| *selected = true);
            }
            if ui
                .add_enabled(!self.segments.is_empty(), egui::Button::new(t!("Ninguno")))
                .clicked()
            {
                self.selected
                    .iter_mut()
                    .for_each(|selected| *selected = false);
            }
            if ui
                .add_enabled(
                    any_selected && !self.busy,
                    egui::Button::new(format!("{}  {}", icon::PLUS_CIRCLE, t!("Insertar seleccionados"))),
                )
                .on_hover_text(t!("Inserta los segmentos como líneas (una sola operación de deshacer)"))
                .clicked()
            {
                actions.push(VoiceAction::Insert {
                    segments: self.selected_segments(),
                    offset_ms: self.offset_ms,
                });
            }
        });
        if any_selected && !self.busy {
            ui.collapsing(t!("Previsualizar segmentación por pausas y lectura"), |ui| {
                let proposals = crate::core::review::speech_edits(&self.segments, &self.selected, &self.checks);
                ui.label(tf!("{before} segmentos seleccionados · {after} propuestos",before=self.selected.iter().filter(|s|**s).count(),after=proposals.len()));
                egui::ScrollArea::vertical().id_salt("speech-proposals").max_height(175.).show(ui,|ui|{
                    for s in &proposals {
                        ui.label(format!("{} – {}   {}",s.start.ass(),s.end.ass(),s.text.replace("\\N"," ↵ ")));
                    }
                });
                if ui.button(t!("Insertar propuesta en un paso")).clicked(){
                    actions.push(VoiceAction::Insert{segments:proposals,offset_ms:self.offset_ms});
                }
            });
        }
        if self.segments.is_empty() && !self.busy {
            ui.label(
                egui::RichText::new(t!("Aún no hay segmentos: pulsa «Transcribir»."))
                    .color(tokens.text_weak),
            );
        }
        for (index, segment) in self.segments.iter().enumerate() {
            widgets::card(ui, |ui| {
                ui.push_id(("voice-segment", index), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(selected) = self.selected.get_mut(index) {
                            ui.checkbox(selected, "");
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{} → {}",
                                segment.start.ass(),
                                segment.end.ass()
                            ))
                            .monospace()
                            .size(12.5)
                            .color(tokens.text_weak),
                        );
                        let color = if segment.confidence >= 0.85 {
                            tokens.success
                        } else if segment.confidence >= 0.6 {
                            tokens.warning
                        } else {
                            tokens.error
                        };
                        widgets::badge(ui, &format!("{:.0} %", segment.confidence * 100.0), color);
                    });
                    ui.label(egui::RichText::new(segment.text.trim()).size(14.5));
                });
            });
            ui.add_space(theme::space::XS);
        }
        actions
    }
}

/// Transcription thread: loads the engine when the key changes and handles
/// the jobs in series. Each job ends with a [`VoiceEvent::Finished`].
fn worker(
    jobs: mpsc::Receiver<VoiceJob>,
    events: mpsc::Sender<VoiceEvent>,
    mut factory: EngineFactory,
) {
    let mut loaded: Option<(EngineKey, Box<dyn SpeechEngine>)> = None;
    while let Ok(job) = jobs.recv() {
        let started = Instant::now();
        let outcome = run_job(&mut loaded, &mut factory, &job, &events);
        let finished = VoiceEvent::Finished {
            job: job.id,
            context: job.context,
            elapsed_ms: started.elapsed().as_millis(),
            outcome,
        };
        if events.send(finished).is_err() {
            break;
        }
    }
}

/// Runs a job: loads the engine if needed and transcribes chunk by chunk,
/// emitting stages, progress and segments as it advances.
fn run_job(
    loaded: &mut Option<(EngineKey, Box<dyn SpeechEngine>)>,
    factory: &mut EngineFactory,
    job: &VoiceJob,
    events: &mpsc::Sender<VoiceEvent>,
) -> JobOutcome {
    let (id, context) = (job.id, job.context);
    let send = |event: VoiceEvent| {
        // If the panel is no longer listening, the job still finishes.
        let _ = events.send(event);
    };
    send(VoiceEvent::Stage {
        job: id,
        context,
        stage: STAGE_LOADING,
    });
    if loaded.as_ref().is_none_or(|(key, _)| key != &job.key) {
        *loaded = None;
        match factory(&job.key) {
            Ok(engine) => *loaded = Some((job.key.clone(), engine)),
            Err(message) => return JobOutcome::Failed(message),
        }
    }
    if job.cancel.check().is_err() {
        return JobOutcome::Cancelled;
    }
    let Some((_, engine)) = loaded.as_mut() else {
        return JobOutcome::Failed(t!("el motor de voz no está disponible").to_owned());
    };
    send(VoiceEvent::Stage {
        job: id,
        context,
        stage: STAGE_TRANSCRIBING,
    });

    // Progress is only sent when it rises: the bar never goes backwards.
    let last_fraction = Cell::new(0.0_f32);
    let progress = |fraction: f32| {
        if fraction > last_fraction.get() {
            last_fraction.set(fraction);
            send(VoiceEvent::Progress {
                job: id,
                context,
                fraction,
            });
        }
    };
    let mut on_segments = |segments: &[SpeechSegment]| {
        if segments.is_empty() {
            return;
        }
        let language = segments
            .first()
            .and_then(|segment| segment.language.as_ref())
            .map(LanguageCode::to_string);
        send(VoiceEvent::Segments {
            job: id,
            context,
            segments: segments.iter().map(to_whisper_segment).collect(),
            language,
        });
    };
    match transcribe_chunked_streaming(
        &mut **engine,
        &job.samples,
        &job.options,
        &progress,
        &job.cancel,
        &mut on_segments,
    ) {
        Ok(()) => JobOutcome::Completed,
        Err(ContractError::Cancelled) => JobOutcome::Cancelled,
        Err(error) => JobOutcome::Failed(error.to_string()),
    }
}

/// Panel segment built from the voice-contract segment.
fn to_whisper_segment(segment: &SpeechSegment) -> WhisperSegment {
    WhisperSegment {
        start: segment.start,
        end: segment.end,
        text: segment.text.clone(),
        confidence: segment.confidence.unwrap_or(1.0),
        // The contract does not carry the "no speech" probability.
        no_speech_prob: 0.0,
    }
}

/// Contract options built from the panel's: the chunking uses the
/// 30 s window of whisper.cpp.
fn speech_options(options: &TranscribeOptions) -> SpeechOptions {
    SpeechOptions {
        language: options
            .language
            .as_deref()
            .map(str::trim)
            .filter(|code| !code.is_empty() && !code.eq_ignore_ascii_case("auto"))
            .map(LanguageCode::new),
        translate: options.translate,
        initial_prompt: options.initial_prompt.clone(),
        vad: ChunkVad {
            max_chunk: WHISPER_CHUNK,
            ..ChunkVad::default()
        },
    }
}

/// Engine factory: sherpa-onnx if the key names one of its models; otherwise whisper.cpp with the key's model.
fn whisper_factory() -> EngineFactory {
    Box::new(|key: &EngineKey| {
        if let Some(id) = key.sherpa {
            let mut engine = snapcue_ai::sherpa::SherpaEngine::for_model(id).map_err(|e| e.to_string())?;
            if key.threads > 0 {
                engine = engine.with_threads(key.threads);
            }
            engine.load().map_err(|e| e.to_string())?;
            return Ok(Box::new(engine) as Box<dyn SpeechEngine>);
        }
        let mut engine = WhisperSpeech::new(key.model.clone()).with_threads(key.threads);
        if key.silero {
            engine = engine.with_whisper_vad(WhisperVad::silero());
        }
        engine.load().map_err(|e| e.to_string())?;
        Ok(Box::new(engine) as Box<dyn SpeechEngine>)
    })
}

/// Human-readable duration: "45 s" or "2 min 5 s".
fn format_duration(seconds: f64) -> String {
    let whole = seconds.max(0.0).round() as u64;
    if whole >= 60 {
        tf!("{m} min {s} s", m = whole / 60, s = whole % 60)
    } else {
        tf!("{s} s", s = whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_ai::speech::MockSpeech;
    use snapcue_contracts::Time;
    use std::time::Duration;

    const RATE: usize = 16_000;

    fn range(mode: VoiceRangeMode, start: &str, end: &str) -> VoiceRange {
        VoiceRange { mode, custom_start: start.to_owned(), custom_end: end.to_owned() }
    }

    #[test]
    fn the_audio_range_is_the_whole_video_the_tail_the_selection_or_a_typed_stretch() {
        let total = 600_000; // ten minutes
        let whole = VoiceRange::default();
        assert_eq!(whole.mode, VoiceRangeMode::Whole, "the whole video unless the user narrows it");
        assert_eq!(whole.resolve(90_000, None, total), Ok((0, total)));
        assert_eq!(range(VoiceRangeMode::FromCurrent, "", "").resolve(90_000, None, total), Ok((90_000, total)));
        assert!(range(VoiceRangeMode::FromCurrent, "", "").resolve(total, None, total).is_err(), "nothing left after the end");
        assert_eq!(range(VoiceRangeMode::Selection, "", "").resolve(0, Some((12_000, 48_500)), total), Ok((12_000, 48_500)));
        assert!(range(VoiceRangeMode::Selection, "", "").resolve(0, None, total).is_err(), "no lines selected");
        // Typed: h:mm:ss.cc, mm:ss and plain seconds; an empty end is the end of the audio, an empty start the beginning.
        assert_eq!(range(VoiceRangeMode::Custom, "0:01:00.50", "0:02:00").resolve(0, None, total), Ok((60_500, 120_000)));
        assert_eq!(range(VoiceRangeMode::Custom, "1:30", "").resolve(0, None, total), Ok((90_000, total)));
        assert_eq!(range(VoiceRangeMode::Custom, "", "83.5").resolve(0, None, total), Ok((0, 83_500)));
        // Past the end is clamped; an empty or reversed range is an error, and so is a typo.
        assert_eq!(range(VoiceRangeMode::Custom, "9:00", "99:00").resolve(0, None, total), Ok((540_000, total)));
        assert!(range(VoiceRangeMode::Custom, "2:00", "1:00").resolve(0, None, total).is_err());
        assert!(range(VoiceRangeMode::Custom, "abc", "").resolve(0, None, total).is_err());
        assert!(range(VoiceRangeMode::Custom, "", "-5").resolve(0, None, total).is_err());
    }

    /// Panel with the real thread and a simulated engine; `cost` is the cost per
    /// 2 s segment of the engine.
    fn mock_panel(cost: Duration) -> VoicePanel {
        let factory: EngineFactory = Box::new(move |_key: &EngineKey| {
            let mut engine = MockSpeech::new("mock", &["es"]).with_cost(cost);
            engine.load().map_err(|e| e.to_string())?;
            Ok(Box::new(engine) as Box<dyn SpeechEngine>)
        });
        let mut panel = VoicePanel::with_factory(factory, vec![PathBuf::from("modelo-ggml-tiny.bin")]);
        panel.set_context(1);
        panel
    }

    fn submit_seconds(panel: &mut VoicePanel, seconds: usize) {
        panel.submit(
            PathBuf::from("modelo-ggml-tiny.bin"),
            vec![0.0; seconds * RATE],
            TranscribeOptions::default(),
            0,
        );
    }

    /// Polls the panel until `done` holds or `limit` passes.
    fn wait_until(panel: &mut VoicePanel, limit: Duration, done: impl Fn(&VoicePanel) -> bool) {
        let deadline = Instant::now() + limit;
        loop {
            panel.poll();
            if done(panel) || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn segment(text: &str, start_ms: i64, end_ms: i64) -> WhisperSegment {
        WhisperSegment {
            start: Time::from_ms(start_ms),
            end: Time::from_ms(end_ms),
            text: text.to_owned(),
            confidence: 0.9,
            no_speech_prob: 0.01,
        }
    }

    /// Progress rises without going back, passes through intermediate values and ends at 100.
    #[test]
    fn progress_is_monotonic_and_reaches_the_end() {
        let mut panel = mock_panel(Duration::from_millis(10));
        submit_seconds(&mut panel, 150);
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while panel.is_busy() && Instant::now() < deadline {
            panel.poll();
            seen.push(panel.progress_percent());
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.poll();
        assert!(!panel.is_busy(), "el trabajo no terminó");
        assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]), "progreso decreciente: {seen:?}");
        assert!(seen.iter().any(|p| (1..=99).contains(p)), "sin progreso intermedio: {seen:?}");
        assert_eq!(panel.progress_percent(), 100);
        assert!(panel.last_error().is_none());
    }

    /// Segments arrive while the job is still running, in time order.
    #[test]
    fn segments_arrive_live_before_the_job_ends() {
        let mut panel = mock_panel(Duration::from_millis(10));
        submit_seconds(&mut panel, 150);
        let mut live = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while panel.is_busy() && Instant::now() < deadline {
            panel.poll();
            if panel.is_busy() {
                live = live.max(panel.segment_count());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.poll();
        assert!(live > 0, "ningún segmento llegó antes del final");
        assert!(panel.segment_count() > live, "la lista no creció tras el primer tramo");
        let starts: Vec<i64> = panel.segments.iter().map(|s| s.start.ms()).collect();
        assert!(starts.windows(2).all(|pair| pair[0] < pair[1]), "orden: {starts:?}");
        assert_eq!(panel.selected.len(), panel.segments.len());
    }

    /// Cancelling responds in under 1 s and keeps what was already transcribed.
    #[test]
    fn cancel_responds_within_one_second_and_keeps_received_segments() {
        // 100 ms per 2 s segment: a 30 s chunk takes 1.5 s.
        let mut panel = mock_panel(Duration::from_millis(100));
        submit_seconds(&mut panel, 600);
        wait_until(&mut panel, Duration::from_secs(20), |p| p.segment_count() >= 3);
        assert!(panel.segment_count() >= 3, "no llegaron segmentos antes de cancelar");

        let cancelled_at = Instant::now();
        panel.cancel();
        wait_until(&mut panel, Duration::from_secs(5), |p| !p.is_busy());
        let lag = cancelled_at.elapsed();

        assert!(!panel.is_busy(), "la cancelación no terminó el trabajo");
        assert!(lag < Duration::from_secs(1), "la cancelación tardó {lag:?}");
        assert!(panel.segment_count() >= 3, "se perdieron los segmentos recibidos");
        assert!(panel.notice().is_some_and(|n| n.contains("cancelada")), "{:?}", panel.notice());
        assert!(panel.last_error().is_none());
    }

    /// Messages from a previous context do not reach the panel.
    #[test]
    fn events_from_a_previous_context_are_ignored() {
        let mut panel = mock_panel(Duration::from_millis(5));
        submit_seconds(&mut panel, 60);
        panel.set_context(2);
        assert!(!panel.is_busy(), "el cambio de contexto invalida el trabajo");
        // Lets the old job run to the end: its messages are discarded.
        std::thread::sleep(Duration::from_millis(600));
        panel.poll();
        assert_eq!(panel.segment_count(), 0);
        assert_eq!(panel.progress_percent(), 0);
        assert!(!panel.is_busy());
    }

    /// A failure loading the engine is reported and frees the panel.
    #[test]
    fn load_failure_reports_the_error_and_frees_the_panel() {
        let factory: EngineFactory = Box::new(|_key: &EngineKey| Err("modelo corrupto".to_owned()));
        let mut panel = VoicePanel::with_factory(factory, vec![PathBuf::from("modelo-ggml-tiny.bin")]);
        submit_seconds(&mut panel, 5);
        wait_until(&mut panel, Duration::from_secs(5), |p| !p.is_busy());
        assert!(!panel.is_busy());
        assert_eq!(panel.last_error(), Some("modelo corrupto"));
        assert_eq!(panel.segment_count(), 0);
    }

    /// With a job running, a second submission is rejected with a notice.
    #[test]
    fn second_submit_is_refused_while_busy() {
        let mut panel = mock_panel(Duration::from_millis(50));
        submit_seconds(&mut panel, 60);
        submit_seconds(&mut panel, 5);
        assert!(panel.last_error().is_some_and(|e| e.contains("en curso")));
        panel.cancel();
        wait_until(&mut panel, Duration::from_secs(5), |p| !p.is_busy());
    }

    /// Only the segments marked are inserted.
    #[test]
    fn selected_segments_filters_unchecked() {
        let mut panel = mock_panel(Duration::ZERO);
        panel.segments = vec![
            segment("uno", 0, 1000),
            segment("dos", 1000, 2000),
            segment("tres", 2000, 3000),
        ];
        panel.selected = vec![true, false, true];
        let selected = panel.selected_segments();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].text, "uno");
        assert_eq!(selected[1].text, "tres");
    }

    /// The language is normalized and "auto" keeps automatic detection; the chunking
    /// uses the 30 s window.
    #[test]
    fn speech_options_map_language_and_use_whisper_windows() {
        let mut options = TranscribeOptions {
            language: Some(" ES ".to_owned()),
            ..TranscribeOptions::default()
        };
        let mapped = speech_options(&options);
        assert_eq!(mapped.language.as_ref().map(LanguageCode::as_str), Some("es"));
        assert_eq!(mapped.vad.max_chunk, WHISPER_CHUNK);
        options.language = Some("auto".to_owned());
        assert!(speech_options(&options).language.is_none());
    }
}
