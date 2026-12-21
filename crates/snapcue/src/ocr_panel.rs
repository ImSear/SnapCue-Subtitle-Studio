//! SearOCR panel: real OCR (PP-OCRv5 over ONNX Runtime) of a frame of the application
//! or of an image on disk, on its own thread, with the detected boxes drawn over the
//! capture and the conversion of the recognized text into
//! document lines.
//!
//! The panel does not touch the core: it draws and returns [`OcrAction`] so that the
//! window (`gui`) runs the capture, the image dialog and the insertion.

use crate::theme;
use crate::widgets;
use crate::{t, tf};
use eframe::egui;
use egui_phosphor::regular as icon;
use snapcue_ai::cloud::{CloudOutcome, CloudResult};
use snapcue_ai::gemini::FixedTerms;
use snapcue_ai::ocr_engine::{OcrEngine, OcrEngineKind};
use snapcue_ai::ppocr::ColorImage;
use snapcue_contracts::{OcrItem, Time, VideoFrame};
use std::path::Path;

/// Gallery thumbnail size.
const THUMB_W: f32 = 104.0;
const THUMB_H: f32 = 64.0;
use std::sync::mpsc;
use std::time::Instant;

/// Actions that the panel delegates to the window.
#[derive(Debug, Clone)]
pub enum OcrAction {
    /// Analyze the last frame shown.
    CaptureFrame,
    /// Choose an area of the frame by dragging over the video, then analyze it.
    VideoRegion,
    /// Choose an image from disk and analyze it.
    OpenImage,
    /// Capture the desktop and analyze the region the user selects.
    ScreenCapture,
    /// Analyze the image on the clipboard.
    PasteImage,
    /// Re-analyze a capture saved in the gallery.
    LoadCapture(String),
    /// Insert these texts as new lines.
    Insert {
        /// Texts of the selected lines.
        texts: Vec<String>,
        /// Use the capture's time instead of the current position.
        use_capture_time: bool,
        /// Treat the lines as signs (own style and duration until now).
        sign: bool,
        /// Style with which the lines/signs are inserted.
        sign_style: String,
        /// Explicit interval extracted from the OCR timestamps, if enabled.
        override_range: Option<(Time, Time)>,
    },
    /// Save the selected texts to a new ASS/SRT file.
    Export {
        /// Texts of the selected lines.
        texts: Vec<String>,
        /// Use the capture's time instead of the current position.
        use_capture_time: bool,
        /// Export as signs (own style and shared interval).
        sign: bool,
        /// Style of the signs.
        sign_style: String,
        /// Explicit interval extracted from the OCR timestamps, if enabled.
        override_range: Option<(Time, Time)>,
    },
    /// Analyze the current image with Gemini (cloud): Chinese text + translation.
    CloudGemini,
    /// Translate these texts with DeepL (cloud).
    CloudDeepL {
        /// Recognized texts, in the order of the list.
        texts: Vec<String>,
    },
    /// Save a key in the Windows credential store.
    StoreKey {
        /// Service the key belongs to.
        service: CloudService,
        /// Plain-text key (it only travels to the window; it is not logged).
        key: String,
    },
    /// Delete the saved key of a service.
    DeleteKey {
        /// Service whose key is deleted.
        service: CloudService,
    },
}

/// Cloud services the panel can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudService {
    /// Google Gemini (sign analysis).
    Gemini,
    /// DeepL (translation).
    DeepL,
}

/// OCR job: **immutable** image and metadata plus the job's identity
/// (id + project context) to discard old responses.
struct OcrJob {
    engine: OcrEngineKind,
    id: u64,
    context: u64,
    image: ColorImage,
    source: String,
    capture_time: Option<Time>,
}

struct OcrOutcome {
    id: u64,
    context: u64,
    source: String,
    capture_time: Option<Time>,
    result: Result<(Vec<OcrItem>, u128), String>,
}

/// Quick style template in SearOCR (e.g. Default, Sign, Cartel, Pensamiento).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleTemplate {
    pub name: String,
    pub sign: bool,
}

/// Gallery item shown by the panel (label already formatted).
#[derive(Debug, Clone)]
pub struct GalleryItem {
    /// Identifier in the gallery.
    pub id: String,
    /// Visible text (time + source).
    pub label: String,
    /// Episode it belongs to (SearOCR migration), if known.
    pub episode: Option<String>,
    /// Capture with no line or time associated.
    pub orphan: bool,
}

/// Panel state and channel with the inference thread.
pub struct OcrPanel {
    open: bool,
    jobs: mpsc::Sender<OcrJob>,
    outcomes: mpsc::Receiver<OcrOutcome>,
    image: Option<ColorImage>,
    texture: Option<egui::TextureHandle>,
    items: Vec<OcrItem>,
    selected: Vec<bool>,
    busy: bool,
    error: Option<String>,
    source: String,
    elapsed_ms: Option<u128>,
    gallery: Vec<GalleryItem>,
    /// Gallery filter: show only orphan captures.
    orphans_only: bool,
    /// Episode filter in the gallery (empty = all).
    gallery_episode_filter: String,
    zoom: f32,
    capture_time: Option<Time>,
    use_capture_time: bool,
    sign_mode: bool,
    sign_style: String,
    styles: Vec<String>,
    /// Configurable style templates (migrated from SearOCR or created by the user).
    style_templates: Vec<StyleTemplate>,
    new_template_name: String,
    new_template_sign: bool,
    /// Current episode to tag new captures (manual or detected by regex).
    episode: String,
    episode_auto: bool,
    episode_regex: String,
    /// Minimum confidence threshold (0.0..=1.0).
    min_confidence: f32,
    /// Timestamps detected by OCR in the current capture (`find_timestamps`).
    detected_timestamps: Vec<String>,
    /// Use the timestamps detected by OCR as start/end when inserting.
    use_ocr_timestamps: bool,
    /// Next job identifier.
    next_job: u64,
    /// Job whose result will be accepted (0 = none running).
    current_job: u64,
    /// Project context (document/video): results from another
    /// context are discarded.
    context: u64,
    /// Gemini has a key configured.
    cloud_gemini: bool,
    /// DeepL has a key configured.
    cloud_deepl: bool,
    /// Cloud jobs pending or running (status bar).
    cloud_pending: usize,
    /// Last cloud error.
    cloud_error: Option<String>,
    /// Last Gemini result (Chinese text + translation).
    gemini_terms: Option<FixedTerms>,
    /// Gemini job in progress (only its result is applied).
    cloud_gemini_job: Option<u64>,
    /// DeepL job in progress (only its result is applied).
    cloud_deepl_job: Option<u64>,
    /// Key being typed and the service it belongs to.
    key_input: String,
    key_service: Option<CloudService>,
    /// Chosen OCR engine (local PP-OCRv5 or online Google Lens).
    engine_kind: OcrEngineKind,
    awaiting_lens: bool,
    /// Gallery thumbnails (loaded gradually by the window).
    thumbs: std::collections::HashMap<String, egui::TextureHandle>,
}

