//! Part of the main window: win ocr.

use super::*;
use crate::{t, tf};

impl SnapCueApp {
    /// Current frame in RGBA for the OCR and the captures: the one of the FFMS2 texture or, with GPU playback,
    /// the YUV converted on the CPU, or drawn by the GPU and read back when the frame never left it (slow at 4K, but
    /// only done when the user asks), without subtitles on top.
    pub(super) fn current_rgba_frame(&self) -> Option<VideoFrame> {
        if self.core.video.as_ref().is_some_and(|v| v.direct_active()) {
            if let (Some(yuv), Some(pts)) = (self.yuv.as_ref(), self.yuv_pts) {
                return Some(VideoFrame {
                    number: 0,
                    pts: Time(pts),
                    width: yuv.width,
                    height: yuv.height,
                    stride: yuv.width as usize * 4,
                    rgba: std::sync::Arc::from(yuv.to_rgba()),
                });
            }
        }
        self.last_frame.clone()
    }

    /// Opens the OCR tab if it is closed.
    pub(super) fn show_ocr_tab(&mut self) {
        self.focus_tab(DockTab::Ocr);
        if !self.ocr.is_open() {
            self.ocr.toggle();
        }
    }

    /// Sends the current video frame to OCR.
    pub(super) fn ocr_capture_current_frame(&mut self) {
        if let Some(frame) = self.current_rgba_frame() {
            let label = tf!("fotograma en {time}", time = frame.pts.ass());
            match crate::ocr_panel::color_image_from_frame(&frame) {
                Ok(image) => {
                    let video_ms = Some(frame.pts.0.max(0) as u64);
                    self.remember_capture(&image, label.clone(), video_ms);
                    self.ocr.submit_image(image, label, Some(frame.pts));
                }
                Err(message) => self.ocr.set_error(message),
            }
        } else {
            self.ocr.set_error(t!("Abra un vídeo para capturar el fotograma actual.").to_owned());
        }
    }

    /// Asks for the screen-region OCR picker (`screen_picker` captures the desktop on the next frame). The window
    /// stays where it is, so a part of this very application can be chosen too.
    pub(super) fn ocr_start_screen_picker(&mut self) {
        if self.picker.is_none() {
            self.picker_requested = true;
        }
    }

    /// Captures the desktop and opens the region picker over it.
    fn ocr_open_screen_picker(&mut self) {
        match snapcue_platform::capture::capture_desktop() {
            Ok(frame) => match crate::ocr_panel::color_image_from_frame(&frame) {
                Ok(image) => {
                    self.picker_time = self.current_video_time();
                    self.picker = Some(ScreenPicker::new(image));
                }
                Err(message) => self.ocr.set_error(message),
            },
            Err(e) => self.ocr.set_error(tf!("captura de pantalla: {e}", e = e)),
        }
    }

