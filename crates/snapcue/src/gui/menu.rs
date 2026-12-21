//! Part of the main window: menu.

use super::*;
use crate::{t, tf};

impl SnapCueApp {
    /// Menu bar with all the commands (label + shortcut from the registry).
    pub(super) fn menu_bar(&mut self, ctx: &egui::Context) {
        let mut requested: Option<Command> = None;
        let mut pending_recent: Option<PathBuf> = None;
        let mut recover_copy = false;
        let mut open_shortcuts = false;
        let mut open_properties = false;
        let mut toggle_safe_zone = false;
        let safe_zone = self.settings.settings().safe_zone;
        let mut switch_audio: Option<i32> = None;
        let mut open_embedded = false;
        let mut open_style_manager = false;
        let mut open_resample = false;
        let recent = self.settings.settings().recent.clone();
        let tokens = theme::current(ctx);
        let title = self
            .core
            .project
            .as_ref()
            .and_then(|p| p.path.as_ref())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                if self.core.has_project() {
                    t!("Sin título").to_owned()
                } else {
                    t!("Sin proyecto").to_owned()
                }
            });
        let modified = self.core.is_modified();
        // Each area with its state and shortcut: the View menu shows them as checkable entries.
        let areas: Vec<(Area, bool, String)> = Area::ALL
            .into_iter()
            .map(|area| (area, self.area_visible(area), self.shortcuts.label(area.command())))
            .collect();
        egui::TopBottomPanel::top("menu")
            .frame(
                egui::Frame::new()
                    .fill(tokens.background)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ctx, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    if crate::brand::menu_mark(ui, tokens.text).clicked() {
                        self.about_open = true;
                    }
                    ui.add_space(10.0);
                    let item =
                        |ui: &mut egui::Ui, command: Command, requested: &mut Option<Command>| {
                            let label = command.label();
                            let shortcut = self.shortcuts.label(command);
                            let enabled = self.command_enabled(command);
                            let button = egui::Button::new(label).shortcut_text(shortcut);
                            if ui.add_enabled(enabled, button).clicked() {
                                *requested = Some(command);
                            }
                        };
                    ui.menu_button(t!("Archivo"), |ui| {
                        item(ui, Command::SubtitleNew, &mut requested);
                        item(ui, Command::SubtitleOpen, &mut requested);
                        if ui.button(t!("Recuperar una copia de subtítulos…"))
                            .on_hover_text(t!("Abre una pestaña nueva. Los bloques ilegibles quedan como comentarios ASS con la línea original en el campo del actor."))
                            .clicked() {
                            recover_copy = true;
                        }
                        item(ui, Command::VideoOpen, &mut requested);
                        ui.separator();
                        item(ui, Command::SubtitleSave, &mut requested);
                        item(ui, Command::SubtitleSaveAs, &mut requested);
                        ui.separator();
                        if !recent.is_empty() {
                            ui.menu_button(t!("Recientes"), |ui| {
                                for path in &recent {
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| path.display().to_string());
                                    if ui
                                        .button(name)
                                        .on_hover_text(path.display().to_string())
                                        .clicked()
                                    {
                                        pending_recent = Some(path.clone());
                                        ui.close();
                                    }
                                }
                            });
                            ui.separator();
                        }
                        if ui
                            .add_enabled(
                                self.core.has_project(),
                                egui::Button::new(t!("Propiedades del proyecto…")),
                            )
                            .clicked()
                        {
                            open_properties = true;
                            ui.close();
                        }
                        ui.separator();
                        item(ui, Command::AppExit, &mut requested);
                    });
                    ui.menu_button(t!("Edición"), |ui| {
                        item(ui, Command::EditUndo, &mut requested);
                        item(ui, Command::EditRedo, &mut requested);
                        ui.separator();
                        item(ui, Command::LineCut, &mut requested);
                        item(ui, Command::LineCopy, &mut requested);
                        item(ui, Command::LinePaste, &mut requested);
                        item(ui, Command::LinePasteOver, &mut requested);
                        item(ui, Command::LineDelete, &mut requested);
                        item(ui, Command::LineToggleComment, &mut requested);
                        ui.separator();
                        item(ui, Command::SubtitleSelectAll, &mut requested);
                        item(ui, Command::SubtitleFind, &mut requested);
                        item(ui, Command::SubtitleFindNext, &mut requested);
                        item(ui, Command::SubtitleFindPrev, &mut requested);
                        item(ui, Command::EditFindReplace, &mut requested);
                    });
                    ui.menu_button(t!("Subtítulos"), |ui| {
                        item(ui, Command::LineInsert, &mut requested);
                        item(ui, Command::LineDuplicate, &mut requested);
                        item(ui, Command::LineSplitBefore, &mut requested);
                        item(ui, Command::LineSplitAfter, &mut requested);
                        item(ui, Command::LineSplitPlayhead, &mut requested);
                        item(ui, Command::LineJoin, &mut requested);
                        ui.separator();
                        item(ui, Command::LineMoveUp, &mut requested);
                        item(ui, Command::LineMoveDown, &mut requested);
                        ui.separator();
                        item(ui, Command::SelectBy, &mut requested);
                        ui.separator();
                        item(ui, Command::WarningPrev, &mut requested);
                        item(ui, Command::WarningNext, &mut requested);
                        ui.separator();
                        item(ui, Command::TimeSnapStartVideo, &mut requested);
                        item(ui, Command::TimeSnapEndVideo, &mut requested);
                        item(ui, Command::TimeSnapBothVideo, &mut requested);
                        item(ui, Command::TimeShift, &mut requested);
                        ui.separator();
                        if ui
                            .add_enabled(
                                self.core.has_project(),
                                egui::Button::new(t!("Gestor de estilos…")),
                            )
                            .clicked()
                        {
                            open_style_manager = true;
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.core.has_project(),
                                egui::Button::new(t!("Remuestrear resolución…")),
                            )
                            .clicked()
                        {
                            open_resample = true;
                            ui.close();
                        }
                    });
                    ui.menu_button(t!("Vídeo"), |ui| {
                        item(ui, Command::VideoOpen, &mut requested);
                        ui.separator();
                        item(ui, Command::VideoPlay, &mut requested);
                        item(ui, Command::VideoStop, &mut requested);
                        ui.separator();
                        item(ui, Command::VideoJumpStart, &mut requested);
                        item(ui, Command::VideoJumpEnd, &mut requested);
                        item(ui, Command::VideoLineStart, &mut requested);
                        item(ui, Command::VideoLineEnd, &mut requested);
                        item(ui, Command::VideoJump, &mut requested);
                        item(ui, Command::PlayheadPrevLine, &mut requested);
                        item(ui, Command::PlayheadNextLine, &mut requested);
                        item(ui, Command::CopyPlayheadTime, &mut requested);
                        ui.separator();
                        item(ui, Command::VideoSaveFrame, &mut requested);
                        item(ui, Command::VideoCopyFrame, &mut requested);
                        ui.separator();
                        item(ui, Command::VideoZoomIn, &mut requested);
                        item(ui, Command::VideoZoomOut, &mut requested);
                        item(ui, Command::VideoZoomFit, &mut requested);
                        item(ui, Command::VideoZoomActual, &mut requested);
                        ui.separator();
                        item(ui, Command::VideoPlayer, &mut requested);
                        ui.separator();
                        let has_embedded = !self.core.embedded_subs().is_empty();
                        if ui
                            .add_enabled(
                                has_embedded,
                                egui::Button::new(t!("Subtítulos incrustados…")),
                            )
                            .on_hover_text(t!(
                                "Elegir una pista de subtítulos del vídeo (MKV) para editarla"
                            ))
                            .clicked()
                        {
                            open_embedded = true;
                            ui.close();
                        }
                    });
                    ui.menu_button(t!("Audio"), |ui| {
                        item(ui, Command::AudioPlayToggle, &mut requested);
                        item(ui, Command::AudioPlaySelection, &mut requested);
                        if let Some(video) = self.core.video.as_ref() {
                            let tracks = video.info().audio_tracks.clone();
                            if tracks.len() > 1 {
                                ui.separator();
                                let active = video.active_audio_track();
                                ui.menu_button(t!("Pista de audio"), |ui| {
                                    for track in &tracks {
                                        let label = format!("#{} {}", track.index, track.label);
                                        if ui
                                            .selectable_label(active == Some(track.index), label)
                                            .clicked()
                                        {
                                            switch_audio = Some(track.index);
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        }
                        ui.separator();
                        item(ui, Command::AudioVolumeUp, &mut requested);
                        item(ui, Command::AudioVolumeDown, &mut requested);
                        item(ui, Command::AudioMute, &mut requested);
                    });
                    ui.menu_button(t!("Herramientas"), |ui| {
                        item(ui, Command::ToolStyles, &mut requested);
                        item(ui, Command::ToolLayout, &mut requested);
                        item(ui, Command::ToolFx, &mut requested);
                        item(ui, Command::ToolResample, &mut requested);
                        item(ui, Command::ToolTools, &mut requested);
                        item(ui, Command::ToolTimecodes, &mut requested);
                        item(ui, Command::ToolFonts, &mut requested);
                        ui.separator();
                        item(ui, Command::ToolVoice, &mut requested);
                        item(ui, Command::ToolOcr, &mut requested);
                        item(ui, Command::ToolTemporal, &mut requested);
                        item(ui, Command::ToolReview, &mut requested);
                        item(ui, Command::OcrCurrentFrame, &mut requested);
                        item(ui, Command::OcrScreenPicker, &mut requested);
                        item(ui, Command::ToolStyleManager, &mut requested);
                        item(ui, Command::ToolAutomation, &mut requested);
                    });
                    ui.menu_button(t!("Ver"), |ui| {
                        for (area, visible, shortcut) in &areas {
                            let mark = if *visible { egui_phosphor::regular::CHECK_SQUARE } else { egui_phosphor::regular::SQUARE };
                            let button = egui::Button::new(format!("{mark}  {}", area.title())).shortcut_text(shortcut);
                            if ui.add(button).clicked() {
                                requested = Some(area.command());
                            }
                        }
                        item(ui, Command::ViewToggleSpectrum, &mut requested);
                        ui.separator();
                        item(ui, Command::WorkspaceSubtitling, &mut requested);
                        item(ui, Command::WorkspaceTiming, &mut requested);
                        item(ui, Command::WorkspaceReview, &mut requested);
                        item(ui, Command::WorkspaceEdit, &mut requested);
                        item(ui, Command::TimelineZoomSelection, &mut requested);
                        ui.separator();
                        let mut safe = safe_zone;
                        if ui.checkbox(&mut safe, t!("Guías de zona segura")).clicked() {
                            toggle_safe_zone = true;
                        }
                    });
                    ui.menu_button(t!("Ayuda"), |ui| {
                        item(ui, Command::HelpContents, &mut requested);
                        item(ui, Command::AppOptions, &mut requested);
                        if ui.button(t!("Atajos de teclado…")).clicked() {
                            open_shortcuts = true;
                            ui.close();
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // The file name gives way to the menus: cut with «…» to the room left, gone when there is none.
                        if ui.available_width() > 48.0 {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(if modified {
                                        format!("{title} ●")
                                    } else {
                                        title.clone()
                                    })
                                    .size(12.5)
                                    .color(if modified {
                                        tokens.warning
                                    } else {
                                        tokens.text_weak
                                    }),
                                )
                                .truncate(),
                            );
                        }
                    });
                });
            });
        if recover_copy && let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Recuperar una copia de subtítulos…"))
            .add_filter(t!("Subtítulos"), &["ass", "ssa", "srt"])
            .pick_file()
            && let Err(e) = self.core.recover_subtitles_copy(&path) {
                self.core.error = Some(tf!("No se pudieron abrir los subtítulos:\n{e}", e = e));
        }
        if let Some(command) = requested {
            self.run_command(command, ctx);
        }
        if toggle_safe_zone {
            self.settings.settings_mut().safe_zone = !safe_zone;
        }
        if open_properties {
            self.open_properties();
        }
        if open_shortcuts {
            self.shortcuts_open = true;
        }
        if open_style_manager {
            self.open_style_manager();
        }
        if open_resample {
            self.open_resample_dialog();
        }
        if open_embedded {
            self.embedded_open = true;
            if self.embedded_choice.is_none() {
                self.embedded_choice = self
                    .core
                    .embedded_subs()
                    .iter()
                    .find(|t| t.editable())
                    .map(|t| t.number);
            }
        }
        if let Some(track) = switch_audio {
            if let Err(e) = self.core.begin_select_audio_track(track) {
                self.core.error = Some(tf!("Cambio de pista de audio:\n{e}", e = e));
            }
        }
        if let Some(path) = pending_recent {
            match self.core.open_subtitles(&path) {
                Ok(()) => {
                    self.settings.settings_mut().remember_recent(&path);
                    self.settings.touch();
                    self.bump_ocr_context();
                }
                Err(e) => {
                    self.core.error = Some(tf!("No se pudieron abrir los subtítulos:\n{e}", e = e))
                }
            }
        }
    }
}