impl Default for OcrPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl OcrPanel {
    /// Creates the panel and the `snapcue-ocr` thread (loads the engine the first time).
    pub fn new() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<OcrJob>();
        let (outcome_tx, outcome_rx) = mpsc::channel::<OcrOutcome>();
        std::thread::Builder::new()
            .name("snapcue-ocr".to_owned())
            .spawn(move || worker(job_rx, outcome_tx))
            .expect("OCR thread");
        Self::with_channels(job_tx, outcome_rx)
    }

    /// Panel over channels already created (deterministic tests with a
    /// controllable provider: the test inspects the jobs and answers by hand).
    fn with_channels(jobs: mpsc::Sender<OcrJob>, outcomes: mpsc::Receiver<OcrOutcome>) -> Self {
        Self {
            open: false,
            jobs,
            outcomes,
            image: None,
            texture: None,
            items: Vec::new(),
            selected: Vec::new(),
            busy: false,
            error: None,
            source: String::new(),
            elapsed_ms: None,
            gallery: Vec::new(),
            orphans_only: false,
            gallery_episode_filter: String::new(),
            zoom: 1.0,
            capture_time: None,
            use_capture_time: true,
            sign_mode: false,
            sign_style: "Sign".to_owned(),
            styles: Vec::new(),
            style_templates: vec![
                StyleTemplate {
                    name: "Default".to_owned(),
                    sign: false,
                },
                StyleTemplate {
                    name: "Sign".to_owned(),
                    sign: true,
                },
                StyleTemplate {
                    name: "Cartel".to_owned(),
                    sign: true,
                },
                StyleTemplate {
                    name: "Pensamiento".to_owned(),
                    sign: false,
                },
            ],
            new_template_name: String::new(),
            new_template_sign: false,
            episode: String::new(),
            episode_auto: true,
            episode_regex: r"E(\d+)".to_owned(),
            min_confidence: 0.0,
            detected_timestamps: Vec::new(),
            use_ocr_timestamps: false,
            next_job: 0,
            current_job: 0,
            context: 0,
            cloud_gemini: false,
            cloud_deepl: false,
            cloud_pending: 0,
            cloud_error: None,
            gemini_terms: None,
            cloud_gemini_job: None,
            cloud_deepl_job: None,
            key_input: String::new(),
            key_service: None,
            engine_kind: OcrEngineKind::PpOcrV5,
            awaiting_lens: false,
            thumbs: std::collections::HashMap::new(),
        }
    }

    /// Gallery identifiers that do not have a thumbnail yet (the first `limit`).
    pub fn missing_thumbs(&self, limit: usize) -> Vec<String> {
        self.gallery
            .iter()
            .filter(|item| !self.thumbs.contains_key(&item.id))
            .take(limit)
            .map(|item| item.id.clone())
            .collect()
    }

    /// Stores the thumbnail of a capture (reduced to at most `THUMB_H` in height).
    pub fn set_thumb(&mut self, ctx: &egui::Context, id: &str, image: &ColorImage) {
        let pixels = egui::ColorImage::from_rgb(
            [image.width as usize, image.height as usize],
            &image.rgb,
        );
        let texture = ctx.load_texture(format!("ocr-thumb-{id}"), pixels, egui::TextureOptions::LINEAR);
        self.thumbs.insert(id.to_owned(), texture);
    }

    /// Discards the thumbnails of captures that are no longer in the gallery.
    pub fn prune_thumbs(&mut self) {
        let ids: std::collections::HashSet<&str> =
            self.gallery.iter().map(|item| item.id.as_str()).collect();
        self.thumbs.retain(|id, _| ids.contains(id.as_str()));
    }

    /// Current OCR engine.
    pub fn engine_kind(&self) -> OcrEngineKind {
        self.engine_kind
    }

    /// Changes the engine (the thread reloads its own on the next job).
    pub fn set_engine_kind(&mut self, kind: OcrEngineKind) {
        self.engine_kind = kind;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Updates the gallery list shown by the panel.
    pub fn set_gallery(&mut self, items: Vec<GalleryItem>) {
        self.gallery = items;
    }

    /// Indicates which cloud services have a configured key.
    pub fn set_cloud_availability(&mut self, gemini: bool, deepl: bool) {
        self.cloud_gemini = gemini;
        self.cloud_deepl = deepl;
    }

    /// Cloud jobs pending or running (for the status bar).
    pub fn set_cloud_pending(&mut self, pending: usize) {
        self.cloud_pending = pending;
    }

    /// Applies the result of a cloud job of the current context.
    /// Only the result of the job the panel has running is accepted:
    /// this way an old result (another run or a different image) does not
    /// overwrite what the user is looking at.
    pub fn apply_cloud(&mut self, outcome: &CloudOutcome) {
        match &outcome.result {
            Ok(CloudResult::FixedTerms(terms)) => {
                if self.cloud_gemini_job != Some(outcome.id) {
                    return;
                }
                self.cloud_gemini_job = None;
                self.gemini_terms = Some(terms.clone());
                self.cloud_error = None;
            }
            Ok(CloudResult::Translations(translations)) => {
                if self.cloud_deepl_job != Some(outcome.id) {
                    return;
                }
                self.cloud_deepl_job = None;
                let mut translated = 0;
                for (index, translation) in translations.iter().enumerate() {
                    if let (Some(item), Some(text)) = (self.items.get_mut(index), translation) {
                        item.translation = Some(text.clone());
                        translated += 1;
                    }
                }
                self.cloud_error = None;
                if translated == 0 {
                    self.cloud_error = Some(
                        t!("DeepL no cambió ningún texto (ya estaban en español o vacíos)").to_owned(),
                    );
                }
            }
            Err(message) => {
                if self.cloud_gemini_job == Some(outcome.id) {
                    self.cloud_gemini_job = None;
                } else if self.cloud_deepl_job == Some(outcome.id) {
                    self.cloud_deepl_job = None;
                } else {
                    return;
                }
                self.cloud_error = Some(message.clone());
            }
        }
    }

    /// Records the cloud job in progress (or `None` when it ends).
    pub fn set_cloud_job(&mut self, service: CloudService, id: Option<u64>) {
        match service {
            CloudService::Gemini => self.cloud_gemini_job = id,
            CloudService::DeepL => self.cloud_deepl_job = id,
        }
    }

    /// Shows a cloud error (e.g. the request could not be queued).
    pub fn set_cloud_error(&mut self, message: String) {
        self.cloud_error = Some(message);
    }

    /// Image the panel is showing (to send it to Gemini).
    pub fn current_image(&self) -> Option<&ColorImage> {
        self.image.as_ref()
    }

    /// Time of the capture in progress (if the video was open).
    pub fn capture_time(&self) -> Option<Time> {
        self.capture_time
    }

    /// Sets the project context (document/video). If it changes, in-flight
    /// results and the visible ones belong to the previous context:
    /// they are discarded so that OCR from another project is not applied.
    pub fn set_context(&mut self, context: u64) {
        if context == self.context {
            return;
        }
        self.context = context;
        self.current_job = 0;
        self.awaiting_lens = false;
        self.image = None;
        self.busy = false;
        self.error = None;
        self.items.clear();
        self.selected.clear();
        self.source.clear();
        self.capture_time = None;
        self.texture = None;
        self.elapsed_ms = None;
    }

    /// Available styles of the document (for the sign style).
    pub fn set_styles(&mut self, styles: Vec<String>) {
        self.styles = styles;
    }

    /// Imports style templates and the episode regular expression (e.g. when
    /// migrating `~/.ocr_snap/config.json`).
    pub fn apply_migrated_config(
        &mut self,
        styles: &[crate::migrate::DialogueStyle],
        episode_regex: &str,
    ) {
        if !episode_regex.trim().is_empty() {
            self.episode_regex = episode_regex.trim().to_owned();
        }
        for s in styles {
            let name = s.name.trim();
            if name.is_empty() {
                continue;
            }
            let sign = name.eq_ignore_ascii_case("sign")
                || name.eq_ignore_ascii_case("cartel")
                || s.capture_image;
            self.add_style_template(name.to_owned(), sign);
        }
    }

    /// Adds or updates a quick style template.
    pub fn add_style_template(&mut self, name: String, sign: bool) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        if let Some(existing) = self
            .style_templates
            .iter_mut()
            .find(|t| t.name.eq_ignore_ascii_case(&name))
        {
            existing.sign = sign;
        } else {
            self.style_templates.push(StyleTemplate { name, sign });
        }
    }

    /// Configured style templates.
    pub fn style_templates(&self) -> &[StyleTemplate] {
        &self.style_templates
    }

    /// Selects an active template (sets `sign_mode` and `sign_style`).
    pub fn select_style_template(&mut self, template: &StyleTemplate) {
        self.sign_mode = template.sign;
        self.sign_style = template.name.clone();
    }

    /// Current configured episode (if not empty).
    pub fn current_episode(&self) -> Option<String> {
        let trimmed = self.episode.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    /// If `episode_auto` is on, tries to extract the episode from the title or path
    /// with `snapcue_ai::ocr::parse_episode`.
    pub fn update_episode_from_title(&mut self, title: &str) -> Option<String> {
        if !self.episode_auto {
            return self.current_episode();
        }
        if let Some(ep) = snapcue_ai::ocr::parse_episode(title, &self.episode_regex) {
            self.episode = ep.clone();
            Some(ep)
        } else {
            self.current_episode()
        }
    }

    /// Joins into a single `OcrItem` all the lines marked as selected,
    /// in their current order, using `snapcue_ai::ocr::merge_items`.
    pub fn merge_selected(&mut self) -> bool {
        let indices: Vec<usize> = self
            .selected
            .iter()
            .enumerate()
            .filter_map(|(i, sel)| {
                (*sel
                    && self
                        .items
                        .get(i)
                        .is_some_and(|it| it.confidence >= self.min_confidence))
                .then_some(i)
            })
            .collect();
        if indices.len() < 2 {
            return false;
        }
        let Some(merged) = snapcue_ai::ocr::merge_items(&self.items, &indices) else {
            return false;
        };
        let first_idx = indices[0];
        let mut new_items = Vec::with_capacity(self.items.len() - indices.len() + 1);
        let mut new_selected = Vec::with_capacity(new_items.capacity());
        for (i, (item, sel)) in self
            .items
            .iter()
            .cloned()
            .zip(self.selected.iter().copied())
            .enumerate()
        {
            if i == first_idx {
                new_items.push(merged.clone());
                new_selected.push(true);
            } else if !indices.contains(&i) {
                new_items.push(item);
                new_selected.push(sel);
            }
        }
        self.items = new_items;
        self.selected = new_selected;
        true
    }

    /// Time pair extracted from `detected_timestamps` (if there are 1 or 2 valid
    /// timestamps in the capture).
    pub fn detected_time_range(&self) -> Option<(Time, Time)> {
        let first = parse_ocr_timestamp(self.detected_timestamps.first()?)?;
        let second = self
            .detected_timestamps
            .get(1)
            .and_then(|s| parse_ocr_timestamp(s))
            .filter(|end| *end >= first)
            .unwrap_or(Time(first.0 + 2_000_000));
        Some((first, second))
    }

    /// Texts of the lines marked as selected that pass the confidence threshold.
    /// If `use_ocr_timestamps` is on, skips the items that are only timestamps so
    /// that they are not inserted as dialogue.
    fn selected_texts(&self) -> Vec<String> {
        self.items
            .iter()
            .zip(&self.selected)
            .filter(|(item, selected)| **selected && item.confidence >= self.min_confidence)
            .filter(|(item, _)| {
                if self.use_ocr_timestamps && !self.detected_timestamps.is_empty() {
                    let only_ts =
                        snapcue_ai::ocr::find_timestamps(std::slice::from_ref(&item.text));
                    !(only_ts.len() == 1 && item.text.trim().len() <= 14)
                } else {
                    true
                }
            })
            .map(|(item, _)| item.text.clone())
            .collect()
    }

    /// Shows an error in the panel and opens it.
    pub fn set_error(&mut self, message: String) {
        self.error = Some(message);
        self.open = true;
    }

    /// Where the image on the panel came from (empty before the first capture).
    pub fn source_label(&self) -> &str {
        &self.source
    }

    /// Size of the image on the panel, if there is one.
    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.image.as_ref().map(|image| (image.width, image.height))
    }

    /// Queues an image already ready for the engine (the screen picker also uses
    /// it through the window). The job carries its own identifier, context, source
    /// and capture time; the result will only be applied if it is still the current
    /// job of the same context.
    pub fn submit_image(&mut self, image: ColorImage, source: String, capture_time: Option<Time>) {
        self.open = true;
        self.error = None;
        self.items.clear();
        self.selected.clear();
        self.elapsed_ms = None;
        self.texture = None;
        self.zoom = 1.0;
        self.busy = true;
        self.source = source.clone();
        self.capture_time = capture_time;
        self.next_job += 1;
        self.current_job = self.next_job;
        self.awaiting_lens = self.engine_kind == OcrEngineKind::GoogleLens;
        self.image = Some(image);
        if self.awaiting_lens {
            self.busy = false;
        } else {
            self.send_capture(self.engine_kind);
        }
    }

    fn send_capture(&mut self, engine: OcrEngineKind) {
        let Some(image) = self.image.as_ref() else {return};
        self.busy = true;
        self.awaiting_lens = false;
        let job = OcrJob {
            engine,
            id: self.current_job,
            context: self.context,
            image: image.clone(),
            source: self.source.clone(),
            capture_time: self.capture_time,
        };
        if self.jobs.send(job).is_err() {
            self.busy = false;
            self.error = Some(t!("el hilo de OCR terminó").to_owned());
        }
    }

    /// Collects the results from the thread; call once per UI frame.
    /// Only the result of the current job and of the same context is accepted:
    /// an old response (another image or another project) is discarded without
    /// touching what the user is looking at.
    pub fn poll(&mut self) {
        while let Ok(outcome) = self.outcomes.try_recv() {
            if outcome.id != self.current_job || outcome.context != self.context {
                continue;
            }
            self.current_job = 0;
            self.busy = false;
            self.error = None;
            self.source = outcome.source;
            self.capture_time = outcome.capture_time;
            match outcome.result {
                Ok((items, elapsed)) => {
                    let raw_texts: Vec<String> = items.iter().map(|i| i.text.clone()).collect();
                    self.detected_timestamps = snapcue_ai::ocr::find_timestamps(&raw_texts);
                    self.use_ocr_timestamps = !self.detected_timestamps.is_empty();
                    self.selected = vec![true; items.len()];
                    self.items = items;
                    self.elapsed_ms = Some(elapsed);
                }
                Err(message) => {
                    self.items.clear();
                    self.selected.clear();
                    self.detected_timestamps.clear();
                    self.use_ocr_timestamps = false;
                    self.error = Some(message);
                }
            }
        }
    }

    /// Draws the panel; returns the requested actions.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<OcrAction> {
        let mut actions = Vec::new();
        let tokens = theme::current(ui.ctx());
        // --- Engine ---
        widgets::section_header(ui, t!("Motor de OCR"));
        ui.horizontal_wrapped(|ui| {
            for kind in OcrEngineKind::all() {
                if widgets::chip(ui, &kind.label(), self.engine_kind == kind).clicked() {
                    self.engine_kind = kind;
                }
            }
        });
        if self.engine_kind == OcrEngineKind::GoogleLens {
            ui.label(
                egui::RichText::new(format!(
                    "{}  {}",
                    icon::WARNING,
                    t!("Google Lens usa un servicio en línea no oficial: la imagen sale de tu equipo.")
                ))
                .size(12.5)
                .color(tokens.warning),
            );
        }
        // --- Capture ---
        widgets::section_header(ui, t!("Captura"));
        ui.horizontal_wrapped(|ui| {
            let idle = !self.busy;
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new(format!("{}  {}", icon::FILM_STRIP, t!("Fotograma"))),
                )
                .on_hover_text(t!("Analizar el fotograma actual del vídeo"))
                .clicked()
            {
                actions.push(OcrAction::CaptureFrame);
            }
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new(format!("{}  {}", icon::SELECTION, t!("Zona del vídeo"))),
                )
                .on_hover_text(t!("Elegir una zona del fotograma arrastrando sobre el vídeo"))
                .clicked()
            {
                actions.push(OcrAction::VideoRegion);
            }
            if ui
                .add_enabled(idle, egui::Button::new(format!("{}  {}", icon::IMAGE, t!("Imagen…"))))
                .on_hover_text(t!("Abrir una imagen del disco"))
                .clicked()
            {
                actions.push(OcrAction::OpenImage);
            }
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new(format!("{}  {}", icon::MONITOR, t!("Pantalla…"))),
                )
                .on_hover_text(t!("Capturar una región de la pantalla"))
                .clicked()
            {
                actions.push(OcrAction::ScreenCapture);
            }
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new(format!("{}  {}", icon::CLIPBOARD_TEXT, t!("Pegar"))),
                )
                .on_hover_text(t!("Pegar la imagen del portapapeles"))
                .clicked()
            {
                actions.push(OcrAction::PasteImage);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if self.busy {
                ui.spinner();
                ui.label(t!("Analizando…"));
            } else if let Some(ms) = self.elapsed_ms {
                widgets::badge(ui, &format!("{ms} ms"), tokens.success);
            }
            widgets::field_label(ui, t!("Episodio"));
            ui.add(
                egui::TextEdit::singleline(&mut self.episode)
                    .desired_width(56.0)
                    .hint_text("E01"),
            );
            ui.checkbox(&mut self.episode_auto, t!("Auto por título"))
                .on_hover_text(tf!("Extrae el episodio con /{regex}/", regex = self.episode_regex));
        });
        if !self.source.is_empty() {
            ui.label(
                egui::RichText::new(tf!("Fuente: {source}", source = self.source))
                    .size(12.5)
                    .color(tokens.text_weak),
            );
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

        // --- Gallery ---
        if !self.gallery.is_empty() {
            let orphans = self.gallery.iter().filter(|item| item.orphan).count();
            let total = self.gallery.len();
            let mut title = tf!(
                "Galería · {total} {noun}",
                total = total,
                noun = if total == 1 { t!("captura") } else { t!("capturas") }
            );
            if orphans > 0 {
                title.push_str(&format!(" · {}", tf!("{orphans} sin línea", orphans = orphans)));
            }
            widgets::collapsible(ui, "ocr-gallery", icon::IMAGES, &title, false, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.orphans_only, t!("Solo huérfanas"));
                    widgets::field_label(ui, t!("Episodio"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gallery_episode_filter)
                            .desired_width(64.0)
                            .hint_text(t!("Todos")),
                    );
                    if !self.gallery_episode_filter.is_empty()
                        && widgets::icon_button(ui, icon::X, t!("Quitar el filtro"), None, true)
                            .clicked()
                    {
                        self.gallery_episode_filter.clear();
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("snapcue-ocr-galeria")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        let ep_filter = self.gallery_episode_filter.trim().to_lowercase();
                        let visible: Vec<&GalleryItem> = self
                            .gallery
                            .iter()
                            .filter(|item| !self.orphans_only || item.orphan)
                            .filter(|item| {
                                ep_filter.is_empty()
                                    || item
                                        .episode
                                        .as_ref()
                                        .is_some_and(|e| e.to_lowercase().contains(&ep_filter))
                            })
                            .collect();
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                            for item in visible {
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(THUMB_W, THUMB_H),
                                    egui::Sense::click(),
                                );
                                let border = if response.hovered() { tokens.accent } else { tokens.border };
                                ui.painter().rect_filled(
                                    rect,
                                    egui::CornerRadius::same(tokens.radius),
                                    tokens.wave_bg,
                                );
                                if let Some(texture) = self.thumbs.get(&item.id) {
                                    let size = texture.size_vec2();
                                    let scale = (THUMB_W / size.x).min(THUMB_H / size.y);
                                    let fitted = egui::Rect::from_center_size(rect.center(), size * scale);
                                    ui.painter().image(
                                        texture.id(),
                                        fitted,
                                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                        egui::Color32::WHITE,
                                    );
                                } else {
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        icon::IMAGE,
                                        egui::FontId::proportional(22.0),
                                        tokens.text_faint,
                                    );
                                }
                                ui.painter().rect_stroke(
                                    rect,
                                    egui::CornerRadius::same(tokens.radius),
                                    egui::Stroke::new(1.0_f32, border),
                                    egui::StrokeKind::Inside,
                                );
                                if item.orphan {
                                    ui.painter().circle_filled(
                                        rect.right_top() + egui::vec2(-8.0, 8.0),
                                        4.0,
                                        tokens.warning,
                                    );
                                }
                                if let Some(episode) = &item.episode {
                                    ui.painter().text(
                                        rect.left_bottom() + egui::vec2(6.0, -4.0),
                                        egui::Align2::LEFT_BOTTOM,
                                        episode,
                                        egui::FontId::proportional(11.0),
                                        egui::Color32::WHITE,
                                    );
                                }
                                let tip = tf!("{label}\nClic para volver a analizarla", label = item.label);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::WidgetType::Button, !self.busy, item.label.clone())
                                });
                                if response.on_hover_text(tip).clicked() && !self.busy {
                                    actions.push(OcrAction::LoadCapture(item.id.clone()));
                                }
                            }
                        });
                    });
            });
        }

        let Some(image) = self.image.as_ref() else {
            widgets::empty_state(
                ui,
                icon::SCAN,
                t!("Sin imagen"),
                t!("Captura un fotograma, la pantalla o abre una imagen para analizarla con PP-OCRv5."),
            );
            self.cloud_section(ui, &mut actions);
            return actions;
        };
        if self.texture.is_none() {
            let pixels = egui::ColorImage::from_rgb(
                [image.width as usize, image.height as usize],
                &image.rgb,
            );
            self.texture = Some(ui.ctx().load_texture(
                "snapcue-ocr-captura",
                pixels,
                egui::TextureOptions::LINEAR,
            ));
        }
        let max_width = (ui.available_width() - 8.0).clamp(200.0, 900.0);
        let scale = (max_width / image.width as f32)
            .min(360.0 / image.height as f32)
            .min(1.0);

        // --- Preview ---
        widgets::section_header(ui, t!("Vista previa"));
        ui.horizontal_wrapped(|ui| {
            widgets::badge(
                ui,
                &format!("Zoom {:.0} %", self.zoom * 100.0),
                tokens.text_weak,
            );
            if ui
                .small_button(t!("Ajustar"))
                .on_hover_text(t!("Volver al tamaño original"))
                .clicked()
            {
                self.zoom = 1.0;
            }
            ui.label(
                egui::RichText::new(t!("rueda para ampliar · arrastrar para recorrer"))
                    .size(12.0)
                    .color(tokens.text_faint),
            );
        });
        let zoomed = scale * self.zoom;
        let size = egui::vec2(image.width as f32 * zoomed, image.height as f32 * zoomed);
        if let Some(texture) = &self.texture {
            egui::Frame::new()
                .fill(tokens.wave_bg)
                .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                .corner_radius(tokens.radius)
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt("snapcue-ocr-previsualizacion")
                        .max_height(380.0)
                        .show(ui, |ui| {
                            let sized = egui::load::SizedTexture::new(texture.id(), size);
                            let response = ui.add(egui::Image::new(sized));
                            if response.hovered() {
                                let wheel = ui.input(|input| input.smooth_scroll_delta.y);
                                if wheel.abs() > 0.1 {
                                    self.zoom =
                                        (self.zoom * (1.0 + wheel * 0.0015)).clamp(1.0, 6.0);
                                }
                            }
                            let rect = response.rect;
                            for (index, item) in self.items.iter().enumerate() {
                                let color = if self.selected.get(index).copied().unwrap_or(false) {
                                    tokens.success
                                } else {
                                    tokens.text_weak
                                };
                                let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
                                let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
                                for point in &item.polygon {
                                    min_x = min_x.min(point[0]);
                                    min_y = min_y.min(point[1]);
                                    max_x = max_x.max(point[0]);
                                    max_y = max_y.max(point[1]);
                                }
                                let box_rect = egui::Rect::from_min_max(
                                    rect.min + egui::vec2(min_x * zoomed, min_y * zoomed),
                                    rect.min + egui::vec2(max_x * zoomed, max_y * zoomed),
                                );
                                ui.painter().rect_stroke(
                                    box_rect,
                                    egui::CornerRadius::same(2),
                                    egui::Stroke::new(1.5_f32, color),
                                    egui::StrokeKind::Outside,
                                );
                            }
                        });
                });
        }

        if self.awaiting_lens {
            ui.label(t!("Revisa el recorte antes de enviarlo. También puedes reconocerlo sin conexión."));
            ui.horizontal_wrapped(|ui| {
                if ui.button(t!("Leer en este equipo")).clicked() { self.send_capture(OcrEngineKind::PpOcrV5); }
                else if ui.button(t!("Enviar esta imagen a Google Lens")).clicked() { self.send_capture(OcrEngineKind::GoogleLens); }
            });
        }
        // --- Results ---
        widgets::section_header(ui, &tf!("Resultados · {n} líneas", n = self.items.len()));
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Confianza mín."));
            ui.add(
                egui::Slider::new(&mut self.min_confidence, 0.0..=1.0)
                    .custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
            );
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    self.selected.iter().filter(|s| **s).count() >= 2 && !self.busy,
                    egui::Button::new(format!("{}  {}", icon::LINK, t!("Unir seleccionadas"))),
                )
                .on_hover_text(t!("Une los bloques seleccionados en una sola línea (merge_items)"))
                .clicked()
            {
                self.merge_selected();
            }
        });
        if self.items.is_empty() && !self.busy {
            ui.label(
                egui::RichText::new(t!("No se reconoció texto en la imagen.")).color(tokens.text_weak),
            );
        }
        for (index, item) in self.items.iter().enumerate() {
            if item.confidence < self.min_confidence {
                continue;
            }
            widgets::card(ui, |ui| {
                ui.push_id(("ocr-item", index), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(selected) = self.selected.get_mut(index) {
                            ui.checkbox(selected, "");
                        }
                        let color = if item.confidence >= 0.9 {
                            tokens.success
                        } else if item.confidence >= 0.7 {
                            tokens.warning
                        } else {
                            tokens.error
                        };
                        widgets::badge(ui, &format!("{:.0} %", item.confidence * 100.0), color);
                    });
                    ui.label(egui::RichText::new(&item.text).size(15.0));
                    if let Some(translation) = &item.translation {
                        ui.label(
                            egui::RichText::new(translation.clone())
                                .size(13.5)
                                .color(tokens.text_weak),
                        );
                    }
                });
            });
            ui.add_space(theme::space::XS);
        }

        // --- Insert / export ---
        widgets::section_header(ui, t!("Insertar en el proyecto"));
        if let Some((ts_start, ts_end)) = self.detected_time_range() {
            ui.checkbox(
                &mut self.use_ocr_timestamps,
                tf!(
                    "Usar timestamps detectados en OCR ({from} → {to})",
                    from = ts_start.ass(),
                    to = ts_end.ass()
                ),
            );
        }
        let some_selected = !self.selected_texts().is_empty();
        let override_range = if self.use_ocr_timestamps {
            self.detected_time_range()
        } else {
            None
        };
        let label = match self.capture_time {
            Some(time) => tf!("Usar el tiempo de la captura ({time})", time = time.ass()),
            None => t!("Usar el tiempo de la captura").to_owned(),
        };
        ui.add_enabled(
            self.capture_time.is_some(),
            egui::Checkbox::new(&mut self.use_capture_time, label),
        );
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.sign_mode, t!("Cartel"));
            widgets::field_label(ui, t!("estilo"));
            egui::ComboBox::from_id_salt("snapcue-ocr-estilo-cartel")
                .selected_text(self.sign_style.as_str())
                .show_ui(ui, |ui| {
                    for style in &self.styles {
                        ui.selectable_value(&mut self.sign_style, style.clone(), style.as_str());
                    }
                    if !self.styles.iter().any(|style| style == "Sign") {
                        ui.selectable_value(
                            &mut self.sign_style,
                            "Sign".to_owned(),
                            t!("Sign (nuevo)"),
                        );
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Plantillas"));
            let templates = self.style_templates.clone();
            for tpl in &templates {
                let active = self.sign_style == tpl.name && self.sign_mode == tpl.sign;
                let tag = if tpl.sign {
                    tf!("{name} [Cartel]", name = tpl.name)
                } else {
                    tpl.name.clone()
                };
                if widgets::chip(ui, &tag, active).clicked() {
                    self.select_style_template(tpl);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_template_name)
                    .desired_width(110.0)
                    .hint_text(t!("nueva plantilla")),
            );
            ui.checkbox(&mut self.new_template_sign, t!("Cartel"));
            if ui
                .add_enabled(
                    !self.new_template_name.trim().is_empty(),
                    egui::Button::new(icon::PLUS),
                )
                .on_hover_text(t!("Guardar plantilla de estilo rápida"))
                .clicked()
            {
                let name = std::mem::take(&mut self.new_template_name);
                let sign = self.new_template_sign;
                self.add_style_template(name, sign);
            }
        });
        ui.add_space(theme::space::SM);
        ui.horizontal_wrapped(|ui| {
            let ready = !self.items.is_empty() && some_selected && !self.busy;
            let insert = ui.add_enabled(
                ready,
                egui::Button::new(
                    egui::RichText::new(format!("{}  {}", icon::PLUS_CIRCLE, t!("Insertar seleccionadas")))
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
            if insert.clicked() {
                actions.push(OcrAction::Insert {
                    texts: self.selected_texts(),
                    use_capture_time: self.use_capture_time && self.capture_time.is_some(),
                    sign: self.sign_mode,
                    sign_style: self.sign_style.clone(),
                    override_range,
                });
            }
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("{}  {}", icon::EXPORT, t!("Exportar…"))),
                )
                .on_hover_text(t!("Guardar las líneas seleccionadas en un ASS/SRT nuevo"))
                .clicked()
            {
                actions.push(OcrAction::Export {
                    texts: self.selected_texts(),
                    use_capture_time: self.use_capture_time && self.capture_time.is_some(),
                    sign: self.sign_mode,
                    sign_style: self.sign_style.clone(),
                    override_range,
                });
            }
        });

        // --- Cloud ---
        widgets::section_header(ui, t!("Nube"));
        ui.small(t!("Gemini recibe la imagen mostrada. DeepL recibe el texto reconocido."));
        ui.horizontal_wrapped(|ui| {
            let gemini_ready = self.cloud_gemini
                && self.image.is_some()
                && self.cloud_gemini_job.is_none()
                && !self.busy;
            if ui
                .add_enabled(
                    gemini_ready,
                    egui::Button::new(format!("{}  {}", icon::SPARKLE, t!("Analizar con Gemini…"))),
                )
                .on_hover_text(
                    t!("Nube: pide a Gemini el texto chino y su traducción (requiere clave)"),
                )
                .clicked()
            {
                actions.push(OcrAction::CloudGemini);
            }
            let deepl_ready = self.cloud_deepl
                && !self.items.is_empty()
                && self.cloud_deepl_job.is_none()
                && !self.busy;
            if ui
                .add_enabled(
                    deepl_ready,
                    egui::Button::new(format!("{}  {}", icon::TRANSLATE, t!("Traducir con DeepL"))),
                )
                .on_hover_text(t!("Nube: traduce las líneas reconocidas al español"))
                .clicked()
            {
                actions.push(OcrAction::CloudDeepL {
                    texts: self.items.iter().map(|item| item.text.clone()).collect(),
                });
            }
        });
        self.cloud_section(ui, &mut actions);
        actions
    }
}

