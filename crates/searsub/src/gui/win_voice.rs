//! Part of the main window: voice.

use super::*;
use crate::{t, tf};

impl SearSubApp {
    /// Voice panel: local transcription with whisper.cpp and application to the document.
    pub(super) fn voice_tab(&mut self, ui: &mut egui::Ui) {
        self.voice.poll();
        self.voice.set_selection(self.settings.settings().voice_selection.clone());
        let span = self.core.document().and_then(|document| {
            let selected = &self.core.selection.selected;
            let mut lines = document.lines.iter().filter(|line| selected.contains(&line.id));
            let first = lines.next()?;
            let (start, end) = lines.fold((first.start.ms(), first.end.ms()), |(s, e), line| (s.min(line.start.ms()), e.max(line.end.ms())));
            Some((start, end))
        });
        self.voice.set_range_context(self.core.video_position_ms(), span);
        for action in self.voice.ui(ui) {
            match action {
                VoiceAction::Transcribe {
                    model,
                    sherpa,
                    language,
                    translate,
                    range,
                    initial_prompt,
                    vad,
                } => {
                    let all = match self.core.audio_mono_16k() {
                        Ok(samples) => samples,
                        Err(e) => {
                            self.voice.set_error(format!("{e}"));
                            continue;
                        }
                    };
                    let rate = searsub_ai::whisper::SAMPLE_RATE as i128;
                    let total_ms = (all.len() as i128 * 1000 / rate) as i64;
                    let (offset_ms, end_ms) = match range.resolve(self.core.video_position_ms(), span, total_ms) {
                        Ok(bounds) => bounds,
                        Err(message) => {
                            self.voice.set_error(message);
                            continue;
                        }
                    };
                    let from = ((offset_ms as i128 * rate / 1000) as usize).min(all.len());
                    let to = ((end_ms as i128 * rate / 1000) as usize).clamp(from, all.len());
                    let samples = all[from..to].to_vec();
                    if samples.is_empty() {
                        self.voice.set_error(t!("voz: el rango no contiene audio").to_owned());
                        continue;
                    }
                    let options = searsub_ai::whisper::TranscribeOptions {
                        language,
                        translate,
                        initial_prompt,
                        vad: if vad {
                            searsub_ai::whisper::VadOptions::silero()
                        } else {
                            searsub_ai::whisper::VadOptions::Off
                        },
                        ..Default::default()
                    };
                    match sherpa {
                        Some(id) => self.voice.submit_sherpa(id, samples, options, offset_ms),
                        None => self.voice.submit(model, samples, options, offset_ms),
                    }
                }
                VoiceAction::Insert {
                    segments,
                    offset_ms,
                } => {
                    if self.core.project.is_none() {
                        self.voice
                            .set_error(t!("voz: abre o crea un documento para insertar").to_owned());
                        continue;
                    }
                    let lines: Vec<searsub_contracts::SubtitleLine> = segments
                        .iter()
                        .filter(|segment| !segment.text.trim().is_empty())
                        .map(|segment| searsub_contracts::SubtitleLine {
                            start: Time(segment.start.0 + offset_ms * 1000),
                            end: Time(segment.end.0 + offset_ms * 1000),
                            text: segment.text.trim().to_owned(),
                            ..searsub_contracts::SubtitleLine::default()
                        })
                        .collect();
                    let inserted = self.core.insert_lines(lines);
                    self.core.status = tf!(
                        "Voz: {count} segmento(s) insertados como líneas (deshacer disponible)",
                        count = inserted.len()
                    );
                }
                VoiceAction::DownloadModel(key) => self.start_model_download(key),
                VoiceAction::CancelDownload => self.cancel_model_download(),
                VoiceAction::Cancel => {
                    self.voice.cancel();
                    self.core.status = t!("Voz: cancelando…").to_owned();
                }
            }
        }
        if let Some(selection) = self.voice.take_selection_change() {
            self.settings.settings_mut().voice_selection = selection;
        }
    }
}

impl SearSubApp {
    /// Starts the model download (from the application itself, with progress, resume and verification).
    pub(super) fn start_model_download(&mut self, key: &'static str) {
        if self.voice_download.is_some() {
            return;
        }
        let sherpa = crate::model_download::sherpa_spec(key);
        let Some(spec) = sherpa.clone().or_else(|| crate::model_download::whisper_spec(key)) else {
            self.core.say(StatusKind::Error, tf!("No conozco el modelo «{key}»", key = key));
            return;
        };
        let dir = if sherpa.is_some() { crate::model_download::models_dir() } else { crate::model_download::whisper_dir() };
        let Some(dir) = dir else {
            self.voice.set_download_error(Some(t!("No se encontró la carpeta de datos del usuario (LOCALAPPDATA)").to_owned()));
            return;
        };
        self.voice_download = Some(crate::model_download::start(spec, dir));
        self.voice.set_downloading(true);
        self.voice.set_download_error(None);
        self.voice.set_download_progress(Some((key.to_owned(), None)));
        self.core.say(StatusKind::Info, tf!("Descargando «{key}»…", key = key));
    }

    /// Collects the progress and the result of the download (called once per frame).
    pub(super) fn poll_model_download(&mut self, ctx: &egui::Context) {
        use crate::model_download::DownloadEvent;
        let Some(download) = self.voice_download.as_ref() else {
            return;
        };
        let id = download.id.clone();
        let mut finished = None;
        for event in download.poll() {
            match event {
                DownloadEvent::Progress(progress) => self.voice.set_download_progress(Some((id.clone(), Some(progress)))),
                other => finished = Some(other),
            }
        }
        match finished {
            Some(DownloadEvent::Done(path)) => {
                self.voice_download = None;
                self.voice.set_downloading(false);
                self.voice.set_download_progress(None);
                self.voice.reload_models();
                crate::voice_modes_ui::forget_readiness();
                self.core.say(StatusKind::Success, tf!("Modelo «{id}» descargado y verificado ({path})", id = id, path = path.display()));
            }
            Some(DownloadEvent::Failed(message)) => {
                self.voice_download = None;
                self.voice.set_downloading(false);
                self.voice.set_download_progress(None);
                self.voice.set_download_error(Some(message.clone()));
                self.core.say(StatusKind::Error, tf!("No se pudo descargar «{id}»: {message}", id = id, message = message));
            }
            _ => ctx.request_repaint_after(Duration::from_millis(150)),
        }
    }

    /// Cancels the download in progress (the partial file is kept so it can resume).
    pub(super) fn cancel_model_download(&mut self) {
        if let Some(download) = self.voice_download.as_ref() {
            download.cancel();
        }
    }
}