    /// SearOCR panel: draws its state and runs the actions it returns.
    pub(super) fn ocr_tab(&mut self, ui: &mut egui::Ui) {
        if ui.add_enabled(self.core.video.is_some(), egui::Button::new(t!("OCR temporal"))).clicked() {
            self.open_temporal();
        }
        for action in self.ocr.ui(ui) {
            match action {
                OcrAction::CaptureFrame => self.ocr_capture_current_frame(),
                OcrAction::VideoRegion => self.arm_video_region(),
                OcrAction::ScreenCapture => self.ocr_start_screen_picker(),
                OcrAction::PasteImage => match paste_clipboard_image() {
                    Ok(image) => {
                        let time = self.current_video_time();
                        self.remember_capture(
                            &image,
                            t!("portapapeles").to_owned(),
                            time.map(|t| t.0.max(0) as u64),
                        );
                        self.ocr
                            .submit_image(image, t!("portapapeles").to_owned(), time);
                    }
                    Err(message) => self.ocr.set_error(message),
                },
                OcrAction::OpenImage => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter(t!("Imagen"), &["png", "jpg", "jpeg", "bmp", "webp"])
                        .set_title(t!("Abrir imagen para OCR"))
                        .pick_file()
                    {
                        let label = tf!(
                            "imagen {name}",
                            name = path.file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string())
                        );
                        match crate::ocr_panel::color_image_from_file(&path) {
                            Ok(image) => {
                                let time = self.current_video_time();
                                self.remember_capture(
                                    &image,
                                    label.clone(),
                                    time.map(|t| t.0.max(0) as u64),
                                );
                                self.ocr.submit_image(image, label, time);
                            }
                            Err(message) => self.ocr.set_error(message),
                        }
                    }
                }
                OcrAction::LoadCapture(id) => {
                    let loaded = self
                        .gallery
                        .as_mut()
                        .and_then(|gallery| gallery.load(&id).ok().flatten());
                    let video_ms = self
                        .gallery
                        .as_ref()
                        .and_then(|gallery| gallery.entries().iter().find(|entry| entry.id == id))
                        .and_then(|entry| entry.video_ms);
                    match loaded {
                        Some(image) => {
                            self.ocr.submit_image(
                                image,
                                tf!("galería {id}", id = id),
                                video_ms.map(|ms| Time(ms as i64)),
                            );
                        }
                        None => self
                            .ocr
                            .set_error(tf!("la captura {id} ya no está en la galería", id = id)),
                    }
                }
                OcrAction::Export {
                    texts,
                    use_capture_time,
                    sign,
                    sign_style,
                    override_range,
                } => {
                    let now = self.current_video_time().unwrap_or(Time::from_ms(0));
                    let (start, end) = if let Some((s, e)) = override_range {
                        (s, e)
                    } else {
                        let start = if use_capture_time {
                            self.ocr.capture_time().unwrap_or(now)
                        } else {
                            now
                        };
                        let end = if sign {
                            sign_end(now, start)
                        } else {
                            Time(start.0 + 2_000_000)
                        };
                        (start, end)
                    };
                    let style = if sign || !sign_style.is_empty() {
                        Some(sign_style.as_str())
                    } else {
                        None
                    };
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title(t!("Exportar líneas reconocidas"))
                        .add_filter("ASS", &["ass"])
                        .add_filter("SRT", &["srt"])
                        .set_file_name("ocr.ass")
                        .save_file()
                    {
                        match export_lines(&path, &texts, start, end, style) {
                            Ok(()) => {
                                self.core.status = tf!("exportado: {path}", path = path.display());
                            }
                            Err(message) => self.core.status = tf!("exportación: {message}", message = message),
                        }
                    }
                }
                OcrAction::Insert {
                    texts,
                    use_capture_time,
                    sign,
                    sign_style,
                    override_range,
                } => {
                    let now = self.current_video_time().unwrap_or(Time::from_ms(0));
                    let (start, end) = if let Some((s, e)) = override_range {
                        (s, e)
                    } else {
                        let start = if use_capture_time {
                            self.ocr.capture_time().unwrap_or(now)
                        } else {
                            now
                        };
                        let end = if sign {
                            sign_end(now, start)
                        } else {
                            Time(start.0 + 2_000_000)
                        };
                        (start, end)
                    };
                    for text in texts {
                        if let Some(id) = self.core.insert_line() {
                            self.core.update_times(id, start, end);
                            self.core.update_text(id, text);
                            if sign || (!sign_style.is_empty() && sign_style != "Default") {
                                self.core.update_meta(
                                    id,
                                    Some(sign_style.clone()),
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                            }
                        }
                    }
                }
                OcrAction::CloudGemini => {
                    let context = self.ocr_context;
                    let encoded = self
                        .ocr
                        .current_image()
                        .map(crate::gallery::encode_png)
                        .transpose();
                    match encoded {
                        Ok(Some(png)) => match self.cloud.submit_gemini(png, context) {
                            Ok(id) => self.ocr.set_cloud_job(CloudService::Gemini, Some(id)),
                            Err(message) => self.ocr.set_cloud_error(message),
                        },
                        Ok(None) => self
                            .ocr
                            .set_cloud_error(t!("no hay imagen analizada para enviar").to_owned()),
                        Err(message) => self.ocr.set_cloud_error(format!("PNG: {message}")),
                    }
                }
                OcrAction::CloudDeepL { texts } => {
                    let context = self.ocr_context;
                    match self.cloud.submit_deepl(texts, "ES", context) {
                        Ok(id) => self.ocr.set_cloud_job(CloudService::DeepL, Some(id)),
                        Err(message) => self.ocr.set_cloud_error(message),
                    }
                }
                OcrAction::StoreKey { service, key } => {
                    let secret = cloud_secret(service);
                    match snapcue_platform::secrets::store_secret(secret, &key) {
                        Ok(()) => {
                            self.core.status =
                                t!("clave guardada en el Administrador de credenciales de Windows")
                                    .to_owned();
                            self.reset_cloud_queue();
                        }
                        Err(message) => self
                            .ocr
                            .set_cloud_error(tf!("no se pudo guardar la clave: {message}", message = message)),
                    }
                }
                OcrAction::DeleteKey { service } => {
                    let secret = cloud_secret(service);
                    match snapcue_platform::secrets::delete_secret(secret) {
                        Ok(_) => {
                            self.core.status =
                                t!("clave borrada del Administrador de credenciales de Windows")
                                    .to_owned();
                            self.reset_cloud_queue();
                        }
                        Err(message) => self
                            .ocr
                            .set_cloud_error(tf!("no se pudo borrar la clave: {message}", message = message)),
                    }
                }
            }
        }
    }

    /// Rebuilds the cloud queue (after changing the keys) and discards the
    /// jobs the panel had in progress.
    pub(super) fn reset_cloud_queue(&mut self) {
        self.cloud = CloudQueue::from_environment();
        self.ocr.set_cloud_job(CloudService::Gemini, None);
        self.ocr.set_cloud_job(CloudService::DeepL, None);
    }

    /// Region selector over the screen capture, if active.
    pub(super) fn screen_picker(&mut self, ctx: &egui::Context) {
        if self.picker_requested {
            self.picker_requested = false;
            self.ocr_open_screen_picker();
        }
        let action = self.picker.as_mut().map(|picker| picker.ui(ctx));
        if matches!(action, Some(PickAction::Picked { .. }) | Some(PickAction::Cancel)) {
            // The picker window had the focus: give it back to the application.
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        match action {
            Some(PickAction::Picked { image, label }) => {
                self.picker = None;
                let video_ms = self.picker_time.map(|time| time.0.max(0) as u64);
                self.remember_capture(&image, label.clone(), video_ms);
                self.ocr.submit_image(image, label, self.picker_time);
            }
            Some(PickAction::Cancel) => {
                self.picker = None;
                self.picker_time = None;
            }
            _ => {}
        }
    }

    /// Invalidates the pending or visible OCR results when the document or video
    /// changes (the panel discards everything from the previous context).
    pub(super) fn bump_ocr_context(&mut self) {
        let previous = self.ocr_context;
        self.ocr_context = self.ocr_context.wrapping_add(1);
        if !self.temporal.matches_source(self.core.video.as_ref().map(|v| v.info().path.as_path())) {
            self.temporal.deactivate();
        } else {
            self.temporal.picking = false;
        }
        self.video_region = Default::default();
        self.ocr.set_context(self.ocr_context);
        self.voice.set_context(self.ocr_context);
        // Cloud jobs of the previous context are no longer of interest.
        self.cloud.cancel_context(previous);
    }

    /// Dumps the gallery to the panel when its content changes.
    /// Loads a few thumbnails per frame while SearOCR is visible.
    pub(super) fn load_gallery_thumbs(&mut self, ctx: &egui::Context) {
        if !(self.ocr.is_open() && self.dock_active == DockTab::Ocr) {
            return;
        }
        let missing = self.ocr.missing_thumbs(1);
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };
        for id in missing {
            match gallery.load(&id) {
                Ok(Some(image)) => {
                    let thumb = crate::ocr_panel::downscale(&image, 208);
                    self.ocr.set_thumb(ctx, &id, &thumb);
                }
                // No image or unreadable: an empty thumbnail is stored so as not to retry.
                _ => self.ocr.set_thumb(
                    ctx,
                    &id,
                    &snapcue_ai::ppocr::ColorImage {
                        width: 1,
                        height: 1,
                        rgb: vec![24, 28, 34],
                    },
                ),
            }
        }
        if !self.ocr.missing_thumbs(1).is_empty() {
            ctx.request_repaint();
        }
    }

    pub(super) fn sync_gallery(&mut self) {
        let Some(gallery) = self.gallery.as_ref() else {
            return;
        };
        if self.gallery_rev == gallery.revision() {
            return;
        }
        self.gallery_rev = gallery.revision();
        let items = gallery
            .entries()
            .iter()
            .map(|entry| GalleryItem {
                id: entry.id.clone(),
                episode: entry.episode.clone(),
                orphan: entry.orphan,
                label: format!(
                    "{} · {}",
                    crate::gallery::clock(entry.created_ms),
                    entry.source
                ),
            })
            .collect();
        self.ocr.set_gallery(items);
        self.ocr.prune_thumbs();
    }

    /// Persists a capture in the gallery (if available) with the current episode.
    pub(super) fn remember_capture(
        &mut self,
        image: &snapcue_ai::ppocr::ColorImage,
        source: String,
        video_ms: Option<u64>,
    ) {
        let episode = self.ocr.current_episode();
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };
        match gallery.add_with_episode(image, source, video_ms, episode) {
            Ok(entry) => {
                self.core.say(StatusKind::Success, tf!("captura {id} guardada en la galería", id = entry.id));
            }
            Err(message) => self.core.status = tf!("galería: {message}", message = message),
        }
    }

    /// Current position of the video as `Time`.
    pub(super) fn current_video_time(&self) -> Option<Time> {
        self.core.video.as_ref().map(|video| video.position())
    }
}