impl OcrPanel {
    /// Gemini/DeepL keys, pending jobs and the last Gemini result.
    fn cloud_section(&mut self, ui: &mut egui::Ui, actions: &mut Vec<OcrAction>) {
        let tokens = theme::current(ui.ctx());
        widgets::collapsible(
            ui,
            "ocr-cloud",
            icon::KEY,
            t!("Claves y estado de la nube"),
            false,
            |ui| {
                for (service, name, ready) in [
                    (CloudService::Gemini, "Gemini", self.cloud_gemini),
                    (CloudService::DeepL, "DeepL", self.cloud_deepl),
                ] {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(name).strong());
                        if ready {
                            widgets::badge(ui, t!("clave configurada"), tokens.success);
                        } else {
                            widgets::badge(ui, t!("sin clave"), tokens.text_weak);
                        }
                        if ui.small_button(tf!("Clave {name}…", name = name)).clicked() {
                            self.key_service = Some(service);
                            self.key_input.clear();
                        }
                        if ready && ui.small_button(t!("Borrar")).clicked() {
                            actions.push(OcrAction::DeleteKey { service });
                        }
                    });
                }
                if let Some(service) = self.key_service {
                    let name = match service {
                        CloudService::Gemini => "Gemini",
                        CloudService::DeepL => "DeepL",
                    };
                    widgets::card(ui, |ui| {
                        widgets::field_label(ui, &tf!("Clave de {name}", name = name));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.key_input)
                                .password(true)
                                .desired_width(ui.available_width()),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !self.key_input.trim().is_empty(),
                                    egui::Button::new(t!("Guardar")),
                                )
                                .clicked()
                            {
                                actions.push(OcrAction::StoreKey {
                                    service,
                                    key: self.key_input.trim().to_owned(),
                                });
                                self.key_service = None;
                            }
                            if ui.button(t!("Cancelar")).clicked() {
                                self.key_service = None;
                            }
                        });
                        ui.label(
                            egui::RichText::new(t!(
                                "La clave se guarda en el Administrador de credenciales de Windows; no se escribe en el proyecto ni en los registros."
                            ))
                            .size(12.0)
                            .color(tokens.text_weak),
                        );
                    });
                }
                if self.cloud_pending > 0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(tf!(
                            "{n} trabajos de nube pendientes o en curso",
                            n = self.cloud_pending
                        ));
                    });
                }
                if let Some(error) = &self.cloud_error {
                    ui.label(egui::RichText::new(error).color(tokens.error));
                }
                if let Some(terms) = &self.gemini_terms {
                    widgets::section_header(ui, t!("Gemini (último resultado)"));
                    widgets::card(ui, |ui| {
                        ui.label(egui::RichText::new(&terms.chinese).size(16.0));
                        ui.label(egui::RichText::new(&terms.translation).color(tokens.text_weak));
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button(t!("Copiar chino")).clicked() {
                                ui.ctx().copy_text(terms.chinese.clone());
                            }
                            if ui.small_button(t!("Copiar traducción")).clicked() {
                                ui.ctx().copy_text(terms.translation.clone());
                            }
                        });
                    });
                }
            },
        );
    }
}

/// Shrinks an image so that its longest side does not exceed `max_side` (nearest neighbour).
pub fn downscale(image: &ColorImage, max_side: u32) -> ColorImage {
    let longest = image.width.max(image.height);
    if longest <= max_side || image.width == 0 || image.height == 0 {
        return ColorImage {
            width: image.width,
            height: image.height,
            rgb: image.rgb.clone(),
        };
    }
    let scale = max_side as f32 / longest as f32;
    let width = ((image.width as f32 * scale).round() as u32).max(1);
    let height = ((image.height as f32 * scale).round() as u32).max(1);
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        let source_y = ((y as f32 + 0.5) / scale) as u32;
        let source_y = source_y.min(image.height - 1);
        for x in 0..width {
            let source_x = (((x as f32 + 0.5) / scale) as u32).min(image.width - 1);
            let index = ((source_y * image.width + source_x) * 3) as usize;
            rgb.extend_from_slice(&image.rgb[index..index + 3]);
        }
    }
    ColorImage { width, height, rgb }
}

/// Inference thread: loads the engine once and handles the jobs in series.
fn worker(jobs: mpsc::Receiver<OcrJob>, outcomes: mpsc::Sender<OcrOutcome>) {
    let mut engine: Option<(OcrEngineKind, Result<OcrEngine, String>)> = None;
    while let Ok(job) = jobs.recv() {
        // The engine is loaded the first time and reloaded only when the chosen one changes.
        if engine.as_ref().is_none_or(|(kind, _)| *kind != job.engine) {
            engine = Some((job.engine, OcrEngine::from_kind(job.engine)));
        }
        let engine = &mut engine.as_mut().expect("engine loaded").1;
        let result = match engine {
            Ok(ocr) => {
                let start = Instant::now();
                match ocr.recognize(&job.image) {
                    Ok(recognized) => Ok((recognized.items, start.elapsed().as_millis())),
                    Err(e) => Err(e),
                }
            }
            Err(message) => Err(message.clone()),
        };
        if outcomes
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source,
                capture_time: job.capture_time,
                result,
            })
            .is_err()
        {
            break;
        }
    }
}

/// Converts the frame's RGBA (with its `stride`) to the engine's RGB image.
pub(crate) fn color_image_from_frame(frame: &VideoFrame) -> Result<ColorImage, String> {
    let row_bytes = frame.width as usize * 4;
    if frame.stride < row_bytes {
        return Err(tf!("fotograma con stride inválido: {stride}", stride = frame.stride));
    }
    if frame.rgba.len() < frame.stride * frame.height as usize {
        return Err(tf!("fotograma incompleto: {bytes} bytes", bytes = frame.rgba.len()));
    }
    if frame.stride == row_bytes {
        return ColorImage::from_rgba8(frame.width, frame.height, &frame.rgba)
            .map_err(|e| e.to_string());
    }
    let mut packed = Vec::with_capacity(row_bytes * frame.height as usize);
    for row in 0..frame.height as usize {
        let start = row * frame.stride;
        packed.extend_from_slice(&frame.rgba[start..start + row_bytes]);
    }
    ColorImage::from_rgba8(frame.width, frame.height, &packed).map_err(|e| e.to_string())
}

/// Loads an image from disk (PNG, JPEG, BMP or WebP) ready for the engine.
pub(crate) fn color_image_from_file(path: &Path) -> Result<ColorImage, String> {
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    match image::open(path) {
        Ok(loaded) => {
            let rgb = loaded.to_rgb8();
            let (width, height) = rgb.dimensions();
            ColorImage::from_rgb8(width, height, rgb.into_raw())
                .map_err(|e| tf!("imagen {label}: {error}", label = label, error = e))
        }
        Err(e) => Err(tf!("no se pudo abrir {label}: {error}", label = label, error = e)),
    }
}

/// Converts a normalized timestamp (`h:mm:ss.cc`) to `Time` (µs).
fn parse_ocr_timestamp(text: &str) -> Option<Time> {
    let text = text.trim();
    let (h, rest) = text.split_once(':')?;
    let (m, rest) = rest.split_once(':')?;
    let h: i64 = h.trim().parse().ok()?;
    let m: i64 = m.trim().parse().ok()?;
    let (s, cc) = match rest.split_once('.') {
        Some((s, cc)) => (s, cc),
        None => (rest, "0"),
    };
    let s: i64 = s.trim().parse().ok()?;
    let mut cc = cc.trim().to_owned();
    if cc.len() == 1 {
        cc.push('0');
    }
    if cc.len() > 2 {
        cc.truncate(2);
    }
    let cc: i64 = cc.parse().ok()?;
    Some(Time(((h * 3600 + m * 60 + s) * 100 + cc) * 10_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_keeps_small_images_and_shrinks_large_ones() {
        let small = ColorImage { width: 4, height: 2, rgb: vec![7; 24] };
        assert_eq!(downscale(&small, 208).width, 4);
        let big = ColorImage { width: 400, height: 200, rgb: vec![9; 400 * 200 * 3] };
        let thumb = downscale(&big, 100);
        assert_eq!((thumb.width, thumb.height), (100, 50));
        assert_eq!(thumb.rgb.len(), 100 * 50 * 3);
        assert!(thumb.rgb.iter().all(|value| *value == 9));
    }

    fn sample() -> ColorImage {
        ColorImage::from_rgb8(2, 2, vec![128; 12]).expect("imagen de prueba")
    }

    fn item(text: &str) -> OcrItem {
        OcrItem {
            text: text.to_owned(),
            confidence: 0.9,
            polygon: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            translation: None,
        }
    }

    /// Regression of REVIEW-003 (P1): the response of job A cannot
    /// be applied while job B (different image and time) is already running.
    /// The provider is controllable: the test inspects the jobs and answers
    /// by hand, even out of order.
    #[test]
    fn lens_requires_an_explicit_request_for_each_capture() {
        let (jobs, rx) = mpsc::channel();
        let (_tx, outcomes) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(jobs, outcomes);
        panel.set_engine_kind(OcrEngineKind::GoogleLens);
        panel.submit_image(sample(), "test".into(), None);
        assert!(rx.try_recv().is_err());
        panel.send_capture(OcrEngineKind::PpOcrV5);
        assert_eq!(rx.recv().unwrap().engine,OcrEngineKind::PpOcrV5);
        panel.submit_image(sample(), "new".into(), None);
        assert!(rx.try_recv().is_err());
        panel.set_context(8);
        assert!(panel.current_image().is_none());
    }

    #[test]
    fn stale_outcome_is_discarded() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.set_context(7);
        panel.submit_image(
            sample(),
            "fotograma en 0:00:01.00".to_owned(),
            Some(Time::from_ms(1_000)),
        );
        let job_a = job_rx.try_recv().expect("trabajo A");
        panel.submit_image(
            sample(),
            "fotograma en 0:00:02.00".to_owned(),
            Some(Time::from_ms(2_000)),
        );
        let job_b = job_rx.try_recv().expect("trabajo B");
        assert_ne!(job_a.id, job_b.id);
        assert_eq!(job_a.capture_time, Some(Time::from_ms(1_000)));
        assert_eq!(job_b.capture_time, Some(Time::from_ms(2_000)));

        // A's stale response arrives while B is still running.
        outcome_tx
            .send(OcrOutcome {
                id: job_a.id,
                context: job_a.context,
                source: job_a.source.clone(),
                capture_time: job_a.capture_time,
                result: Ok((vec![item("texto viejo")], 10)),
            })
            .expect("respuesta A");
        panel.poll();
        assert!(
            panel.items.is_empty(),
            "el resultado obsoleto no debe aplicarse"
        );
        assert!(panel.busy, "el trabajo B sigue en curso");

        // B's response arrives: it is accepted with its time and its source.
        outcome_tx
            .send(OcrOutcome {
                id: job_b.id,
                context: job_b.context,
                source: job_b.source.clone(),
                capture_time: job_b.capture_time,
                result: Ok((vec![item("texto nuevo")], 12)),
            })
            .expect("respuesta B");
        panel.poll();
        assert!(!panel.busy);
        assert_eq!(panel.items.len(), 1);
        assert_eq!(panel.items[0].text, "texto nuevo");
        assert_eq!(panel.source, "fotograma en 0:00:02.00");
        assert_eq!(panel.capture_time, Some(Time::from_ms(2_000)));
    }

    /// Regression of REVIEW-003 (P1): a result from the previous project is not
    /// applied to the new project.
    #[test]
    fn outcome_from_another_context_is_discarded() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.set_context(1);
        panel.submit_image(sample(), "documento A".to_owned(), None);
        let job = job_rx.try_recv().expect("trabajo");
        assert_eq!(job.context, 1);

        panel.set_context(2); // other document/video
        assert!(!panel.busy, "el cambio de contexto invalida el trabajo");

        outcome_tx
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source.clone(),
                capture_time: job.capture_time,
                result: Ok((vec![item("de A")], 5)),
            })
            .expect("respuesta");
        panel.poll();
        assert!(panel.items.is_empty(), "no se aplica al proyecto nuevo");
        assert!(panel.error.is_none());
        assert!(!panel.busy);
    }

    /// A failure of the current job is reported and frees the panel.
    #[test]
    fn current_job_failure_reports_and_clears_busy() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.submit_image(sample(), "prueba".to_owned(), None);
        let job = job_rx.try_recv().expect("trabajo");
        outcome_tx
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source.clone(),
                capture_time: job.capture_time,
                result: Err("motor no disponible".to_owned()),
            })
            .expect("respuesta");
        panel.poll();
        assert!(!panel.busy);
        assert_eq!(panel.error.as_deref(), Some("motor no disponible"));
        assert!(panel.items.is_empty());
    }

    /// A Gemini result that does not belong to the running job is discarded; the
    /// one that does belong is applied and frees the panel.
    #[test]
    fn cloud_gemini_outcome_only_applies_to_its_job() {
        let (job_tx, _job_rx) = mpsc::channel();
        let (_outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.set_cloud_job(CloudService::Gemini, Some(5));

        let terms = FixedTerms {
            chinese: "你好".to_owned(),
            translation: "Hola".to_owned(),
        };
        // Another job (id 4): not applied.
        panel.apply_cloud(&CloudOutcome {
            id: 4,
            context: 1,
            kind: snapcue_ai::cloud::CloudKind::Gemini,
            result: Ok(CloudResult::FixedTerms(terms.clone())),
        });
        assert!(panel.gemini_terms.is_none(), "resultado ajeno descartado");
        assert_eq!(panel.cloud_gemini_job, Some(5), "el trabajo sigue en curso");

        // The running job (id 5): applied.
        panel.apply_cloud(&CloudOutcome {
            id: 5,
            context: 1,
            kind: snapcue_ai::cloud::CloudKind::Gemini,
            result: Ok(CloudResult::FixedTerms(terms.clone())),
        });
        assert_eq!(panel.gemini_terms, Some(terms));
        assert_eq!(panel.cloud_gemini_job, None);
        assert!(panel.cloud_error.is_none());
    }

    /// A failure of the current cloud job is reported only once.
    #[test]
    fn cloud_failure_reports_and_clears_the_job() {
        let (job_tx, _job_rx) = mpsc::channel();
        let (_outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.set_cloud_job(CloudService::DeepL, Some(9));
        panel.apply_cloud(&CloudOutcome {
            id: 8,
            context: 1,
            kind: snapcue_ai::cloud::CloudKind::DeepL,
            result: Err("otro".to_owned()),
        });
        assert!(panel.cloud_error.is_none(), "error ajeno descartado");
        assert_eq!(panel.cloud_deepl_job, Some(9));
        panel.apply_cloud(&CloudOutcome {
            id: 9,
            context: 1,
            kind: snapcue_ai::cloud::CloudKind::DeepL,
            result: Err("clave rechazada".to_owned()),
        });
        assert_eq!(panel.cloud_error.as_deref(), Some("clave rechazada"));
        assert_eq!(panel.cloud_deepl_job, None);
    }

    /// DeepL fills the translations by position and skips those that were already
    /// in the target language.
    #[test]
    fn cloud_deepl_outcome_fills_translations_in_order() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.submit_image(sample(), "prueba".to_owned(), None);
        let job = job_rx.try_recv().expect("trabajo");
        outcome_tx
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source.clone(),
                capture_time: job.capture_time,
                result: Ok((vec![item("你好"), item("Ya en español")], 5)),
            })
            .expect("respuesta");
        panel.poll();
        assert_eq!(panel.items.len(), 2);

        panel.set_cloud_job(CloudService::DeepL, Some(11));
        panel.apply_cloud(&CloudOutcome {
            id: 11,
            context: 1,
            kind: snapcue_ai::cloud::CloudKind::DeepL,
            result: Ok(CloudResult::Translations(vec![
                Some("Hola".to_owned()),
                None,
            ])),
        });
        assert_eq!(panel.items[0].translation.as_deref(), Some("Hola"));
        assert_eq!(panel.items[1].translation, None);
        assert!(panel.cloud_error.is_none());
    }

    #[test]
    fn merge_selected_combines_checked_items_in_order() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.submit_image(sample(), "prueba".to_owned(), None);
        let job = job_rx.try_recv().expect("trabajo");
        outcome_tx
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source.clone(),
                capture_time: None,
                result: Ok((
                    vec![item("parte uno"), item("ignorar"), item("parte dos")],
                    5,
                )),
            })
            .expect("respuesta");
        panel.poll();
        panel.selected = vec![true, false, true];
        assert!(panel.merge_selected());
        assert_eq!(panel.items.len(), 2);
        assert_eq!(panel.items[0].text, "parte uno parte dos");
        assert_eq!(panel.items[1].text, "ignorar");
    }

    #[test]
    fn poll_extracts_timestamps_and_computes_override_range() {
        let (job_tx, job_rx) = mpsc::channel();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        panel.submit_image(sample(), "prueba".to_owned(), None);
        let job = job_rx.try_recv().expect("trabajo");
        outcome_tx
            .send(OcrOutcome {
                id: job.id,
                context: job.context,
                source: job.source.clone(),
                capture_time: None,
                result: Ok((
                    vec![
                        item("0:01:10.50"),
                        item("0:01:14.25"),
                        item("Cartel del templo"),
                    ],
                    6,
                )),
            })
            .expect("respuesta");
        panel.poll();
        assert_eq!(
            panel.detected_timestamps,
            vec!["0:01:10.50".to_owned(), "0:01:14.25".to_owned()]
        );
        assert!(panel.use_ocr_timestamps);
        assert_eq!(
            panel.detected_time_range(),
            Some((Time::from_ms(70_500), Time::from_ms(74_250)))
        );
        // When inserting with the OCR timestamps active, the timestamps do not
        // sneak in as dialogue text.
        assert_eq!(panel.selected_texts(), vec!["Cartel del templo".to_owned()]);
    }

    #[test]
    fn episode_auto_detection_and_style_templates() {
        let (job_tx, _job_rx) = mpsc::channel();
        let (_outcome_tx, outcome_rx) = mpsc::channel();
        let mut panel = OcrPanel::with_channels(job_tx, outcome_rx);
        assert_eq!(
            panel
                .update_episode_from_title("[4K] BTG E039 V1.mp4")
                .as_deref(),
            Some("E039")
        );
        assert_eq!(panel.current_episode().as_deref(), Some("E039"));
        panel.add_style_template("Nota".to_owned(), true);
        let tpl = panel
            .style_templates()
            .iter()
            .find(|t| t.name == "Nota")
            .unwrap()
            .clone();
        panel.select_style_template(&tpl);
        assert!(panel.sign_mode);
        assert_eq!(panel.sign_style, "Nota");
    }
}
